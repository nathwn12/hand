use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{LazyLock, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{GetLastError, HANDLE, HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect,
    UpdateWindow, DT_CENTER, DT_SINGLELINE, DT_VCENTER, PAINTSTRUCT,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, EnumDesktopWindows, GetThreadDesktop, OpenDesktopW,
    SetThreadDesktop, DESKTOP_READOBJECTS,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, GetLastInputInfo, LASTINPUTINFO};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, GetAncestor,
    GetClassNameW, GetClientRect, GetCursorPos, GetForegroundWindow, GetWindowRect, GetWindowTextW,
    GetWindowThreadProcessId, IsChild, IsWindow, PeekMessageW, PostMessageW, PostThreadMessageW,
    RegisterClassW, SetWindowPos, ShowWindow, TranslateMessage, BS_PUSHBUTTON, ES_AUTOHSCROLL,
    GA_ROOT, MSG, PM_REMOVE, SMTO_ABORTIFHUNG, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER,
    SW_HIDE, WM_CLOSE, WM_PAINT, WM_QUIT, WNDCLASSW, WS_CHILD, WS_OVERLAPPEDWINDOW, WS_TABSTOP,
    WS_VISIBLE,
};

const DESKTOP_ALL_ACCESS: u32 = 0x000F_01FF;
const WM_PAINT_REQUEST: u32 = 0x8000;
const PAINT_TIMEOUT_MS: u32 = 2000;
const PUMP_BUDGET: Duration = Duration::from_millis(20);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// C120: measured private-desktop op-latency EMAs (ms):
/// 0=command reply, 1=paint, 2=teardown. Derived budgets follow
/// 4x EMA banded around the legacy values.
static PRIV_EMA_MS: [std::sync::atomic::AtomicU64; 3] = [
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
];

fn note_priv_ms(slot: usize, ms: u64) {
    use std::sync::atomic::Ordering::Relaxed;
    let prev = PRIV_EMA_MS[slot].load(Relaxed);
    let next = if prev == 0 {
        ms
    } else {
        (prev * 7 + ms.max(1)) / 8
    };
    PRIV_EMA_MS[slot].store(next, Relaxed);
}

fn priv_ema(slot: usize) -> u64 {
    PRIV_EMA_MS[slot].load(std::sync::atomic::Ordering::Relaxed)
}

pub fn command_timeout() -> Duration {
    let ema = priv_ema(0);
    if ema == 0 {
        COMMAND_TIMEOUT
    } else {
        Duration::from_millis((ema * 4 + 500).clamp(1000, 120_000))
    }
}

pub fn paint_timeout_ms() -> u32 {
    let ema = priv_ema(1);
    if ema == 0 {
        PAINT_TIMEOUT_MS
    } else {
        (ema * 4 + 250).clamp(500, 30_000) as u32
    }
}

pub fn teardown_timeout() -> Duration {
    let ema = priv_ema(2);
    if ema == 0 {
        TEARDOWN_TIMEOUT
    } else {
        Duration::from_millis((ema * 4 + 500).clamp(1000, 120_000))
    }
}

pub fn pump_budget() -> Duration {
    let ema = priv_ema(0);
    if ema == 0 {
        PUMP_BUDGET
    } else {
        Duration::from_millis((ema / 2).clamp(5, 250))
    }
}

/// C120: pump/teardown poll sleeps derive from the command EMA
/// (legacy value stands until measured).
pub fn derived_pump_poll_ms(legacy: u64) -> u64 {
    let ema = priv_ema(0);
    if ema == 0 {
        legacy
    } else {
        (ema / 20).clamp(1, 50)
    }
}

fn timed_recv_priv<T>(
    rx: &std::sync::mpsc::Receiver<T>,
    dur: Duration,
) -> Result<T, std::sync::mpsc::RecvTimeoutError> {
    let t0 = Instant::now();
    let r = rx.recv_timeout(dur);
    if r.is_ok() {
        note_priv_ms(0, t0.elapsed().as_millis() as u64);
    }
    r
}

static SEQ: AtomicU64 = AtomicU64::new(0);
static NAMES: LazyLock<Mutex<HashMap<i64, String>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl From<RECT> for Rect {
    fn from(r: RECT) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowKind {
    Paint,
    Controls,
    Resizable,
    Focus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivateDeskErrorKind {
    Desktop,
    Window,
    Focus,
    Protocol,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivateDeskError {
    pub kind: PrivateDeskErrorKind,
    pub phase: &'static str,
    pub detail: String,
}

impl fmt::Display for PrivateDeskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.phase, self.detail)
    }
}

impl std::error::Error for PrivateDeskError {}

fn err(
    kind: PrivateDeskErrorKind,
    phase: &'static str,
    detail: impl Into<String>,
) -> PrivateDeskError {
    PrivateDeskError {
        kind,
        phase,
        detail: detail.into(),
    }
}

fn last_error(kind: PrivateDeskErrorKind, phase: &'static str, call: &str) -> PrivateDeskError {
    err(
        kind,
        phase,
        format!("{call} failed (GetLastError={})", unsafe { GetLastError() }),
    )
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn unique_name(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tid = format!("{:?}", thread::current().id())
        .bytes()
        .filter(|b| b.is_ascii_digit())
        .map(|b| b as char)
        .collect::<String>();
    format!(
        "{prefix}_{}_{nanos}_{tid}_{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::SeqCst)
    )
}

type SetFocusFn = unsafe extern "system" fn(HWND) -> HWND;

unsafe fn set_focus(hwnd: HWND) -> Option<HWND> {
    let module_name = wide("user32.dll");
    let module = GetModuleHandleW(module_name.as_ptr());
    if module.is_null() {
        return None;
    }
    let symbol = b"SetFocus\0";
    let address = GetProcAddress(module, symbol.as_ptr())?;
    let call: SetFocusFn = std::mem::transmute(address);
    Some(call(hwnd))
}

unsafe fn focus_on_thread(desk: HANDLE, hwnd: HWND) -> Result<i64, String> {
    if IsWindow(hwnd) == 0 {
        return Err(format!("focus target {} is gone", hwnd as i64));
    }
    let mut pid = 0u32;
    let owner_thread = GetWindowThreadProcessId(hwnd, &mut pid);
    if owner_thread != GetCurrentThreadId() {
        return Err(format!(
            "focus target {} belongs to thread {owner_thread}, not to the desk window thread",
            hwnd as i64
        ));
    }
    let Some(previous) = set_focus(hwnd) else {
        return Err("the focus writer is not available in this process".to_string());
    };
    let focused = GetFocus();
    let landed = focused == hwnd || IsChild(hwnd, focused) != 0;
    if !landed {
        return Err(format!(
            "the focus did not land: the focused window is {}, the target was {}",
            focused as i64, hwnd as i64
        ));
    }
    let root = GetAncestor(focused, GA_ROOT) as i64;
    if !enum_desktop(desk).contains(&root) {
        return Err(format!(
            "the focused window {} is not on this private desktop",
            focused as i64
        ));
    }
    Ok(previous as i64)
}

unsafe extern "system" fn enum_cb(hwnd: HWND, l: LPARAM) -> i32 {
    let list = &mut *(l as *mut Vec<i64>);
    list.push(hwnd as i64);
    1
}

fn enum_desktop(hdesk: HANDLE) -> Vec<i64> {
    let mut list = Vec::new();
    unsafe {
        EnumDesktopWindows(hdesk, Some(enum_cb), &mut list as *mut Vec<i64> as LPARAM);
    }
    list
}

fn enum_owner() -> Vec<i64> {
    let mut list = Vec::new();
    unsafe {
        EnumWindows(Some(enum_cb), &mut list as *mut Vec<i64> as LPARAM);
    }
    list
}

unsafe fn window_rect(hwnd: HWND) -> Rect {
    let mut raw: RECT = std::mem::zeroed();
    if GetWindowRect(hwnd, &mut raw) == 0 {
        return Rect::default();
    }
    raw.into()
}

unsafe fn client_rect(hwnd: HWND) -> Rect {
    let mut raw: RECT = std::mem::zeroed();
    if GetClientRect(hwnd, &mut raw) == 0 {
        return Rect::default();
    }
    raw.into()
}

unsafe fn dwm_rect(hwnd: HWND) -> Rect {
    let mut raw: RECT = std::mem::zeroed();
    if DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS as u32,
        &mut raw as *mut RECT as *mut std::ffi::c_void,
        std::mem::size_of::<RECT>() as u32,
    ) != 0
    {
        return window_rect(hwnd);
    }
    raw.into()
}

unsafe fn paint_client(hdc: *mut std::ffi::c_void, hwnd: HWND) {
    let rc = client_rect(hwnd);
    let band = ((rc.right - rc.left).max(4) / 2).max(1);
    for (i, color) in [0x0000C8C8u32, 0x00C80000].iter().enumerate() {
        let brush = CreateSolidBrush(*color);
        let part = RECT {
            left: rc.left + band * i as i32,
            top: rc.top,
            right: rc.left + band * (i as i32 + 1),
            bottom: rc.bottom,
        };
        FillRect(hdc, &part, brush);
        DeleteObject(brush);
    }
    let text_w = wide("private desktop fixture");
    let mut text_rc = RECT {
        left: rc.left,
        top: rc.top,
        right: rc.right,
        bottom: rc.bottom,
    };
    DrawTextW(
        hdc,
        text_w.as_ptr(),
        -1,
        &mut text_rc,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
    let mut name = vec![0u16; 512];
    let n = GetWindowTextW(hwnd, name.as_mut_ptr(), name.len() as i32);
    if n > 0 {
        let mut title_rc = RECT {
            left: rc.left + 4,
            top: rc.top + 4,
            right: rc.right - 4,
            bottom: rc.top + 28,
        };
        DrawTextW(hdc, name.as_ptr(), n, &mut title_rc, DT_SINGLELINE);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    if msg == WM_PAINT {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        paint_client(hdc, hwnd);
        EndPaint(hwnd, &ps);
        return 0;
    }
    if msg == WM_PAINT_REQUEST {
        InvalidateRect(hwnd, std::ptr::null(), 1);
        UpdateWindow(hwnd);
        let mut msg: MSG = std::mem::zeroed();
        let deadline = Instant::now() + pump_budget();
        while Instant::now() < deadline {
            if PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) == 0 {
                break;
            }
            if msg.message != WM_QUIT {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        return 1;
    }
    if msg == WM_CLOSE {
        DestroyWindow(hwnd);
        return 0;
    }
    DefWindowProcW(hwnd, msg, w, l)
}

#[derive(Debug, Clone)]
struct WindowData {
    hwnd: i64,
    title: String,
    button: Option<i64>,
    edit: Option<i64>,
}

enum Command {
    Handshake {
        reply: Sender<bool>,
    },
    Create {
        kind: WindowKind,
        title: String,
        reply: Sender<Result<WindowData, String>>,
    },
    Move {
        hwnd: i64,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        reply: Sender<Result<(Rect, Rect), String>>,
    },
    Focus {
        hwnd: i64,
        reply: Sender<Result<i64, String>>,
    },
    Focused {
        reply: Sender<i64>,
    },
    Hide {
        hwnd: i64,
        reply: Sender<Result<i32, String>>,
    },
    Shutdown {
        reply: Sender<ThreadTeardown>,
    },
}

#[derive(Debug, Clone)]
struct ThreadTeardown {
    created: usize,
    destroyed: usize,
    desktop_empty: bool,
    restored: bool,
    restore_error: u32,
    restore_attempts: u32,
}

unsafe fn pump() {
    let mut msg: MSG = std::mem::zeroed();
    while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
        if msg.message != WM_QUIT {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe fn create_window(class: *const u16, title: &str, style: u32) -> HWND {
    let title_w = wide(title);
    CreateWindowExW(
        0,
        class,
        title_w.as_ptr(),
        style,
        20,
        20,
        320,
        240,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    )
}

unsafe fn create_fixture(
    kind: WindowKind,
    title: String,
    class: Vec<u16>,
) -> Result<WindowData, String> {
    let hwnd = create_window(class.as_ptr(), &title, WS_OVERLAPPEDWINDOW | WS_VISIBLE);
    if hwnd.is_null() {
        return Err(format!("CreateWindowExW failed ({})", GetLastError()));
    }
    let (mut button, mut edit) = (None, None);
    if kind == WindowKind::Controls || kind == WindowKind::Focus {
        let button_w = wide("Button");
        let button_text = wide("Press");
        let b = CreateWindowExW(
            0,
            button_w.as_ptr(),
            button_text.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
            16,
            40,
            110,
            32,
            hwnd,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        if b.is_null() {
            return Err(format!("button creation failed ({})", GetLastError()));
        }
        button = Some(b as i64);
        if kind == WindowKind::Focus {
            return Ok(WindowData {
                hwnd: hwnd as i64,
                title,
                button,
                edit: None,
            });
        }
        let edit_w = wide("Edit");
        let edit_text = wide("editable");
        let e = CreateWindowExW(
            0,
            edit_w.as_ptr(),
            edit_text.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            16,
            88,
            260,
            28,
            hwnd,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        if e.is_null() {
            return Err(format!("edit creation failed ({})", GetLastError()));
        }
        edit = Some(e as i64);
    }
    Ok(WindowData {
        hwnd: hwnd as i64,
        title,
        button,
        edit,
    })
}

unsafe fn clear_private_desk(hdesk: HANDLE, skip: &[i64]) -> bool {
    let deadline = Instant::now() + teardown_timeout();
    loop {
        let all = enum_desktop(hdesk);
        let extra: Vec<i64> = all.into_iter().filter(|h| !skip.contains(h)).collect();
        if extra.is_empty() {
            return true;
        }
        for &h in &extra {
            let mut pid = 0u32;
            let owner_tid = GetWindowThreadProcessId(h as HWND, &mut pid);
            if pid == std::process::id() && owner_tid == GetCurrentThreadId() {
                DestroyWindow(h as HWND);
            } else if owner_tid != 0 {
                PostThreadMessageW(owner_tid, WM_QUIT, 0, 0);
            }
        }
        pump();
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(derived_pump_poll_ms(10)));
    }
}

/// SetThreadDesktop can refuse transiently while teardown settles, and
/// with ERROR_BUSY (170) for as long as a peer thread holds an entered
/// desktop switch in this process. Under parallel load that busy window
/// outlasts one TEARDOWN_TIMEOUT, so the restore budget is three of them;
/// the common case still succeeds on the first attempt.
unsafe fn restore_thread_desktop(hdesk: HANDLE) -> (bool, u32, u32) {
    let deadline = Instant::now() + teardown_timeout() * 3;
    let mut attempts = 0u32;
    loop {
        attempts += 1;
        if SetThreadDesktop(hdesk) != 0 {
            return (true, 0, attempts);
        }
        let error = GetLastError();
        if Instant::now() >= deadline {
            return (false, error, attempts);
        }
        pump();
        thread::sleep(Duration::from_millis(derived_pump_poll_ms(10)));
    }
}

unsafe fn destroy_created(windows: &[i64]) -> ThreadTeardown {
    let created = windows.len();
    for &h in windows {
        PostMessageW(h as HWND, WM_CLOSE, 0, 0);
    }
    let deadline = Instant::now() + teardown_timeout();
    loop {
        pump();
        if windows.iter().all(|&h| IsWindow(h as HWND) == 0) {
            break;
        }
        if Instant::now() >= deadline {
            for &h in windows {
                if IsWindow(h as HWND) != 0 {
                    DestroyWindow(h as HWND);
                }
            }
            pump();
            break;
        }
        thread::sleep(Duration::from_millis(derived_pump_poll_ms(5)));
    }
    let destroyed = windows
        .iter()
        .filter(|&&h| IsWindow(h as HWND) == 0)
        .count();
    let remaining = enum_desktop(GetThreadDesktop(GetCurrentThreadId()));
    let desktop_empty = remaining.is_empty();
    ThreadTeardown {
        created,
        destroyed,
        desktop_empty,
        restored: false,
        restore_error: 0,
        restore_attempts: 0,
    }
}

fn thread_main(name: String, owner_raw: usize, desk_raw: usize, rx: Receiver<Command>, seq: u64) {
    unsafe {
        let owner = owner_raw as HANDLE;
        let desk = desk_raw as HANDLE;
        if SetThreadDesktop(desk) == 0 {
            return;
        }
        let class = wide(&format!(
            "HandPrivateDesk_{}_{}_{}",
            std::process::id(),
            seq,
            name
        ));
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(wndproc);
        wc.lpszClassName = class.as_ptr();
        if RegisterClassW(&wc) == 0 {
            return;
        }
        let mut windows: Vec<i64> = Vec::new();
        let hidden_title = format!("hand_private_handshake_{seq}");
        let hidden = create_window(class.as_ptr(), &hidden_title, WS_OVERLAPPEDWINDOW);
        if hidden.is_null() {
            return;
        }
        windows.push(hidden as i64);
        loop {
            pump();
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(Command::Handshake { reply }) => {
                    let _ = reply.send(true);
                }
                Ok(Command::Create { kind, title, reply }) => {
                    let made = create_fixture(kind, title, class.clone());
                    if let Ok(ref data) = made {
                        windows.push(data.hwnd);
                    }
                    let _ = reply.send(made);
                }
                Ok(Command::Move {
                    hwnd,
                    x,
                    y,
                    w,
                    h,
                    reply,
                }) => {
                    let ok = SetWindowPos(
                        hwnd as HWND,
                        std::ptr::null_mut(),
                        x,
                        y,
                        w,
                        h,
                        SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                    ) != 0;
                    let result = if ok {
                        Ok((dwm_rect(hwnd as HWND), client_rect(hwnd as HWND)))
                    } else {
                        Err(format!("SetWindowPos failed ({})", GetLastError()))
                    };
                    let _ = reply.send(result);
                }
                Ok(Command::Focus { hwnd, reply }) => {
                    let _ = reply.send(focus_on_thread(desk, hwnd as HWND));
                }
                Ok(Command::Focused { reply }) => {
                    let _ = reply.send(GetFocus() as i64);
                }
                Ok(Command::Hide { hwnd, reply }) => {
                    let shown = ShowWindow(hwnd as HWND, SW_HIDE);
                    let _ = reply.send(if shown == 0 {
                        Err(format!("SW_HIDE failed for {hwnd}"))
                    } else {
                        Ok(shown)
                    });
                }
                Ok(Command::Shutdown { reply }) => {
                    let mut done = destroy_created(&windows);
                    pump();
                    let _ = clear_private_desk(desk, &windows);
                    let (restored, restore_error, restore_attempts) = restore_thread_desktop(owner);
                    done.restored = restored;
                    done.restore_error = restore_error;
                    done.restore_attempts = restore_attempts;
                    if !restored || restore_attempts > 1 {
                        eprintln!("RESTORE_DIAG ok={restored} error={restore_error} attempts={restore_attempts}");
                    }
                    pump();
                    done.desktop_empty = enum_desktop(desk).is_empty();
                    let _ = reply.send(done);
                    return;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct PrivateWindow {
    pub hwnd: i64,
    pub dwm_rect: Rect,
    pub client_rect: Rect,
    pub title: String,
    pub kind: WindowKind,
    pub button: Option<i64>,
    pub edit: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Membership {
    pub absent_from_owner_enum_windows: bool,
    pub present_in_private_enum_desktop_windows: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnerSample {
    pub foreground: i64,
    pub cursor_x: i32,
    pub cursor_y: i32,
    pub input_tick: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnerChange {
    pub before: OwnerSample,
    pub after: OwnerSample,
    pub foreground_changed: bool,
    pub cursor_changed: bool,
    pub input_tick_changed: bool,
}

impl OwnerChange {
    pub fn unchanged(&self) -> bool {
        !self.foreground_changed && !self.cursor_changed
    }

    pub fn no_steal(&self) -> bool {
        self.unchanged() || self.input_tick_changed
    }
}

pub struct OwnerDeskGuard {
    before: OwnerSample,
}

impl OwnerDeskGuard {
    pub fn start() -> Self {
        Self {
            before: sample_owner(),
        }
    }

    pub fn end(&self) -> OwnerChange {
        let after = sample_owner();
        OwnerChange {
            before: self.before,
            after,
            foreground_changed: self.before.foreground != after.foreground,
            cursor_changed: self.before.cursor_x != after.cursor_x
                || self.before.cursor_y != after.cursor_y,
            input_tick_changed: self.before.input_tick != after.input_tick,
        }
    }
}

fn sample_owner() -> OwnerSample {
    let mut p = POINT { x: 0, y: 0 };
    let mut input: LASTINPUTINFO = unsafe { std::mem::zeroed() };
    input.cbSize = std::mem::size_of::<LASTINPUTINFO>() as u32;
    let ok = unsafe { GetCursorPos(&mut p) } != 0;
    let tick_ok = unsafe { GetLastInputInfo(&mut input) } != 0;
    OwnerSample {
        foreground: unsafe { GetForegroundWindow() as i64 },
        cursor_x: if ok { p.x } else { i32::MIN },
        cursor_y: if ok { p.y } else { i32::MIN },
        input_tick: if tick_ok { input.dwTime } else { 0 },
    }
}

#[derive(Debug, Clone)]
pub struct TeardownProof {
    pub windows_created: usize,
    pub windows_destroyed: usize,
    pub desktop_empty: bool,
    pub thread_joined: bool,
    pub caller_restored: bool,
    pub thread_restored: bool,
    pub shutdown_answered: bool,
    pub desktop_closed: bool,
    pub close_error: u32,
    pub open_after_close_null: bool,
    pub processes_started: usize,
    pub proven: bool,
}

impl TeardownProof {
    pub fn published_fields_ok(&self) -> bool {
        self.shutdown_answered
            && self.thread_joined
            && self.caller_restored
            && self.thread_restored
            && self.desktop_empty
            && self.windows_created > 0
            && self.windows_created == self.windows_destroyed
            && self.desktop_closed
            && self.close_error == 0
            && self.open_after_close_null
    }

    pub fn finalize(mut self) -> Self {
        self.proven = self.published_fields_ok();
        self
    }
}

pub struct PrivateDesk {
    name: String,
    desk: HANDLE,
    owner: HANDLE,
    tx: Option<Sender<Command>>,
    thread: Option<JoinHandle<()>>,
    entered: std::cell::Cell<bool>,
    proof: Option<TeardownProof>,
}

impl PrivateDesk {
    pub fn start() -> Result<Self, PrivateDeskError> {
        let seq = SEQ.fetch_add(1, Ordering::SeqCst);
        let name = unique_name("hand_private_desk");
        let name_w = wide(&name);
        let owner = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
        if owner.is_null() {
            return Err(last_error(
                PrivateDeskErrorKind::Desktop,
                "start",
                "GetThreadDesktop",
            ));
        }
        let desk = unsafe {
            CreateDesktopW(
                name_w.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                DESKTOP_ALL_ACCESS,
                std::ptr::null(),
            )
        };
        if desk.is_null() {
            return Err(last_error(
                PrivateDeskErrorKind::Desktop,
                "start",
                "CreateDesktopW",
            ));
        }
        let (tx, rx) = mpsc::channel();
        let owner_bits = owner as usize;
        let desk_bits = desk as usize;
        let thread_name = name.clone();
        let thread =
            thread::spawn(move || thread_main(thread_name, owner_bits, desk_bits, rx, seq));
        let mut desk = PrivateDesk {
            name,
            desk,
            owner,
            tx: Some(tx),
            thread: Some(thread),
            entered: std::cell::Cell::new(false),
            proof: None,
        };
        let (reply_tx, reply_rx) = mpsc::channel();
        let ok = match desk
            .tx
            .as_ref()
            .unwrap()
            .send(Command::Handshake { reply: reply_tx })
        {
            Ok(()) => timed_recv_priv(&reply_rx, command_timeout()).unwrap_or(false),
            Err(_) => false,
        };
        if !ok {
            desk.shutdown();
            return Err(err(
                PrivateDeskErrorKind::Desktop,
                "start",
                "private desktop setup timed out",
            ));
        }
        Ok(desk)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn desktop_name_of(hwnd: i64) -> Result<String, PrivateDeskError> {
        let names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
        names.get(&hwnd).cloned().ok_or_else(|| {
            err(
                PrivateDeskErrorKind::Window,
                "desktop_name_of",
                format!("unknown hwnd {hwnd}"),
            )
        })
    }

    pub fn fixture(&self, kind: WindowKind) -> Result<PrivateWindow, PrivateDeskError> {
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| err(PrivateDeskErrorKind::Window, "fixture", "desk is shut down"))?;
        let (reply_tx, reply_rx) = mpsc::channel();
        let title = format!(
            "hand_private_{}_{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        );
        tx.send(Command::Create {
            kind,
            title,
            reply: reply_tx,
        })
        .map_err(|_| {
            err(
                PrivateDeskErrorKind::Window,
                "fixture",
                "window thread stopped",
            )
        })?;
        let data = timed_recv_priv(&reply_rx, command_timeout())
            .map_err(|_| {
                err(
                    PrivateDeskErrorKind::Window,
                    "fixture",
                    "window creation timed out",
                )
            })?
            .map_err(|e| err(PrivateDeskErrorKind::Window, "fixture", e))?;
        NAMES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(data.hwnd, self.name.clone());
        Ok(PrivateWindow {
            hwnd: data.hwnd,
            dwm_rect: unsafe { dwm_rect(data.hwnd as HWND) },
            client_rect: unsafe { client_rect(data.hwnd as HWND) },
            title: data.title,
            kind,
            button: data.button,
            edit: data.edit,
        })
    }

    pub fn move_to(
        &self,
        hwnd: i64,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) -> Result<Rect, PrivateDeskError> {
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| err(PrivateDeskErrorKind::Window, "move_to", "desk is shut down"))?;
        let (reply_tx, reply_rx) = mpsc::channel();
        tx.send(Command::Move {
            hwnd,
            x,
            y,
            w,
            h,
            reply: reply_tx,
        })
        .map_err(|_| {
            err(
                PrivateDeskErrorKind::Window,
                "move_to",
                "window thread stopped",
            )
        })?;
        let (dwm, _) = timed_recv_priv(&reply_rx, command_timeout())
            .map_err(|_| err(PrivateDeskErrorKind::Window, "move_to", "move timed out"))?
            .map_err(|e| err(PrivateDeskErrorKind::Window, "move_to", e))?;
        Ok(dwm)
    }

    pub fn focus(&self, hwnd: i64) -> Result<i64, PrivateDeskError> {
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| err(PrivateDeskErrorKind::Focus, "focus", "desk is shut down"))?;
        let (reply_tx, reply_rx) = mpsc::channel();
        tx.send(Command::Focus {
            hwnd,
            reply: reply_tx,
        })
        .map_err(|_| {
            err(
                PrivateDeskErrorKind::Focus,
                "focus",
                "window thread stopped",
            )
        })?;
        timed_recv_priv(&reply_rx, command_timeout())
            .map_err(|_| err(PrivateDeskErrorKind::Focus, "focus", "focus timed out"))?
            .map_err(|e| err(PrivateDeskErrorKind::Focus, "focus", e))
    }

    pub fn focused(&self) -> Result<i64, PrivateDeskError> {
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| err(PrivateDeskErrorKind::Focus, "focused", "desk is shut down"))?;
        let (reply_tx, reply_rx) = mpsc::channel();
        tx.send(Command::Focused { reply: reply_tx }).map_err(|_| {
            err(
                PrivateDeskErrorKind::Focus,
                "focused",
                "window thread stopped",
            )
        })?;
        timed_recv_priv(&reply_rx, command_timeout()).map_err(|_| {
            err(
                PrivateDeskErrorKind::Focus,
                "focused",
                "focus query timed out",
            )
        })
    }

    pub fn hide(&self, hwnd: i64) -> Result<(), PrivateDeskError> {
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| err(PrivateDeskErrorKind::Window, "hide", "desk is shut down"))?;
        let (reply_tx, reply_rx) = mpsc::channel();
        tx.send(Command::Hide {
            hwnd,
            reply: reply_tx,
        })
        .map_err(|_| {
            err(
                PrivateDeskErrorKind::Window,
                "hide",
                "window thread stopped",
            )
        })?;
        timed_recv_priv(&reply_rx, command_timeout())
            .map_err(|_| err(PrivateDeskErrorKind::Window, "hide", "hide timed out"))?
            .map_err(|e| err(PrivateDeskErrorKind::Window, "hide", e))?;
        Ok(())
    }

    pub fn enter(&self) -> Result<(), PrivateDeskError> {
        if unsafe { SetThreadDesktop(self.desk) } == 0 {
            return Err(last_error(
                PrivateDeskErrorKind::Desktop,
                "enter",
                "SetThreadDesktop",
            ));
        }
        self.entered.set(true);
        Ok(())
    }

    pub fn leave(&self) -> Result<(), PrivateDeskError> {
        if unsafe { SetThreadDesktop(self.owner) } == 0 {
            return Err(last_error(
                PrivateDeskErrorKind::Desktop,
                "leave",
                "SetThreadDesktop",
            ));
        }
        self.entered.set(false);
        Ok(())
    }

    pub fn class_of(hwnd: i64) -> String {
        let mut buf = vec![0u16; 256];
        let n = unsafe { GetClassNameW(hwnd as HWND, buf.as_mut_ptr(), buf.len() as i32) };
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize])
    }

    pub fn window_rect(hwnd: i64) -> Rect {
        unsafe { window_rect(hwnd as HWND) }
    }

    pub fn membership(&self, hwnd: i64) -> Membership {
        let current = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
        let owner_list = if current == self.owner {
            enum_owner()
        } else {
            enum_desktop(self.owner)
        };
        let private_list = enum_desktop(self.desk);
        Membership {
            absent_from_owner_enum_windows: !owner_list.contains(&hwnd),
            present_in_private_enum_desktop_windows: private_list.contains(&hwnd),
        }
    }

    pub fn close(mut self) -> TeardownProof {
        self.shutdown();
        self.proof.clone().expect("teardown proof")
    }

    fn shutdown(&mut self) {
        if self.proof.is_some() {
            return;
        }
        let mut caller_restored = true;
        if self.entered.get() {
            caller_restored = unsafe { restore_thread_desktop(self.owner).0 };
            self.entered.set(false);
        }
        let mut thread_done = ThreadTeardown {
            created: 0,
            destroyed: 0,
            desktop_empty: false,
            restored: false,
            restore_error: 0,
            restore_attempts: 0,
        };
        let mut received = false;
        if let Some(tx) = self.tx.take() {
            let (reply_tx, reply_rx) = mpsc::channel();
            if tx.send(Command::Shutdown { reply: reply_tx }).is_ok() {
                // Owner shutdown runs destroy (1x), clear (1x), and restore
                // (3x) against TEARDOWN_TIMEOUT in sequence, so its reply
                // can legally arrive at five timeouts. Judge it at six.
                if let Ok(done) = reply_rx.recv_timeout(teardown_timeout() * 6) {
                    thread_done = done;
                    received = true;
                }
            }
        }
        let joined = match self.thread.take() {
            Some(handle) => handle.join().is_ok(),
            None => false,
        };
        let mut closed = false;
        let mut close_error = 0u32;
        let mut open_null = false;
        if received {
            let name_w = wide(&self.name);
            let deadline = Instant::now() + teardown_timeout();
            loop {
                closed = unsafe { CloseDesktop(self.desk) } != 0;
                if closed {
                    close_error = 0;
                    break;
                }
                close_error = unsafe { GetLastError() };
                if Instant::now() >= deadline {
                    break;
                }
                thread::sleep(Duration::from_millis(derived_pump_poll_ms(25)));
            }
            // rows_foreign may hold a retained handle to this desktop for
            // later cross-desktop reads; release it first so the probe
            // measures leaked handles, not the deliberate cache.
            crate::target::release_retained_desktop(&self.name);
            let probe_deadline = Instant::now() + teardown_timeout();
            loop {
                let reopen = unsafe { OpenDesktopW(name_w.as_ptr(), 0, 0, DESKTOP_READOBJECTS) };
                if reopen.is_null() {
                    open_null = true;
                    break;
                }
                unsafe { CloseDesktop(reopen) };
                if Instant::now() >= probe_deadline {
                    break;
                }
                thread::sleep(Duration::from_millis(derived_pump_poll_ms(25)));
            }
        }
        self.proof = Some(
            TeardownProof {
                windows_created: thread_done.created,
                windows_destroyed: thread_done.destroyed,
                desktop_empty: thread_done.desktop_empty,
                thread_joined: joined,
                caller_restored,
                thread_restored: thread_done.restored,
                shutdown_answered: received,
                desktop_closed: closed,
                close_error,
                open_after_close_null: open_null,
                processes_started: 0,
                proven: false,
            }
            .finalize(),
        );
    }
}

impl Drop for PrivateDesk {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn request_paint(hwnd: i64) -> Result<(), PrivateDeskError> {
    let mut result = 0usize;
    let paint_t0 = Instant::now();
    let answered = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::SendMessageTimeoutW(
            hwnd as HWND,
            WM_PAINT_REQUEST,
            0,
            0,
            SMTO_ABORTIFHUNG,
            paint_timeout_ms(),
            &mut result,
        )
    };
    if answered != 0 {
        note_priv_ms(1, paint_t0.elapsed().as_millis() as u64);
    }
    if answered == 0 {
        return Err(err(
            PrivateDeskErrorKind::Window,
            "request_paint",
            format!("timed out for hwnd {hwnd}"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_unit_tests_can_use_the_shared_private_desk() {
        let desk = PrivateDesk::start().expect("private desk");
        let w = desk.fixture(WindowKind::Paint).expect("fixture");
        let m = desk.membership(w.hwnd);
        assert_eq!(
            m,
            Membership {
                absent_from_owner_enum_windows: true,
                present_in_private_enum_desktop_windows: true,
            }
        );
        assert_eq!(
            PrivateDesk::desktop_name_of(w.hwnd).expect("name"),
            desk.name()
        );
        let proof = desk.close();
        assert!(proof.proven, "{proof:?}");
    }

    #[test]
    fn harness_contract_proves_private_windows_and_teardown() {
        let desk = PrivateDesk::start().expect("private desk");
        let paint = desk.fixture(WindowKind::Paint).expect("paint fixture");
        let controls = desk
            .fixture(WindowKind::Controls)
            .expect("controls fixture");
        let movable = desk
            .fixture(WindowKind::Resizable)
            .expect("resizable fixture");
        let focusable = desk.fixture(WindowKind::Focus).expect("focus fixture");
        for window in [&paint, &controls, &movable, &focusable] {
            let m = desk.membership(window.hwnd);
            assert_eq!(
                m,
                Membership {
                    absent_from_owner_enum_windows: true,
                    present_in_private_enum_desktop_windows: true,
                }
            );
        }
        assert_eq!(
            PrivateDesk::class_of(controls.button.expect("button")),
            "Button"
        );
        assert_eq!(PrivateDesk::class_of(controls.edit.expect("edit")), "Edit");
        let moved = desk
            .move_to(movable.hwnd, 140, 90, 420, 300)
            .expect("move_to");
        assert_eq!(moved.left, 147);
        let button = focusable.button.expect("focus button");
        desk.focus(button).expect("focus");
        assert_eq!(desk.focused().expect("focused hwnd"), button);
        let proof = desk.close();
        assert!(proof.proven, "{proof:?}");
        assert!(proof.published_fields_ok(), "{proof:?}");
    }

    #[test]
    fn focus_failure_returns_a_typed_error() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
        let desk = PrivateDesk::start().expect("private desk");
        let w = desk.fixture(WindowKind::Focus).expect("focus fixture");
        let button = w.button.expect("focus button");
        let before = desk.focused().expect("focused before");
        unsafe {
            EnableWindow(button as _, 0);
        }
        let error = desk
            .focus(button)
            .expect_err("a disabled control cannot take focus");
        assert_eq!(error.kind, PrivateDeskErrorKind::Focus);
        assert_eq!(error.phase, "focus");
        assert!(error.detail.contains("the focus did not land"), "{error:?}");
        assert_eq!(desk.focused().expect("focused after"), before);
        println!(
            "FOCUS_ERROR kind={:?} phase={} detail={}",
            error.kind, error.phase, error.detail
        );
        let proof = desk.close();
        println!("TEARDOWN_PROOF {proof:?}");
        assert!(proof.proven, "{proof:?}");
    }

    #[test]
    fn teardown_proven_follows_only_the_published_fields() {
        let all_true = TeardownProof {
            windows_created: 2,
            windows_destroyed: 2,
            desktop_empty: true,
            thread_joined: true,
            caller_restored: true,
            thread_restored: true,
            shutdown_answered: true,
            desktop_closed: true,
            close_error: 0,
            open_after_close_null: true,
            processes_started: 0,
            proven: false,
        };
        let proof = all_true.clone().finalize();
        println!("PROOF_ALL_TRUE {proof:?}");
        assert!(proof.proven, "{proof:?}");
        assert!(proof.published_fields_ok(), "{proof:?}");
        let mut broken = all_true;
        broken.thread_restored = false;
        let proof = broken.finalize();
        println!("PROOF_ONE_FALSE {proof:?}");
        assert!(!proof.proven, "{proof:?}");
        assert!(!proof.published_fields_ok(), "{proof:?}");
    }
}
