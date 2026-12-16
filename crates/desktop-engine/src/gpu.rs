//! GPU visual path: hardware-adapter D3D11 device, ID3D11VideoProcessor
//! scaling, and WinRT GraphicsCapture window capture. GPU-preferred: all
//! rendering and resampling run on a compatible detected GPU when one is
//! available; the CPU only copies finished pixels out of staging textures.
//! When no compatible GPU device exists or a GPU operation fails, this
//! module returns a typed `gpu_unavailable` error and callers fall back
//! to their existing CPU paths.
//!
//! The `windows` 0.101 crate does not project IGraphicsCaptureItemInterop,
//! IDirect3DDxgiInterfaceAccess, or CreateDirect3D11DeviceFromDXGIDevice,
//! so the interop seams are spelled out here as raw COM vtables.
use crate::cap::Img;
use std::ffi::c_void;
use std::time::{Duration, Instant};
use windows::core::{Interface, BOOL, GUID};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
};

fn gpu_err<T>(what: &str, e: impl std::fmt::Display) -> Result<T, String> {
    Err(format!("error: gpu_unavailable: {what}: {e}"))
}

/// Upper bound on DXGI adapters inspected per call. Enumeration normally
/// ends far sooner (`EnumAdapters` fails past the last adapter); the
/// bound only guards against a factory that never ends enumeration.
/// C122: enumeration safety bound only; the reported count is the
/// actually-enumerated adapter count (EnumAdapters ends the walk).
const MAX_ADAPTERS: u32 = 4096;

/// Raw `DXGI_ADAPTER_FLAG_SOFTWARE` bit as stored in
/// `DXGI_ADAPTER_DESC1::Flags` (`u32` there, `i32` in the flag wrapper).
const ADAPTER_FLAG_SOFTWARE: u32 = DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32;

/// Adapter facts read from one DXGI description. `vendor_id` is carried
/// for failure diagnostics only; classification and ordering never use
/// it (nor device, subsystem, or model), so every brand is an ordinary
/// hardware candidate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct AdapterInfo {
    flags: u32,
    vendor_id: u32,
}

/// What an enumerated adapter is, from its description flags alone.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AdapterCandidate {
    /// Hardware adapter: no software flag set. Ordinary candidate,
    /// whatever brand/vendor/model the description names.
    Hardware,
    /// Software adapter (e.g. WARP / Microsoft Basic Render): not a
    /// detected hardware GPU, so it is never tried.
    Software,
    /// Description unavailable (no `IDXGIAdapter1`/`GetDesc1`): the
    /// classification is unknown, so device creation itself is the
    /// capability test.
    Unknown,
}

/// Pure candidate classification from `DXGI_ADAPTER_DESC1::Flags` when a
/// description was read. Vendor/device/model are deliberately not
/// inputs: any brand is an ordinary candidate in enumeration order.
fn classify_adapter(info: Option<AdapterInfo>) -> AdapterCandidate {
    match info {
        Some(info) if info.flags & ADAPTER_FLAG_SOFTWARE != 0 => AdapterCandidate::Software,
        Some(_) => AdapterCandidate::Hardware,
        None => AdapterCandidate::Unknown,
    }
}

/// Whether device creation should be attempted on this candidate.
/// Software adapters are skipped; unknown-description adapters are
/// tried because `D3D11CreateDevice` success is the honest test.
fn should_try_adapter(candidate: AdapterCandidate) -> bool {
    !matches!(candidate, AdapterCandidate::Software)
}

/// Enumerate DXGI adapters in system (detected/current) order and
/// return a BGRA-capable D3D11 11_0+ device from the first candidate
/// that creates one. Software adapters are skipped; a failed device
/// creation moves on to the next candidate instead of failing the
/// whole lookup. No vendor, device, or model comparison is made
/// anywhere: D3D11 capability discovery (BGRA support at feature
/// level 11_0 or better, as VideoProcessor/GraphicsCapture require)
/// is the only test, so incompatible devices are skipped until every
/// candidate has failed. Errors are typed `gpu_unavailable` so
/// callers can fall back to CPU paths.
pub(crate) fn hardware_device() -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }
        .map_err(|e| format!("error: gpu_unavailable: factory: {e}"))?;
    let levels = [D3D_FEATURE_LEVEL_11_0];
    let mut tried: u32 = 0;
    let mut enumerated: u32 = 0;
    let mut last_failure: Option<String> = None;
    for i in 0..MAX_ADAPTERS {
        let adapter = match unsafe { factory.EnumAdapters(i) } {
            Ok(a) => a,
            Err(_) => break, // enumeration ended: no more adapters
        };
        enumerated = i + 1;
        let info = adapter
            .cast::<IDXGIAdapter1>()
            .ok()
            .and_then(|a1| unsafe { a1.GetDesc1() }.ok())
            .map(|d| AdapterInfo {
                flags: d.Flags,
                vendor_id: d.VendorId,
            });
        if !should_try_adapter(classify_adapter(info)) {
            continue; // software adapter: not a detected hardware GPU
        }
        tried += 1;
        let mut dev: Option<ID3D11Device> = None;
        let mut ctx: Option<ID3D11DeviceContext> = None;
        match unsafe {
            D3D11CreateDevice(
                Some(&adapter),
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )
        } {
            Ok(()) => return Ok((dev.expect("device"), ctx.expect("context"))),
            Err(e) => {
                let vendor = info
                    .map(|inf| format!("vendor 0x{:04x}", inf.vendor_id))
                    .unwrap_or_else(|| "vendor unknown".to_string());
                last_failure = Some(format!("adapter {i} ({vendor}): {e}"));
            }
        }
    }
    match last_failure {
        Some(detail) => Err(format!(
            "error: gpu_unavailable: no compatible hardware adapter among {tried} tried \
             ({enumerated} enumerated): {detail}"
        )),
        None => Err(format!(
            "error: gpu_unavailable: no hardware adapter \
             ({enumerated} enumerated, {tried} tried)"
        )),
    }
}

fn bgra_texture(
    dev: &ID3D11Device,
    w: u32,
    h: u32,
    usage: D3D11_USAGE,
) -> Result<ID3D11Texture2D, String> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: usage,
        BindFlags: 0,
        CPUAccessFlags: if usage == D3D11_USAGE_STAGING {
            D3D11_CPU_ACCESS_READ.0 as u32
        } else {
            0
        },
        MiscFlags: 0,
    };
    let mut tex: Option<ID3D11Texture2D> = None;
    unsafe { dev.CreateTexture2D(&desc, None, Some(&mut tex)) }
        .map_err(|e| format!("error: gpu_unavailable: texture {w}x{h}: {e}"))?;
    Ok(tex.expect("texture"))
}

fn readback_rgba(
    ctx: &ID3D11DeviceContext,
    dev: &ID3D11Device,
    src: &ID3D11Texture2D,
    w: u32,
    h: u32,
) -> Result<Img, String> {
    let staging = bgra_texture(dev, w, h, D3D11_USAGE_STAGING)?;
    unsafe { ctx.CopyResource(&staging, src) };
    let mut mapped = windows::Win32::Graphics::Direct3D11::D3D11_MAPPED_SUBRESOURCE::default();
    unsafe { ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
        .map_err(|e| format!("error: gpu_unavailable: map readback: {e}"))?;
    let mut px = Vec::with_capacity((w * h * 3) as usize);
    let row = mapped.RowPitch as usize;
    let base = mapped.pData as *const u8;
    for y in 0..h as usize {
        let r = unsafe { std::slice::from_raw_parts(base.add(y * row), w as usize * 4) };
        for p in r.chunks(4) {
            px.push(p[2]);
            px.push(p[1]);
            px.push(p[0]);
        }
    }
    unsafe { ctx.Unmap(&staging, 0) };
    Ok(Img {
        w: w as i32,
        h: h as i32,
        px,
    })
}

/// Scale an RGB24 image to exact pixels on the GPU (ID3D11VideoProcessor),
/// any direction. Same-size returns a clone untouched.
pub fn gpu_scale(img: &Img, tw: i32, th: i32) -> Result<Img, String> {
    if tw <= 0 || th <= 0 {
        return Err("error: bad_region: exact size must be positive".to_string());
    }
    if img.w == tw && img.h == th {
        return Ok(Img {
            w: img.w,
            h: img.h,
            px: img.px.clone(),
        });
    }
    use windows::Win32::Graphics::Direct3D11::{
        ID3D11VideoContext, ID3D11VideoDevice, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV,
        D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
        D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
        D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        D3D11_VPIV_DIMENSION_TEXTURE2D, D3D11_VPOV_DIMENSION_TEXTURE2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_RATIONAL;
    let (sw, sh) = (img.w as u32, img.h as u32);
    let (twu, thu) = (tw as u32, th as u32);
    let (dev, ctx) = hardware_device()?;
    let video: ID3D11VideoDevice = dev
        .cast()
        .map_err(|e| format!("error: gpu_unavailable: video device: {e}"))?;
    let vctx: ID3D11VideoContext = ctx
        .cast()
        .map_err(|e| format!("error: gpu_unavailable: video context: {e}"))?;
    // Upload source as BGRA (channel swizzle is marshaling, not rendering).
    let mut bgra = Vec::with_capacity((sw * sh * 4) as usize);
    for p in img.px.chunks(3) {
        bgra.extend_from_slice(&[p[2], p[1], p[0], 255]);
    }
    let sub = windows::Win32::Graphics::Direct3D11::D3D11_SUBRESOURCE_DATA {
        pSysMem: bgra.as_ptr() as *const _,
        SysMemPitch: sw * 4,
        SysMemSlicePitch: 0,
    };
    let mut src_tex: Option<ID3D11Texture2D> = None;
    let src_desc = D3D11_TEXTURE2D_DESC {
        Width: sw,
        Height: sh,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: 0,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    unsafe { dev.CreateTexture2D(&src_desc, Some(&sub), Some(&mut src_tex)) }
        .map_err(|e| format!("error: gpu_unavailable: upload texture: {e}"))?;
    let src_tex = src_tex.expect("src texture");
    let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
        InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
        InputFrameRate: DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        },
        InputWidth: sw,
        InputHeight: sh,
        OutputFrameRate: DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        },
        OutputWidth: twu,
        OutputHeight: thu,
        Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
    };
    let enumerator = unsafe { video.CreateVideoProcessorEnumerator(&content) }
        .map_err(|e| format!("error: gpu_unavailable: enumerator: {e}"))?;
    let processor = unsafe { video.CreateVideoProcessor(&enumerator, 0) }
        .map_err(|e| format!("error: gpu_unavailable: processor: {e}"))?;
    let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
        FourCC: 0,
        ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_VPIV {
                MipSlice: 0,
                ArraySlice: 0,
            },
        },
    };
    let mut in_view: Option<windows::Win32::Graphics::Direct3D11::ID3D11VideoProcessorInputView> =
        None;
    unsafe {
        video.CreateVideoProcessorInputView(
            &src_tex,
            &enumerator,
            &in_desc,
            Some(std::ptr::addr_of_mut!(in_view)),
        )
    }
    .map_err(|e| format!("error: gpu_unavailable: input view: {e}"))?;
    let in_view = in_view.expect("input view");
    let dst_tex = bgra_texture(&dev, twu, thu, D3D11_USAGE_DEFAULT)?;
    let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
        },
    };
    let mut out_view: Option<windows::Win32::Graphics::Direct3D11::ID3D11VideoProcessorOutputView> =
        None;
    unsafe {
        video.CreateVideoProcessorOutputView(
            &dst_tex,
            &enumerator,
            &out_desc,
            Some(std::ptr::addr_of_mut!(out_view)),
        )
    }
    .map_err(|e| format!("error: gpu_unavailable: output view: {e}"))?;
    let out_view = out_view.expect("output view");
    let stream = D3D11_VIDEO_PROCESSOR_STREAM {
        Enable: BOOL::from(true),
        pInputSurface: std::mem::ManuallyDrop::new(Some(in_view.clone())),
        ..Default::default()
    };
    let mut streams = vec![stream];
    let blt = unsafe { vctx.VideoProcessorBlt(&processor, &out_view, 0, &streams) };
    drop(in_view);
    unsafe { std::mem::ManuallyDrop::drop(&mut streams[0].pInputSurface) };
    blt.map_err(|e| format!("error: gpu_unavailable: VideoProcessorBlt: {e}"))?;
    readback_rgba(&ctx, &dev, &dst_tex, twu, thu)
}

// ---- Manual COM interop seams the windows crate does not project ----

const IID_GRAPHICS_CAPTURE_ITEM: GUID = GUID::from_u128(0x79C3_F95B_31F7_4EC2_A464_632E_F5D3_0760);
const IID_GRAPHICS_CAPTURE_ITEM_INTEROP: GUID =
    GUID::from_u128(0x3628_E81B_3CAC_4C60_B7F4_23CE_0E0C_3356);
const IID_IDIRECT3D_DXGI_INTERFACE_ACCESS: GUID =
    GUID::from_u128(0xA9B3_D012_3DF2_4EE3_B8D1_8695_F457_D3C1);

#[repr(C)]
struct UnkVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> ComHr,
    _add_ref: usize,
    _release: usize,
}

/// QueryInterface by raw IID; returns an owned reference (caller releases).
fn qi_to(raw: *mut c_void, iid: &GUID) -> Result<*mut c_void, String> {
    let query = unsafe { (*(*(raw as *const *const UnkVtbl))).query_interface };
    let mut out: *mut c_void = std::ptr::null_mut();
    let hr = unsafe { query(raw, iid, &mut out) };
    if hr.is_err() || out.is_null() {
        return gpu_err("QueryInterface", hr.0);
    }
    Ok(out)
}

fn release_raw(raw: *mut c_void) {
    drop(unsafe { windows::core::IUnknown::from_raw(raw) });
}

type ComHr = windows::core::HRESULT;

#[repr(C)]
struct CaptureItemInteropVtbl {
    // IGraphicsCaptureItemInterop derives from IUnknown (its projected
    // vtable in the windows crate is IUnknown_Vtbl + CreateForWindow +
    // CreateForMonitor), so CreateForWindow is slot 3.
    _query_interface: usize,
    _add_ref: usize,
    _release: usize,
    create_for_window:
        unsafe extern "system" fn(*mut c_void, *mut c_void, *const GUID, *mut *mut c_void) -> ComHr,
}

#[repr(C)]
struct DxgiAccessVtbl {
    _query_interface: usize,
    _add_ref: usize,
    _release: usize,
    get_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> ComHr,
}

// Two parameters only (dxgi device, out IInspectable**); there is no
// riid parameter. A 3-arg call passed &IID as the out-pointer, so the
// callee stored the device through a GUID constant in .rdata -> AV.
#[link(name = "d3d11")]
extern "system" {
    fn CreateDirect3D11DeviceFromDXGIDevice(device: *mut c_void, out: *mut *mut c_void) -> ComHr;
}

fn capture_item_for_window(
    hwnd: i64,
) -> Result<windows::Graphics::Capture::GraphicsCaptureItem, String> {
    use windows::Win32::System::WinRT::RoGetActivationFactory;
    let name = windows::core::HSTRING::from("Windows.Graphics.Capture.GraphicsCaptureItem");
    let factory: windows::core::IUnknown =
        unsafe { RoGetActivationFactory::<windows::core::IUnknown>(&name) }.map_err(|e| {
            format!("error: gpu_unavailable: RoGetActivationFactory(GraphicsCaptureItem): {e}")
        })?;
    let factory_raw = Interface::as_raw(&factory);
    let interop_raw = qi_to(factory_raw, &IID_GRAPHICS_CAPTURE_ITEM_INTEROP)?;
    let create_for_window =
        unsafe { (*(*(interop_raw as *const *const CaptureItemInteropVtbl))).create_for_window };
    let mut raw: *mut c_void = std::ptr::null_mut();
    let hr = unsafe {
        create_for_window(
            interop_raw,
            hwnd as *mut c_void,
            &IID_GRAPHICS_CAPTURE_ITEM,
            &mut raw,
        )
    };
    release_raw(interop_raw);
    if hr.is_err() {
        return gpu_err("CreateForWindow", hr.0);
    }
    if raw.is_null() {
        return Err("error: gpu_unavailable: CreateForWindow returned null".to_string());
    }
    Ok(unsafe { windows::Graphics::Capture::GraphicsCaptureItem::from_raw(raw) })
}

fn texture_of_surface(
    surface: &windows::Graphics::DirectX::Direct3D11::IDirect3DSurface,
) -> Result<ID3D11Texture2D, String> {
    let unk: windows::core::IUnknown = surface
        .cast()
        .map_err(|e| format!("error: gpu_unavailable: surface cast: {e}"))?;
    let raw = Interface::as_raw(&unk);
    let access_raw = qi_to(raw, &IID_IDIRECT3D_DXGI_INTERFACE_ACCESS)?;
    let get_interface = unsafe { (*(*(access_raw as *const *const DxgiAccessVtbl))).get_interface };
    let mut tex: *mut c_void = std::ptr::null_mut();
    let hr = unsafe { get_interface(access_raw, &ID3D11Texture2D::IID, &mut tex) };
    release_raw(access_raw);
    if hr.is_err() {
        return gpu_err("IDirect3DDxgiInterfaceAccess::GetInterface", hr.0);
    }
    if tex.is_null() {
        return Err("error: gpu_unavailable: GetInterface returned null".to_string());
    }
    Ok(unsafe { ID3D11Texture2D::from_raw(tex) })
}

/// DWM-composed window capture via WinRT GraphicsCapture on the GPU:
/// true pixels for GPU-rendered (swapchain) windows, occluded or not,
/// at the item's native size. Caller checks dims against its frame.
pub fn capture_window_graphics(hwnd: i64, timeout_ms: u64) -> Result<Img, String> {
    use windows::Graphics::Capture::Direct3D11CaptureFramePool;
    use windows::Graphics::DirectX::DirectXPixelFormat;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    // DWM only composes the session's interactive desktop ("Default").
    // Capturing a window that lives on any other desktop yields black
    // frames (and can fault inside DWM capture), so refuse typed here
    // and let the caller take its CPU/PrintWindow lane.
    let win_desk = crate::window_desktop_name(hwnd as windows_sys::Win32::Foundation::HWND);
    match win_desk.as_deref() {
        Some(name) if name.eq_ignore_ascii_case("Default") => {}
        other => {
            return Err(format!(
                "error: gpu_unavailable: window desktop {other:?} is not the interactive desktop"
            ));
        }
    }
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let (dev, ctx) = hardware_device()?;
    let dxgi_dev: IDXGIDevice = dev
        .cast()
        .map_err(|e| format!("error: gpu_unavailable: dxgi device: {e}"))?;
    let mut winrt_raw: *mut c_void = std::ptr::null_mut();
    let hr = unsafe {
        CreateDirect3D11DeviceFromDXGIDevice(Interface::as_raw(&dxgi_dev), &mut winrt_raw)
    };
    if hr.is_err() {
        return gpu_err("CreateDirect3D11DeviceFromDXGIDevice", hr.0);
    }
    let insp = unsafe { windows::core::IInspectable::from_raw(winrt_raw) };
    let winrt_dev: windows::Graphics::DirectX::Direct3D11::IDirect3DDevice = insp
        .cast()
        .map_err(|e| format!("error: gpu_unavailable: winrt device cast: {e}"))?;
    let item = capture_item_for_window(hwnd)?;
    let size = item
        .Size()
        .map_err(|e| format!("error: gpu_unavailable: item size: {e}"))?;
    if size.Width <= 0 || size.Height <= 0 {
        return Err(format!(
            "error: gpu_unavailable: capture item size {}x{}",
            size.Width, size.Height
        ));
    }
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &winrt_dev,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        1,
        size,
    )
    .map_err(|e| format!("error: gpu_unavailable: frame pool: {e}"))?;
    let session = pool
        .CreateCaptureSession(&item)
        .map_err(|e| format!("error: gpu_unavailable: capture session: {e}"))?;
    session
        .SetIsCursorCaptureEnabled(false)
        .map_err(|e| format!("error: gpu_unavailable: cursor off: {e}"))?;
    session
        .SetIsBorderRequired(false)
        .map_err(|e| format!("error: gpu_unavailable: border off: {e}"))?;
    session
        .StartCapture()
        .map_err(|e| format!("error: gpu_unavailable: start capture: {e}"))?;
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    // Keep each frame alive until its pixels are copied out (pool-owned
    // texture), and skip all-black warmup frames: the first delivered
    // frame is routinely black before the window's first real present.
    let mut result: Result<Img, String> = Err(
        "error: gpu_unavailable: no capture frame before timeout (window not rendering?)"
            .to_string(),
    );
    while Instant::now() < deadline {
        match pool.TryGetNextFrame() {
            Ok(frame) => {
                let step = (|| -> Result<Img, String> {
                    let surf = frame
                        .Surface()
                        .map_err(|e| format!("error: gpu_unavailable: frame surface: {e}"))?;
                    let tex = texture_of_surface(&surf)?;
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    unsafe { tex.GetDesc(&mut desc) };
                    readback_rgba(&ctx, &dev, &tex, desc.Width, desc.Height)
                })();
                match step {
                    Ok(img) if crate::cap::max_channel_of(&img) >= 8 => {
                        result = Ok(img);
                        break;
                    }
                    Ok(_) => std::thread::sleep(Duration::from_millis(8)),
                    Err(e) => {
                        result = Err(e);
                        break;
                    }
                }
            }
            Err(_) => std::thread::sleep(Duration::from_millis(8)),
        }
    }
    let _ = session.Close();
    let _ = pool.Close();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(w: i32, h: i32) -> Img {
        let mut px = Vec::new();
        for y in 0..h {
            for x in 0..w {
                px.push((x * 255 / w.max(1)) as u8);
                px.push((y * 255 / h.max(1)) as u8);
                px.push(128);
            }
        }
        Img { w, h, px }
    }

    // Representative PCI vendor IDs used only as classification inputs
    // proving the logic never branches on vendor: every brand must come
    // out as the same ordinary candidate for the same flags.
    const VENDOR_NVIDIA: u32 = 0x10DE;
    const VENDOR_AMD: u32 = 0x1002;
    const VENDOR_INTEL: u32 = 0x8086;
    const REPRESENTATIVE_VENDORS: [u32; 4] = [VENDOR_NVIDIA, VENDOR_AMD, VENDOR_INTEL, 0];

    fn info(flags: u32, vendor_id: u32) -> AdapterInfo {
        AdapterInfo { flags, vendor_id }
    }

    #[test]
    fn software_adapter_is_skipped_for_every_vendor() {
        for vendor_id in REPRESENTATIVE_VENDORS {
            let candidate = classify_adapter(Some(info(ADAPTER_FLAG_SOFTWARE, vendor_id)));
            assert_eq!(
                candidate,
                AdapterCandidate::Software,
                "vendor 0x{vendor_id:04x}"
            );
            assert!(!should_try_adapter(candidate), "vendor 0x{vendor_id:04x}");
        }
        // The software bit alone decides, whatever other bits are set.
        let mixed = ADAPTER_FLAG_SOFTWARE | 1 | 4;
        assert_eq!(
            classify_adapter(Some(info(mixed, VENDOR_AMD))),
            AdapterCandidate::Software
        );
    }

    #[test]
    fn hardware_candidates_are_vendor_agnostic() {
        for vendor_id in REPRESENTATIVE_VENDORS {
            for flags in [0, 1, 4, 1 | 4, 8, 16, 32] {
                let candidate = classify_adapter(Some(info(flags, vendor_id)));
                assert_eq!(
                    candidate,
                    AdapterCandidate::Hardware,
                    "vendor 0x{vendor_id:04x} flags {flags:#b}"
                );
                assert!(should_try_adapter(candidate), "vendor 0x{vendor_id:04x}");
            }
        }
    }

    #[test]
    fn unknown_description_is_still_tried() {
        // No IDXGIAdapter1/GetDesc1: device creation is the test, so the
        // candidate must not be skipped on missing information alone.
        let candidate = classify_adapter(None);
        assert_eq!(candidate, AdapterCandidate::Unknown);
        assert!(should_try_adapter(candidate));
    }

    #[test]
    fn winrt_device_creation_succeeds() {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let (dev, _ctx) = match hardware_device() {
            Ok(v) => v,
            Err(e) => {
                eprintln!("SKIP winrt device (no hardware adapter here): {e}");
                return;
            }
        };
        let dxgi_dev: IDXGIDevice = dev.cast().expect("dxgi cast");
        let mut winrt_raw: *mut c_void = std::ptr::null_mut();
        let hr = unsafe {
            CreateDirect3D11DeviceFromDXGIDevice(Interface::as_raw(&dxgi_dev), &mut winrt_raw)
        };
        assert!(hr.is_ok(), "CreateDirect3D11DeviceFromDXGIDevice: {hr:?}");
        assert!(!winrt_raw.is_null());
        let insp = unsafe { windows::core::IInspectable::from_raw(winrt_raw) };
        let winrt_dev: windows::Graphics::DirectX::Direct3D11::IDirect3DDevice =
            insp.cast().expect("winrt device cast");
        drop(winrt_dev);
    }

    #[test]
    fn gpu_scale_exact_sizes() {
        let src = gradient(8, 8);
        for (tw, th) in [(4, 4), (16, 16), (5, 3)] {
            match gpu_scale(&src, tw, th) {
                Ok(out) => {
                    assert_eq!((out.w, out.h), (tw, th), "exact dims");
                    assert_eq!(out.px.len(), (tw * th * 3) as usize);
                }
                Err(e) => eprintln!("SKIP gpu_scale (no hardware adapter here): {e}"),
            }
        }
        // Same-size is a passthrough even with no GPU.
        let same = gpu_scale(&src, 8, 8).expect("same-size passthrough");
        assert_eq!(same.px, src.px);
    }
}
