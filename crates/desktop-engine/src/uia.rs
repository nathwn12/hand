//! UIA element backend (puppet.py:1097-1201, 1391-1439).
//!
//! RawViewWalker walk mirroring `uiautomation` (which binds
//! `ViewWalker = IUIAutomation.RawViewWalker`), plus Invoke/SelectionItem/
//! Toggle activation. Enumeration is read-only (no focus/input) and is the
//! parity surface. Activation paths are implemented for live use and marked
//! `unconfirmed: activation needs owner permission` - never exercised by the
//! headless parity harness, which uses `dry_run` resolution only.
//!
//! Raw COM notes (windows-sys has no UIA interface definitions, only GUID and
//! pattern-ID constants): every call below dispatches through an explicit
//! vtable slot. Slot indices are taken verbatim from the `windows` 0.58
//! generated `_Vtbl` structs (the crate this file migrates from):
//! IUnknown = QueryInterface(0), AddRef(1), Release(2);
//! IUIAutomation: ElementFromHandle(6), RawViewWalker(16);
//! IUIAutomationTreeWalker: GetParentElement(3), GetFirstChildElement(4),
//! GetNextSiblingElement(6); IUIAutomationElement: GetCurrentPattern(16),
//! CurrentControlType(21), CurrentName(23), CurrentAutomationId(29),
//! CurrentBoundingRectangle(43); Invoke/Select/Toggle patterns: method(3).
//! ExpandCollapse: Expand(3), Collapse(4), CurrentExpandCollapseState(5).
//! RangeValue: SetValue(f64)(3), CurrentValue(4), CurrentIsReadOnly(5),
//! CurrentMaximum(6), CurrentMinimum(7). TextPattern: DocumentRange(7);
//! TextRange.GetText(maxLen, out BSTR)(12). Slot indices taken verbatim
//! from the `windows` 0.61 generated `_Vtbl` structs.
//! IIDs are the `define_interface!` GUIDs from the same source.
//! Error text uses `crate::hr_text`, which replicates `windows::core::Error`'s
//! Display (`"{message} (0x{HR:08X})"`) via the identical FormatMessage call.

use crate::ELEMENT_CAP;
use serde_json::{Map, Value};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::{SysAllocStringLen, SysFreeString, HWND, RECT};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows_sys::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, UIA_ExpandCollapsePatternId, UIA_InvokePatternId,
    UIA_RangeValuePatternId, UIA_ScrollPatternId, UIA_SelectionItemPatternId, UIA_TextPatternId,
    UIA_TogglePatternId, UIA_ValuePatternId,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, IsChild, IsWindow,
    GUITHREADINFO,
};

/// Process-wide and never reset. Counts `walk_page` calls only; callers read deltas.
pub static WALK_COUNT: AtomicU64 = AtomicU64::new(0);
/// Process-wide and never reset. Counts `resolve_path_el` child visits only.
/// These COM walks do not enter `walk_page` and are invisible to `WALK_COUNT`.
pub static PATH_WALK_COUNT: AtomicU64 = AtomicU64::new(0);
pub static WALK_NS: AtomicU64 = AtomicU64::new(0);
/// Test seam: force the raw source so served-level golden output can be
/// captured before and after the cached source is used.
pub static FORCE_RAW_WALK: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

const IID_IUIAUTOMATION: GUID = GUID::from_u128(0x30cbe57d_d9d0_452a_ab13_7ac5ac4825ee);
const IID_IUIAUTOMATION2: GUID = GUID::from_u128(0x34723aff_0c9d_49d0_9896_7ab52df8cd8a);
const IID_INVOKE_PATTERN: GUID = GUID::from_u128(0xfb377fbe_8ea6_46d5_9c73_6499642d3059);
const IID_SELECTIONITEM_PATTERN: GUID = GUID::from_u128(0xa8efa66a_0fda_421a_9194_38021f3578ea);
const IID_TOGGLE_PATTERN: GUID = GUID::from_u128(0x94cf8058_9b8d_4ab9_8bfd_4cd0a33c8c70);
const IID_VALUE_PATTERN: GUID = GUID::from_u128(0xa94cd8b1_0844_4cd6_9d2d_640537ab39e9);
const IID_EXPANDCOLLAPSE_PATTERN: GUID = GUID::from_u128(0x619be086_1f4e_4ee4_bafa_210128738730);
const IID_RANGEVALUE_PATTERN: GUID = GUID::from_u128(0x59213f4f_7346_49e5_b120_80555987a148);
const IID_TEXT_PATTERN: GUID = GUID::from_u128(0x32eba289_3583_42c9_9c59_3b6d9a1e9b6a);
const IID_SCROLL_PATTERN: GUID = GUID::from_u128(0x88f4d42a_e881_459d_a77c_73bbbb7e02dc);

const IDX_QI: usize = 0;
const IDX_ADDREF: usize = 1;
const IDX_RELEASE: usize = 2;
const IDX_ELEMENT_FROM_HANDLE: usize = 6;
const IDX_RAW_VIEW_WALKER: usize = 16;
const IDX_FIRST_CHILD: usize = 4;
const IDX_NEXT_SIBLING: usize = 6;
const IDX_GET_PATTERN: usize = 16;
const IDX_CONTROL_TYPE: usize = 21;
const IDX_NAME: usize = 23;
const IDX_AUTOMATION_ID: usize = 29;
const IDX_BOUNDING_RECT: usize = 43;
const IDX_PATTERN_FIRE: usize = 3;
const IDX_VALUE_SET: usize = 3;
const IDX_VALUE_CURRENT: usize = 4;
const IDX_VALUE_IS_READONLY: usize = 5;
/// TogglePattern: Toggle(3), CurrentToggleState(4), CachedToggleState(5).
const IDX_TOGGLE_CURRENT_STATE: usize = 4;
/// SelectionItemPattern: Select(3), AddToSelection(4), RemoveFromSelection(5),
/// CurrentIsSelected(6), CurrentSelectionContainer(7). Slot 6, not 4.
const IDX_SELECTION_IS_SELECTED: usize = 6;
/// ExpandCollapse vtbl (see IID note): Expand(3), Collapse(4),
/// CurrentExpandCollapseState(5).
const IDX_EXPAND: usize = 3;
const IDX_COLLAPSE: usize = 4;
const IDX_CURRENT_EXPANDCOLLAPSE_STATE: usize = 5;
/// RangeValue vtbl: SetValue(f64)(3), CurrentValue(4),
/// CurrentIsReadOnly(5), CurrentMaximum(6), CurrentMinimum(7).
const IDX_RANGE_SET_VALUE: usize = 3;
const IDX_RANGE_VALUE: usize = 4;
const IDX_RANGE_IS_READONLY: usize = 5;
const IDX_RANGE_MAXIMUM: usize = 6;
const IDX_RANGE_MINIMUM: usize = 7;
/// TextPattern.DocumentRange is slot 7, NOT 3. TextRange.GetText is slot 12
/// (_Vtbl: base + Clone(3), Compare(4), CompareEndpoints(5),
/// ExpandToEnclosingUnit(6), FindAttribute(7), FindText(8),
/// GetAttributeValue(9), GetBoundingRectangles(10), GetEnclosingElement(11),
/// GetText(12)). Verified against windows 0.61 generated source.
const IDX_TEXT_DOCUMENT_RANGE: usize = 7;
const IDX_TEXTRANGE_GET_TEXT: usize = 12;
/// ScrollPattern vtbl: Scroll(horizontalAmount, verticalAmount)(3),
/// SetScrollPercent(4). Amounts are the i32 ScrollAmount enum.
const IDX_SCROLL_SCROLL: usize = 3;
/// ScrollAmount enum values (windows 0.61 generated source).
const SCROLL_NO_AMOUNT: i32 = 2;
const SCROLL_SMALL_DECREMENT: i32 = 1;
const SCROLL_SMALL_INCREMENT: i32 = 4;
/// IUIAutomationElement::CurrentIsEnabled dedicated getter (slot 28 in the
/// windows 0.58 `IUIAutomationElement_Vtbl` above: base IUnknown(0,1,2) then
/// SetFocus(3) through GetCurrentPattern(16), the cached variants, and the
/// per-property getters up to CurrentIsEnabled(28)).
const IDX_CURRENT_IS_ENABLED: usize = 28;
/// IUIAutomation: CreateTreeWalker(13), CreateCacheRequest(20), CreateTrueCondition(21).
const IDX_CREATE_TREE_WALKER: usize = 13;
const IDX_CREATE_TRUE_CONDITION: usize = 21;
const IDX_CREATE_CACHE_REQUEST: usize = 20;
const IDX_GET_AUTO_SET_FOCUS: usize = 58;
const IDX_SET_AUTO_SET_FOCUS: usize = 59;
/// IUIAutomationCacheRequest: AddProperty(3), AddPattern(4), put_AutomationElementMode(11).
const IDX_ADD_PROPERTY: usize = 3;
const IDX_ADD_PATTERN: usize = 4;
const IDX_SET_AUTOMATION_ELEMENT_MODE: usize = 11;
/// IUIAutomationTreeWalker BuildCache variants: FirstChild(10), NextSibling(12).
const IDX_FIRST_CHILD_BUILD_CACHE: usize = 10;
const IDX_NEXT_SIBLING_BUILD_CACHE: usize = 12;
/// IUIAutomationElement cached getters and GetCachedPattern(17).
const IDX_GET_CACHED_PATTERN: usize = 17;
const IDX_CACHED_CONTROL_TYPE: usize = 53;
const IDX_CACHED_NAME: usize = 55;
const IDX_CACHED_AUTOMATION_ID: usize = 61;
const IDX_CACHED_BOUNDING_RECT: usize = 75;
/// Current/CachedIsOffscreen slots (windows 0.58/0.62 generated vtbls,
/// calibrated +2 over the base-collapsed field index like the slots above).
const IDX_CURRENT_IS_OFFSCREEN: usize = 38;
const IDX_CACHED_IS_OFFSCREEN: usize = 70;
/// UIAutomation property IDs (windows 0.58 generated constants).
const UIA_BOUNDING_RECTANGLE_PROPERTY_ID: i32 = 30001;
const UIA_CONTROL_TYPE_PROPERTY_ID: i32 = 30003;
const UIA_NAME_PROPERTY_ID: i32 = 30005;
const UIA_IS_ENABLED_PROPERTY_ID: i32 = 30010;
const UIA_AUTOMATION_ID_PROPERTY_ID: i32 = 30011;
const UIA_IS_OFFSCREEN_PROPERTY_ID: i32 = 30022;
/// AutomationElementMode_Full: cache full elements, not IDs only.
const AUTOMATION_ELEMENT_MODE_FULL: i32 = 1;

/// Owning COM interface pointer: AddRef on clone, Release on drop.
/// Mirrors `windows::core::Interface` ownership exactly (every successful
/// out-param carries one ref; every clone AddRefs).
struct Iface(*mut c_void);

/// Adopt one owned ref; a null out-param is a failure even when the
/// HRESULT says otherwise (the `windows` build mapped null through
/// `Type::from_abi` to Err the same way).
fn adopt_out(out: *mut c_void, hr: HRESULT) -> Result<Iface, HRESULT> {
    if hr == 0 && !out.is_null() {
        Ok(Iface(out))
    } else {
        Err(hr)
    }
}

impl Iface {
    /// Adopt one owned ref; null if the call failed.
    unsafe fn adopt(p: *mut c_void) -> Option<Self> {
        if p.is_null() {
            None
        } else {
            Some(Self(p))
        }
    }

    unsafe fn slot<F: Copy>(&self, index: usize) -> F {
        let vtbl = *(self.0 as *mut *const F);
        *vtbl.add(index)
    }

    unsafe fn query(&self, iid: &GUID) -> Result<Self, HRESULT> {
        type QI = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
        let f: QI = self.slot(IDX_QI);
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = f(self.0, iid, &mut out);
        adopt_out(out, hr)
    }
}

impl Clone for Iface {
    fn clone(&self) -> Self {
        unsafe {
            type AR = unsafe extern "system" fn(*mut c_void) -> u32;
            let f: AR = self.slot(IDX_ADDREF);
            f(self.0);
        }
        Self(self.0)
    }
}

impl Drop for Iface {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                type Rel = unsafe extern "system" fn(*mut c_void) -> u32;
                let f: Rel = self.slot(IDX_RELEASE);
                f(self.0);
            }
        }
    }
}

/// Initialise this thread's COM apartment `COINIT_MULTITHREADED`. UIA objects
/// are free-threaded (CUIAutomation is `ThreadingModel=Both`), so every entry
/// point below may create, use and release them on any MTA thread, including
/// the bounded helper thread `crate::deadline` runs on. No interface is cached
/// across calls, so nothing is ever shared between threads.
pub(crate) fn ensure_com() {
    unsafe {
        CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32);
    }
}

fn cocreate(clsid: &GUID, iid: &GUID) -> Result<Iface, HRESULT> {
    unsafe {
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(clsid, std::ptr::null_mut(), CLSCTX_ALL, iid, &mut out);
        if hr == 0 {
            Iface::adopt(out).ok_or(hr)
        } else {
            Err(hr)
        }
    }
}

fn automation() -> Result<Iface, String> {
    ensure_com();
    match cocreate(&CUIAutomation8, &IID_IUIAUTOMATION2) {
        Ok(iface) => {
            disable_auto_set_focus(&iface)?;
            Ok(iface)
        }
        Err(hr8) => {
            let iface = cocreate(&CUIAutomation, &IID_IUIAUTOMATION).map_err(|hr| {
                format!(
                    "UIA CoCreateInstance failed: {} (CUIAutomation8/IUIAutomation2: {})",
                    crate::hr_text(hr),
                    crate::hr_text(hr8)
                )
            })?;
            let auto2 = unsafe { iface.query(&IID_IUIAUTOMATION2) }
                .map_err(|hr| format!("UIA AutoSetFocus disable failed: {}", crate::hr_text(hr)))?;
            disable_auto_set_focus(&auto2)?;
            Ok(iface)
        }
    }
}

fn disable_auto_set_focus(auto: &Iface) -> Result<(), String> {
    unsafe {
        type PutAutoSetFocus = unsafe extern "system" fn(*mut c_void, i32) -> HRESULT;
        let put: PutAutoSetFocus = auto.slot(IDX_SET_AUTO_SET_FOCUS);
        let hr = put(auto.0, 0);
        if hr != 0 {
            return Err(format!(
                "UIA AutoSetFocus disable failed: {}",
                crate::hr_text(hr)
            ));
        }
        type GetAutoSetFocus = unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT;
        let get: GetAutoSetFocus = auto.slot(IDX_GET_AUTO_SET_FOCUS);
        let mut v: i32 = 1;
        let hr = get(auto.0, &mut v);
        if hr != 0 || v != 0 {
            return Err(format!(
                "UIA AutoSetFocus disable failed: {} (AutoSetFocus={v})",
                crate::hr_text(hr)
            ));
        }
    }
    Ok(())
}

/// Import-check analogue of puppet.py `_uia_available` (no window touched).
pub fn uia_available() -> bool {
    automation().is_ok()
}

fn element_from_handle(auto: &Iface, hwnd: HWND) -> Result<Iface, HRESULT> {
    unsafe {
        type Efh = unsafe extern "system" fn(*mut c_void, HWND, *mut *mut c_void) -> HRESULT;
        let f: Efh = auto.slot(IDX_ELEMENT_FROM_HANDLE);
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = f(auto.0, hwnd, &mut out);
        adopt_out(out, hr)
    }
}

fn raw_view_walker(auto: &Iface) -> Result<Iface, HRESULT> {
    unsafe {
        type Rvw = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
        let f: Rvw = auto.slot(IDX_RAW_VIEW_WALKER);
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = f(auto.0, &mut out);
        adopt_out(out, hr)
    }
}

fn walker_child(walker: &Iface, index: usize, el: &Iface) -> Result<Iface, HRESULT> {
    unsafe {
        type WC = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT;
        let f: WC = walker.slot(index);
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = f(walker.0, el.0, &mut out);
        adopt_out(out, hr)
    }
}

fn el_bstr(el: &Iface, index: usize) -> String {
    unsafe {
        type GB = unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> HRESULT;
        let f: GB = el.slot(index);
        let mut out: *mut u16 = std::ptr::null_mut();
        if f(el.0, &mut out) != 0 || out.is_null() {
            return String::new();
        }
        let len = *((out as *const u8).sub(4) as *const u32) as usize / 2;
        let slice = std::slice::from_raw_parts(out, len);
        let s = String::from_utf16_lossy(slice);
        SysFreeString(out);
        s
    }
}

fn el_rect(el: &Iface) -> Vec<i64> {
    el_rect_at(el, IDX_BOUNDING_RECT)
}

fn el_rect_at(el: &Iface, index: usize) -> Vec<i64> {
    unsafe {
        type GR = unsafe extern "system" fn(*mut c_void, *mut RECT) -> HRESULT;
        let f: GR = el.slot(index);
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if f(el.0, &mut rc) != 0 {
            return vec![0, 0, 0, 0];
        }
        vec![
            rc.left as i64,
            rc.top as i64,
            (rc.right - rc.left) as i64,
            (rc.bottom - rc.top) as i64,
        ]
    }
}

fn el_control_type(el: &Iface) -> Option<i32> {
    el_i32_at(el, IDX_CONTROL_TYPE)
}

fn el_i32_at(el: &Iface, index: usize) -> Option<i32> {
    unsafe {
        type Gct = unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT;
        let f: Gct = el.slot(index);
        let mut ct: i32 = 0;
        if f(el.0, &mut ct) != 0 {
            None
        } else {
            Some(ct)
        }
    }
}

fn el_get_pattern(el: &Iface, pattern_id: i32) -> Result<Iface, HRESULT> {
    unsafe {
        type GP = unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> HRESULT;
        let f: GP = el.slot(IDX_GET_PATTERN);
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = f(el.0, pattern_id, &mut out);
        adopt_out(out, hr)
    }
}

fn el_is_enabled(el: &Iface) -> Option<bool> {
    unsafe {
        type GetEnabled = unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT;
        let f: GetEnabled = el.slot(IDX_CURRENT_IS_ENABLED);
        let mut v: i32 = 0;
        if f(el.0, &mut v) != 0 {
            None
        } else {
            Some(v != 0)
        }
    }
}

fn fire_pattern(pat: &Iface) -> HRESULT {
    unsafe {
        type Fire = unsafe extern "system" fn(*mut c_void) -> HRESULT;
        let f: Fire = pat.slot(IDX_PATTERN_FIRE);
        f(pat.0)
    }
}

/// Two-argument vtable call mirroring `fire_pattern`: ValuePattern.SetValue
/// lives at the same slot 3 but takes a BSTR (IUIAutomationValuePattern_Vtbl:
/// base IUnknown + SetValue(3), CurrentValue(4), CurrentIsReadOnly(5) per the
/// windows 0.58 generated vtbl). Allocates with SysAllocStringLen so empty
/// clears via a null BSTR; frees with SysFreeString like BSTR.
fn value_set(pat: &Iface, text: &str) -> HRESULT {
    unsafe {
        type SetV = unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT;
        let f: SetV = pat.slot(IDX_VALUE_SET);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let bstr: *const u16 = if wide.is_empty() {
            std::ptr::null()
        } else {
            SysAllocStringLen(wide.as_ptr(), wide.len() as u32)
        };
        if !wide.is_empty() && bstr.is_null() {
            return -2147024882; // E_OUTOFMEMORY
        }
        let hr = f(pat.0, bstr);
        if !bstr.is_null() {
            SysFreeString(bstr);
        }
        hr
    }
}

fn value_is_readonly(pat: &Iface) -> Option<bool> {
    unsafe {
        type Gir = unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT;
        let f: Gir = pat.slot(IDX_VALUE_IS_READONLY);
        let mut v: i32 = 0;
        if f(pat.0, &mut v) != 0 {
            None
        } else {
            Some(v != 0)
        }
    }
}

/// ValuePattern.CurrentValue(4) as a String. The out BSTR is length-prefixed
/// (u32 byte count before the pointer); read that prefix instead of importing
/// SysStringLen. Always SysFreeString'd, including the empty string.
fn value_current(pat: &Iface) -> Result<String, HRESULT> {
    unsafe {
        type Gcv = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
        let f: Gcv = pat.slot(IDX_VALUE_CURRENT);
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = f(pat.0, &mut out);
        if hr != 0 {
            return Err(hr);
        }
        if out.is_null() {
            return Ok(String::new());
        }
        let nbytes = *(out as *const u32).offset(-1) as usize;
        let units = std::slice::from_raw_parts(out as *const u16, nbytes / 2);
        let s = String::from_utf16_lossy(units);
        SysFreeString(out as *const u16);
        Ok(s)
    }
}

/// TogglePattern.CurrentToggleState(4) as the raw i32 (windows 0.61 enum:
/// Indeterminate=0, On=1, Off=2).
fn toggle_state_raw(pat: &Iface) -> Result<i32, HRESULT> {
    unsafe {
        type Gts = unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT;
        let f: Gts = pat.slot(IDX_TOGGLE_CURRENT_STATE);
        let mut v: i32 = -1;
        let hr = f(pat.0, &mut v);
        if hr != 0 {
            Err(hr)
        } else {
            Ok(v)
        }
    }
}

/// SelectionItemPattern.CurrentIsSelected(6) as a bool.
fn selection_is_selected(pat: &Iface) -> Result<bool, HRESULT> {
    unsafe {
        type Gis = unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT;
        let f: Gis = pat.slot(IDX_SELECTION_IS_SELECTED);
        let mut v: i32 = 0;
        let hr = f(pat.0, &mut v);
        if hr != 0 {
            Err(hr)
        } else {
            Ok(v != 0)
        }
    }
}

/// ExpandCollapse actuation: Expand(3) or Collapse(4). Mirrors
/// `fire_pattern`.
fn expand_fire(pat: &Iface, expand: bool) -> HRESULT {
    unsafe {
        type Fire = unsafe extern "system" fn(*mut c_void) -> HRESULT;
        let f: Fire = pat.slot(if expand { IDX_EXPAND } else { IDX_COLLAPSE });
        f(pat.0)
    }
}

/// CurrentExpandCollapseState(5) as the raw i32. windows 0.61 enum:
/// Collapsed=0, Expanded=1, PartiallyExpanded=2, LeafNode=3.
fn expand_state_raw(pat: &Iface) -> Result<i32, HRESULT> {
    unsafe {
        type Ges = unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT;
        let f: Ges = pat.slot(IDX_CURRENT_EXPANDCOLLAPSE_STATE);
        let mut v: i32 = -1;
        let hr = f(pat.0, &mut v);
        if hr != 0 {
            Err(hr)
        } else {
            Ok(v)
        }
    }
}

/// Pure ScrollPattern direction: amount sign selects a small increment or
/// decrement on the requested axis, NoAmount on the other. Only the sign
/// matters (a scroll step, not a distance); axis must be v|h.
pub fn scroll_pattern_args(axis: &str, amt: i64) -> Result<(i32, i32), String> {
    let step = match amt.cmp(&0) {
        std::cmp::Ordering::Greater => SCROLL_SMALL_INCREMENT,
        std::cmp::Ordering::Less => SCROLL_SMALL_DECREMENT,
        std::cmp::Ordering::Equal => SCROLL_NO_AMOUNT,
    };
    match axis {
        "v" => Ok((SCROLL_NO_AMOUNT, step)),
        "h" => Ok((step, SCROLL_NO_AMOUNT)),
        _ => Err(format!("unknown scroll axis \"{axis}\" (want v|h)")),
    }
}

fn scroll_fire(pat: &Iface, h: i32, v: i32) -> HRESULT {
    unsafe {
        type Fire = unsafe extern "system" fn(*mut c_void, i32, i32) -> HRESULT;
        let f: Fire = pat.slot(IDX_SCROLL_SCROLL);
        f(pat.0, h, v)
    }
}

/// Human name for an ExpandCollapseState value (windows 0.61 numbering).
pub fn expand_state_name(state: i32) -> &'static str {
    match state {
        0 => "Collapsed",
        1 => "Expanded",
        2 => "PartiallyExpanded",
        3 => "LeafNode",
        _ => "Unknown",
    }
}

/// RangeValue.SetValue(f64) at slot 3.
fn range_set(pat: &Iface, value: f64) -> HRESULT {
    unsafe {
        type SetV = unsafe extern "system" fn(*mut c_void, f64) -> HRESULT;
        let f: SetV = pat.slot(IDX_RANGE_SET_VALUE);
        f(pat.0, value)
    }
}

/// RangeValue scalar getter (CurrentValue(4), CurrentMaximum(6),
/// CurrentMinimum(7)) or read-only flag (CurrentIsReadOnly(5)).
fn range_f64(pat: &Iface, index: usize) -> Result<f64, HRESULT> {
    unsafe {
        type G = unsafe extern "system" fn(*mut c_void, *mut f64) -> HRESULT;
        let f: G = pat.slot(index);
        let mut v: f64 = 0.0;
        let hr = f(pat.0, &mut v);
        if hr != 0 {
            Err(hr)
        } else {
            Ok(v)
        }
    }
}

fn range_is_readonly(pat: &Iface) -> Option<bool> {
    unsafe {
        type Gir = unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT;
        let f: Gir = pat.slot(IDX_RANGE_IS_READONLY);
        let mut v: i32 = 0;
        if f(pat.0, &mut v) != 0 {
            None
        } else {
            Some(v != 0)
        }
    }
}

/// Pure RangeValue argument check: numeric, finite, within [min, max].
/// Typed errors name the bound, mirroring the scroll clamp style.
pub fn parse_range_value(text: &str, min: f64, max: f64) -> Result<f64, String> {
    let t = text.trim();
    let v: f64 = t.parse().map_err(|_| {
        format!(
            "range value is not a number (len={}, want {min}..{max}). Nothing was written.",
            t.chars().count()
        )
    })?;
    if !v.is_finite() {
        return Err(format!(
            "range value is not finite (len={}, want {min}..{max}). Nothing was written.",
            t.chars().count()
        ));
    }
    if v < min || v > max {
        return Err(format!(
            "range value out of range {min}..{max} (len={}). Nothing was written.",
            t.chars().count()
        ));
    }
    Ok(v)
}

/// TextPattern.DocumentRange(7): the whole-document text range.
fn text_document_range(pat: &Iface) -> Result<Iface, HRESULT> {
    unsafe {
        type Dr = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
        let f: Dr = pat.slot(IDX_TEXT_DOCUMENT_RANGE);
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = f(pat.0, &mut out);
        adopt_out(out, hr)
    }
}

/// TextRange.GetText(-1): the full range text. The out BSTR is length-
/// prefixed (u32 byte count before the pointer); read the prefix instead
/// of SysStringLen so no extra import is needed. Always SysFreeString'd.
fn text_range_get_text(range: &Iface) -> Result<String, HRESULT> {
    unsafe {
        type Gt = unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> HRESULT;
        let f: Gt = range.slot(IDX_TEXTRANGE_GET_TEXT);
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = f(range.0, -1, &mut out);
        if hr != 0 {
            return Err(hr);
        }
        if out.is_null() {
            return Ok(String::new());
        }
        let nbytes = *(out as *const u32).offset(-1) as usize;
        let units = std::slice::from_raw_parts(out as *const u16, nbytes / 2);
        let s = String::from_utf16_lossy(units);
        SysFreeString(out as *const u16);
        Ok(s)
    }
}

fn control_type_name(ct: i32) -> Option<&'static str> {
    Some(match ct {
        50040 => "AppBarControl",
        50000 => "ButtonControl",
        50001 => "CalendarControl",
        50002 => "CheckBoxControl",
        50003 => "ComboBoxControl",
        50025 => "CustomControl",
        50028 => "DataGridControl",
        50029 => "DataItemControl",
        50030 => "DocumentControl",
        50004 => "EditControl",
        50026 => "GroupControl",
        50034 => "HeaderControl",
        50035 => "HeaderItemControl",
        50005 => "HyperlinkControl",
        50006 => "ImageControl",
        50008 => "ListControl",
        50007 => "ListItemControl",
        50010 => "MenuBarControl",
        50009 => "MenuControl",
        50011 => "MenuItemControl",
        50033 => "PaneControl",
        50012 => "ProgressBarControl",
        50013 => "RadioButtonControl",
        50014 => "ScrollBarControl",
        50039 => "SemanticZoomControl",
        50038 => "SeparatorControl",
        50015 => "SliderControl",
        50016 => "SpinnerControl",
        50031 => "SplitButtonControl",
        50017 => "StatusBarControl",
        50018 => "TabControl",
        50019 => "TabItemControl",
        50036 => "TableControl",
        50020 => "TextControl",
        50027 => "ThumbControl",
        50037 => "TitleBarControl",
        50021 => "ToolBarControl",
        50022 => "ToolTipControl",
        50023 => "TreeControl",
        50024 => "TreeItemControl",
        50032 => "WindowControl",
        _ => return None,
    })
}

/// Raw-view children in walker order (puppet.py `Control.GetChildren`:
/// `GetFirstChildControl` + `GetNextSiblingControl` loop). Any COM failure
/// ends the level, mirroring the walk's `try/except: return`.
fn raw_children(walker: &Iface, el: &Iface) -> Vec<Iface> {
    let mut out = Vec::new();
    let first = match walker_child(walker, IDX_FIRST_CHILD, el) {
        Ok(e) => e,
        Err(_) => return out,
    };
    let mut cur = first;
    for _ in 0..100000 {
        let next = walker_child(walker, IDX_NEXT_SIBLING, &cur);
        out.push(cur);
        match next {
            Ok(nxt) => cur = nxt,
            Err(_) => break,
        }
    }
    out
}

enum Source<'a> {
    Raw {
        walker: &'a Iface,
    },
    Cached {
        walker: &'a Iface,
        request: &'a Iface,
    },
}

fn create_cache_request(auto: &Iface) -> Result<Iface, HRESULT> {
    unsafe {
        type Ccr = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
        let f: Ccr = auto.slot(IDX_CREATE_CACHE_REQUEST);
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = f(auto.0, &mut out);
        adopt_out(out, hr)
    }
}

fn request_call(request: &Iface, index: usize, id: i32) -> Result<(), HRESULT> {
    unsafe {
        type F = unsafe extern "system" fn(*mut c_void, i32) -> HRESULT;
        let f: F = request.slot(index);
        let hr = f(request.0, id);
        if hr == 0 {
            Ok(())
        } else {
            Err(hr)
        }
    }
}

fn build_cache_request(auto: &Iface) -> Result<Iface, HRESULT> {
    let r = create_cache_request(auto)?;
    for id in [
        UIA_BOUNDING_RECTANGLE_PROPERTY_ID,
        UIA_CONTROL_TYPE_PROPERTY_ID,
        UIA_NAME_PROPERTY_ID,
        UIA_IS_ENABLED_PROPERTY_ID,
        UIA_AUTOMATION_ID_PROPERTY_ID,
        UIA_IS_OFFSCREEN_PROPERTY_ID,
    ] {
        request_call(&r, IDX_ADD_PROPERTY, id)?;
    }
    for id in [
        UIA_InvokePatternId,
        UIA_SelectionItemPatternId,
        UIA_TogglePatternId,
        UIA_ValuePatternId,
        UIA_RangeValuePatternId,
        UIA_ScrollPatternId,
        UIA_ExpandCollapsePatternId,
    ] {
        request_call(&r, IDX_ADD_PATTERN, id)?;
    }
    request_call(
        &r,
        IDX_SET_AUTOMATION_ELEMENT_MODE,
        AUTOMATION_ELEMENT_MODE_FULL,
    )?;
    Ok(r)
}

fn cached_tree_walker(auto: &Iface) -> Result<Iface, HRESULT> {
    unsafe {
        type Ctc = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
        let f: Ctc = auto.slot(IDX_CREATE_TRUE_CONDITION);
        let mut cond: *mut c_void = std::ptr::null_mut();
        let hr = f(auto.0, &mut cond);
        let cond = adopt_out(cond, hr)?;
        type Ctw = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT;
        let f: Ctw = auto.slot(IDX_CREATE_TREE_WALKER);
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = f(auto.0, cond.0, &mut out);
        adopt_out(out, hr)
    }
}

fn cached_child(
    walker: &Iface,
    request: &Iface,
    index: usize,
    el: &Iface,
) -> Result<Iface, HRESULT> {
    unsafe {
        type WC = unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *mut *mut c_void,
        ) -> HRESULT;
        let f: WC = walker.slot(index);
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = f(walker.0, el.0, request.0, &mut out);
        adopt_out(out, hr)
    }
}

fn cached_children(walker: &Iface, request: &Iface, el: &Iface) -> Vec<Iface> {
    let mut out = Vec::new();
    let first = match cached_child(walker, request, IDX_FIRST_CHILD_BUILD_CACHE, el) {
        Ok(e) => e,
        Err(_) => return out,
    };
    let mut cur = first;
    for _ in 0..100000 {
        let next = cached_child(walker, request, IDX_NEXT_SIBLING_BUILD_CACHE, &cur);
        out.push(cur);
        match next {
            Ok(nxt) => cur = nxt,
            Err(_) => break,
        }
    }
    out
}

fn children(source: &Source, el: &Iface) -> Vec<Iface> {
    match source {
        Source::Raw { walker } => raw_children(walker, el),
        Source::Cached { walker, request } => cached_children(walker, request, el),
    }
}

fn source_name(source: &Source, el: &Iface) -> String {
    match source {
        Source::Raw { .. } => el_name(el),
        Source::Cached { .. } => el_bstr(el, IDX_CACHED_NAME),
    }
}

fn source_aid(source: &Source, el: &Iface) -> String {
    match source {
        Source::Raw { .. } => el_aid(el),
        Source::Cached { .. } => el_bstr(el, IDX_CACHED_AUTOMATION_ID),
    }
}

fn source_control_type(source: &Source, el: &Iface) -> Option<i32> {
    match source {
        Source::Raw { .. } => el_control_type(el),
        Source::Cached { .. } => el_i32_at(el, IDX_CACHED_CONTROL_TYPE),
    }
}

fn source_rect(source: &Source, el: &Iface) -> Vec<i64> {
    match source {
        Source::Raw { .. } => el_rect(el),
        Source::Cached { .. } => el_rect_at(el, IDX_CACHED_BOUNDING_RECT),
    }
}

fn source_is_offscreen(source: &Source, el: &Iface) -> Option<bool> {
    match source {
        Source::Raw { .. } => el_i32_at(el, IDX_CURRENT_IS_OFFSCREEN).map(|v| v != 0),
        Source::Cached { .. } => el_i32_at(el, IDX_CACHED_IS_OFFSCREEN).map(|v| v != 0),
    }
}

/// Walk offscreen flag: the UIA IsOffscreen property when readable
/// (scrolled-out, virtualized and cloaked controls with a positive rect
/// still report true), else the rect-area fallback.
pub(crate) fn offscreen_flag(prop: Option<bool>, rect: [i64; 4]) -> bool {
    prop.unwrap_or(rect[2] <= 0 || rect[3] <= 0)
}

fn source_invokable(source: &Source, el: &Iface) -> bool {
    match source {
        Source::Raw { .. } => el_invokable(el),
        Source::Cached { .. } => [
            UIA_InvokePatternId,
            UIA_SelectionItemPatternId,
            UIA_TogglePatternId,
        ]
        .iter()
        .any(|id| el_get_pattern_at(el, IDX_GET_CACHED_PATTERN, *id).is_ok()),
    }
}

fn el_get_pattern_at(el: &Iface, index: usize, pattern_id: i32) -> Result<Iface, HRESULT> {
    unsafe {
        type GP = unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> HRESULT;
        let f: GP = el.slot(index);
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = f(el.0, pattern_id, &mut out);
        adopt_out(out, hr)
    }
}

fn el_name(el: &Iface) -> String {
    el_bstr(el, IDX_NAME)
}

fn el_aid(el: &Iface) -> String {
    el_bstr(el, IDX_AUTOMATION_ID)
}

fn el_invokable(el: &Iface) -> bool {
    el_get_pattern(el, UIA_InvokePatternId).is_ok()
        || el_get_pattern(el, UIA_SelectionItemPatternId).is_ok()
        || el_get_pattern(el, UIA_TogglePatternId).is_ok()
}

struct Walk<'a> {
    entries: Vec<Map<String, Value>>,
    pager: Pager,
    depth_capped: bool,
    win: i64,
    source: Source<'a>,
    max_depth: i64,
    /// Raw child nodes actually visited, including ones with no accepted
    /// control. Reported with an empty result so "no controls" carries the
    /// depth and count the walk really tried instead of a bare empty list.
    visited: usize,
}

/// Page policy for the element walk: skip the first `offset` accepted
/// entries, collect at most `cap`, and report whether more accepted entries
/// remain past the returned page (`next_offset`). Pure query policy over an
/// accepted/not-accepted stream ÔÇö no COM, unit-tested without a window.
/// Shared by the UIA walk and the Win32 fallback so pagination means the
/// same on both backends.
pub(crate) struct Pager {
    pub(crate) offset: usize,
    pub(crate) cap: usize,
    pub(crate) seen: usize,
    pub(crate) collected: usize,
    pub(crate) truncated: bool,
    pub(crate) finished: bool,
}

#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub(crate) enum PageAction {
    Skip,
    Collect,
    Stop,
}

impl Pager {
    pub(crate) fn new(offset: usize, cap: usize) -> Self {
        Pager {
            offset,
            cap,
            seen: 0,
            collected: 0,
            truncated: false,
            finished: false,
        }
    }

    /// One accepted/non-accepted visit in walk order. `Collect` means build
    /// and store the entry; `Skip` means keep walking (children still count,
    /// pre-order); `Stop` means more remain ÔÇö unwind everything.
    pub(crate) fn observe(&mut self, accepted: bool) -> PageAction {
        if !accepted || self.finished {
            return PageAction::Skip;
        }
        self.seen += 1;
        if self.seen <= self.offset {
            return PageAction::Skip;
        }
        if self.collected < self.cap {
            self.collected += 1;
            if self.collected >= self.cap {
                self.truncated = true;
            }
            return PageAction::Collect;
        }
        self.truncated = true;
        self.finished = true;
        PageAction::Stop
    }

    /// Offset of the next page when more accepted entries remain past the
    /// returned one, else null. Only `Some` once the walk observed an
    /// accepted entry past the full page.
    pub(crate) fn next_offset(&self) -> Option<usize> {
        if self.finished {
            Some(self.offset + self.collected)
        } else {
            None
        }
    }
}

impl<'a> Walk<'a> {
    fn walk(&mut self, el: &Iface, path: &str, depth: i64) {
        if self.pager.finished {
            return;
        }
        let kids = children(&self.source, el);
        for (i, k) in kids.iter().enumerate() {
            if self.pager.finished {
                return;
            }
            self.visited += 1;
            let p = if path.is_empty() {
                i.to_string()
            } else {
                format!("{path}.{i}")
            };
            let name = source_name(&self.source, k);
            let aid = source_aid(&self.source, k);
            let ct = source_control_type(&self.source, k);
            let ctn = ct.and_then(control_type_name).unwrap_or("");
            let role = if ctn.ends_with("Control") && ctn.len() > "Control".len() {
                ctn[..ctn.len() - "Control".len()].to_string()
            } else if let Some(id) = ct {
                id.to_string()
            } else {
                ctn.to_string()
            };
            let role = if role.is_empty() {
                "Unknown".to_string()
            } else {
                role
            };
            let inv = source_invokable(&self.source, k);
            match self
                .pager
                .observe(!name.is_empty() || !aid.is_empty() || inv)
            {
                PageAction::Skip => {}
                PageAction::Collect => {
                    let rect = source_rect(&self.source, k);
                    let rect4 = [
                        rect.first().copied().unwrap_or(0),
                        rect.get(1).copied().unwrap_or(0),
                        rect.get(2).copied().unwrap_or(0),
                        rect.get(3).copied().unwrap_or(0),
                    ];
                    let offscreen = offscreen_flag(source_is_offscreen(&self.source, k), rect4);
                    let mut e = Map::new();
                    e.insert("win".to_string(), Value::from(self.win));
                    e.insert("role".to_string(), Value::from(role.clone()));
                    e.insert("name".to_string(), Value::from(name.clone()));
                    e.insert("auto_id".to_string(), Value::from(aid.clone()));
                    e.insert(
                        "rect".to_string(),
                        Value::from(rect.iter().map(|v| Value::from(*v)).collect::<Vec<_>>()),
                    );
                    e.insert("invokable".to_string(), Value::from(inv));
                    e.insert("offscreen".to_string(), Value::from(offscreen));
                    e.insert("path".to_string(), Value::from(p.clone()));
                    e.insert(
                        "ref".to_string(),
                        Value::from(format!("{}.{}", self.win, p)),
                    );
                    e.insert(
                        "fp".to_string(),
                        Value::from(crate::shot::element_fp(&role, &name, &aid, inv, rect4)),
                    );
                    self.entries.push(e);
                }
                PageAction::Stop => {
                    return;
                }
            }
            if depth < self.max_depth {
                self.walk(k, &p, depth + 1);
            } else {
                let sub = children(&self.source, k);
                if !sub.is_empty() {
                    self.pager.truncated = true;
                    self.depth_capped = true;
                }
            }
        }
    }
}

/// One page of the UIA walk: entries, legacy truncated flag, depth-capped
/// flag, and the next-page offset (Some only when more accepted entries
/// remain past the returned page).
type UiaPage = (Vec<Map<String, Value>>, bool, bool, Option<usize>);

/// Full walk result including the raw nodes visited (for empty-result proof).
type WalkPage = (Vec<Map<String, Value>>, usize, bool, bool, Option<usize>);

/// Depth-first UIA walk of hwnd's subtree (puppet.py:1097-1201).
/// Returns (entries, truncated, depth_capped, next_offset); raises (Err)
/// when UIA is unusable, with the `UIA ControlFromHandle failed:` prefix.
/// `max_depth` bounds recursion (the applied depth limit, reported back as
/// `depth_limit`); `offset` skips that many accepted entries for paging.
/// `next_offset` is Some(offset + returned) only when more accepted entries
/// remain past the returned 200-entry page.
pub fn uia_element_list(hwnd: HWND, max_depth: i64, offset: usize) -> Result<UiaPage, String> {
    let h = hwnd as i64;
    crate::deadline::bound(
        crate::deadline::Family::Uia,
        "uia_element_list",
        move || {
            let (entries, _, truncated, depth_capped, next_offset) =
                walk_page(h as HWND, max_depth, offset, ELEMENT_CAP)?;
            Ok((entries, truncated, depth_capped, next_offset))
        },
    )?
}

/// One uncapped walk: accepted entries, truncated flag, depth-capped flag.
pub type ElementWalk = (Vec<Map<String, Value>>, bool, bool);

/// Whole tree in one pass, uncapped: accepted entries, truncated and
/// depth-capped flags. Filtered discovery pages this result in memory rather
/// than re-walking the tree for every 200-entry page.
pub fn uia_element_walk_all(hwnd: HWND, max_depth: i64) -> Result<ElementWalk, String> {
    let h = hwnd as i64;
    crate::deadline::bound(
        crate::deadline::Family::Uia,
        "uia_element_walk_all",
        move || {
            let (entries, _, truncated, depth_capped, _) =
                walk_page(h as HWND, max_depth, 0, usize::MAX)?;
            Ok((entries, truncated, depth_capped))
        },
    )?
}

/// Bounded structural probe: the number of raw child nodes actually visited
/// and the depth limit applied, with no accepted-control filter. Used to
/// report depth/count behind an empty UIA result honestly instead of guessing.
/// Same COM, same depth bound and same deadline family as the element walk.
pub fn uia_walk_probe(hwnd: HWND, max_depth: i64) -> Result<(usize, i64), String> {
    let h = hwnd as i64;
    crate::deadline::bound(crate::deadline::Family::Uia, "uia_walk_probe", move || {
        let (_, visited, _, _, _) = walk_page(h as HWND, max_depth, 0, ELEMENT_CAP)?;
        Ok((visited, max_depth))
    })?
}

fn run_walk(
    win: i64,
    root: &Iface,
    source: Source,
    max_depth: i64,
    offset: usize,
    cap: usize,
) -> WalkPage {
    let mut w = Walk {
        entries: Vec::new(),
        pager: Pager::new(offset, cap),
        depth_capped: false,
        win,
        source,
        max_depth,
        visited: 0,
    };
    w.walk(root, "", 0);
    (
        w.entries,
        w.visited,
        w.pager.truncated,
        w.depth_capped,
        w.pager.next_offset(),
    )
}

fn walk_page(hwnd: HWND, max_depth: i64, offset: usize, cap: usize) -> Result<WalkPage, String> {
    WALK_COUNT.fetch_add(1, Ordering::Relaxed);
    let started = Instant::now();
    let auto = automation()?;
    let root = element_from_handle(&auto, hwnd)
        .map_err(|hr| format!("UIA ControlFromHandle failed: {}", crate::hr_text(hr)))?;
    let raw = raw_view_walker(&auto)
        .map_err(|hr| format!("UIA RawViewWalker failed: {}", crate::hr_text(hr)))?;
    let win = hwnd as i64;
    if FORCE_RAW_WALK.load(Ordering::Relaxed) {
        let page = run_walk(
            win,
            &root,
            Source::Raw { walker: &raw },
            max_depth,
            offset,
            cap,
        );
        WALK_NS.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        return Ok(page);
    }
    let cached = match (build_cache_request(&auto), cached_tree_walker(&auto)) {
        (Ok(request), Ok(walker)) => {
            let page = run_walk(
                win,
                &root,
                Source::Cached {
                    walker: &walker,
                    request: &request,
                },
                max_depth,
                offset,
                cap,
            );
            if page.0.is_empty() {
                None
            } else {
                Some(page)
            }
        }
        _ => None,
    };
    let page = cached.unwrap_or_else(|| {
        run_walk(
            win,
            &root,
            Source::Raw { walker: &raw },
            max_depth,
            offset,
            cap,
        )
    });
    WALK_NS.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
    Ok(page)
}

/// UIA CurrentIsEnabled for the control at `path` (slot 28, same vtbl
/// provenance as above). Read-only: never activates or focuses. Err on any
/// COM failure; the caller treats that as transient and keeps polling.
/// Bounded like every other UIA entry point: a provider that never answers
/// its `IsEnabled` read returns the typed `uia_timeout` instead of wedging
/// the worker (the poll loop calls this many times).
pub fn uia_is_enabled(hwnd: HWND, path: &str) -> Result<bool, String> {
    let (h, p) = (hwnd as i64, path.to_string());
    crate::deadline::bound(crate::deadline::Family::Uia, "uia_is_enabled", move || {
        uia_is_enabled_inner(h as HWND, &p)
    })?
}

fn uia_is_enabled_inner(hwnd: HWND, path: &str) -> Result<bool, String> {
    let auto = automation().map_err(|e| format!("UIA resolve failed: {e}"))?;
    let el = element_from_handle(&auto, hwnd)
        .map_err(|hr| format!("UIA resolve failed: {}", crate::hr_text(hr)))?;
    let walker = raw_view_walker(&auto)
        .map_err(|hr| format!("UIA resolve failed: {}", crate::hr_text(hr)))?;
    let el = resolve_path_el(&walker, el, path)?;
    unsafe {
        type GetEnabled = unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT;
        let f: GetEnabled = el.slot(IDX_CURRENT_IS_ENABLED);
        let mut v: i32 = 0;
        let hr = f(el.0, &mut v);
        if hr != 0 {
            return Err(format!("UIA IsEnabled read failed: {}", crate::hr_text(hr)));
        }
        Ok(v != 0)
    }
}

/// Parsed checks for assert_layout (the desktop mirror of the browser
/// geometry vocabulary). `exists` defaults to true and is always emitted;
/// every other check is emitted only when the caller names it. Pure input
/// policy over JSON: no COM, unit-tested without a window.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutBox {
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub w: Option<f64>,
    pub h: Option<f64>,
    pub tolerance: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayoutChecks {
    pub expect_exists: bool,
    pub enabled: Option<bool>,
    pub in_window: Option<bool>,
    pub offscreen: Option<bool>,
    pub overlaps: Option<bool>,
    pub expected_box: Option<LayoutBox>,
}

impl Default for LayoutChecks {
    fn default() -> Self {
        LayoutChecks {
            expect_exists: true,
            enabled: None,
            in_window: None,
            offscreen: None,
            overlaps: None,
            expected_box: None,
        }
    }
}

/// One assert_layout target: an element selector in the desktop_do
/// grammar (name:/auto_id:/path:/ref:/key:, bare = name:), an optional
/// index for an ambiguous selector, and an optional expect_fp
/// fingerprint from a prior elements snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutTarget {
    pub selector: String,
    pub expect_fp: Option<String>,
    pub index: Option<i64>,
}

fn layout_bad(arg: &str, msg: String) -> (String, String) {
    (arg.to_string(), msg)
}

/// Parse the checks object. Err is (arg, message) for the typed
/// invalid_args reply; unknown keys refuse by name.
pub fn parse_layout_checks(v: Option<&Value>) -> Result<LayoutChecks, (String, String)> {
    let mut c = LayoutChecks::default();
    let Some(v) = v.filter(|v| !v.is_null()) else {
        return Ok(c);
    };
    let Some(obj) = v.as_object() else {
        return Err(layout_bad(
            "checks",
            "assert_layout: 'checks' must be an object".to_string(),
        ));
    };
    for (k, val) in obj {
        match k.as_str() {
            "exists" | "enabled" | "inWindow" | "offscreen" | "overlaps" => {
                let Some(b) = val.as_bool() else {
                    return Err(layout_bad(
                        k,
                        format!("assert_layout: check '{k}' must be boolean"),
                    ));
                };
                match k.as_str() {
                    "exists" => c.expect_exists = b,
                    "enabled" => c.enabled = Some(b),
                    "inWindow" => c.in_window = Some(b),
                    "offscreen" => c.offscreen = Some(b),
                    _ => c.overlaps = Some(b),
                }
            }
            "box" => {
                let Some(b) = val.as_object() else {
                    return Err(layout_bad(
                        "box",
                        "assert_layout: check 'box' must be object {x,y,w,h,tolerance}".to_string(),
                    ));
                };
                let mut bx = LayoutBox {
                    x: None,
                    y: None,
                    w: None,
                    h: None,
                    tolerance: 0.5,
                };
                for (bk, bv) in b {
                    let slot = match bk.as_str() {
                        "x" => &mut bx.x,
                        "y" => &mut bx.y,
                        "w" => &mut bx.w,
                        "h" => &mut bx.h,
                        "tolerance" => {
                            let Some(n) = bv.as_f64().filter(|n| n.is_finite()) else {
                                return Err(layout_bad(
                                    "box",
                                    format!("assert_layout: box field '{bk}' must be a finite number"),
                                ));
                            };
                            if n < 0.0 {
                                return Err(layout_bad(
                                    "box",
                                    "assert_layout: box tolerance must be >= 0".to_string(),
                                ));
                            }
                            bx.tolerance = n;
                            continue;
                        }
                        other => {
                            return Err(layout_bad(
                                "box",
                                format!(
                                    "assert_layout: unknown box field '{other}' (want x|y|w|h|tolerance)"
                                ),
                            ))
                        }
                    };
                    let Some(n) = bv.as_f64().filter(|n| n.is_finite()) else {
                        return Err(layout_bad(
                            "box",
                            format!("assert_layout: box field '{bk}' must be a finite number"),
                        ));
                    };
                    *slot = Some(n);
                }
                c.expected_box = Some(bx);
            }
            other => {
                return Err(layout_bad(
                    other,
                    format!("assert_layout: unknown check '{other}'"),
                ))
            }
        }
    }
    Ok(c)
}

/// Parse the targets array: strings, or objects
/// {selector|element, expect_fp?, index?}. Err is (arg, message).
pub fn parse_layout_targets(v: &Value) -> Result<Vec<LayoutTarget>, (String, String)> {
    let Some(arr) = v.as_array() else {
        return Err(layout_bad(
            "targets",
            "assert_layout: 'targets' must be an array".to_string(),
        ));
    };
    if arr.is_empty() {
        return Err(layout_bad(
            "targets",
            "assert_layout: 'targets' must name at least one element".to_string(),
        ));
    }
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        match item {
            Value::String(s) if !s.trim().is_empty() => out.push(LayoutTarget {
                selector: s.clone(),
                expect_fp: None,
                index: None,
            }),
            Value::Object(o) => {
                for k in o.keys() {
                    if !["selector", "element", "expect_fp", "index"].contains(&k.as_str()) {
                        return Err(layout_bad(
                            "targets",
                            format!(
                                "assert_layout: targets[{i}] has unknown field '{k}' (want selector|expect_fp|index)"
                            ),
                        ));
                    }
                }
                let sel = o
                    .get("selector")
                    .or_else(|| o.get("element"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        layout_bad(
                            "targets",
                            format!(
                                "assert_layout: targets[{i}] needs a non-empty 'selector' string"
                            ),
                        )
                    })?;
                let expect_fp = match o.get("expect_fp") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(_) => {
                        return Err(layout_bad(
                            "targets",
                            format!("assert_layout: targets[{i}] 'expect_fp' must be a string"),
                        ))
                    }
                };
                let index = match o.get("index") {
                    None | Some(Value::Null) => None,
                    Some(n) => match n.as_i64() {
                        Some(v) if v >= 0 => Some(v),
                        _ => {
                            return Err(layout_bad(
                                "targets",
                                format!(
                                    "assert_layout: targets[{i}] 'index' must be an integer >= 0"
                                ),
                            ))
                        }
                    },
                };
                out.push(LayoutTarget {
                    selector: sel.to_string(),
                    expect_fp,
                    index,
                });
            }
            _ => {
                return Err(layout_bad(
                    "targets",
                    format!("assert_layout: targets[{i}] must be a selector string or an object"),
                ))
            }
        }
    }
    Ok(out)
}

fn layout_entry_str(e: &Map<String, Value>, key: &str) -> String {
    e.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn layout_entry_rect(e: &Map<String, Value>) -> [i64; 4] {
    let r: Vec<i64> = match e.get("rect") {
        Some(Value::Array(a)) => a.iter().map(|v| v.as_i64().unwrap_or(0)).collect(),
        _ => Vec::new(),
    };
    [
        r.first().copied().unwrap_or(0),
        r.get(1).copied().unwrap_or(0),
        r.get(2).copied().unwrap_or(0),
        r.get(3).copied().unwrap_or(0),
    ]
}

fn layout_candidate(e: &Map<String, Value>) -> Map<String, Value> {
    let mut m = Map::new();
    for k in ["name", "role", "auto_id", "ref", "fp"] {
        m.insert(k.to_string(), Value::from(layout_entry_str(e, k)));
    }
    m.insert(
        "rect".to_string(),
        e.get("rect")
            .cloned()
            .unwrap_or(Value::from(vec![0, 0, 0, 0])),
    );
    m
}

/// The snapshot-local collision rule from desktop_do, as refusal text:
/// when the chosen entry's fingerprint repeats in this walk, a positional
/// selector cannot name one control.
fn layout_collision(
    entries: &[Map<String, Value>],
    selector: &str,
    kind: &str,
    fp: &str,
) -> Option<String> {
    if fp.is_empty() {
        return None;
    }
    let same = entries
        .iter()
        .filter(|e| layout_entry_str(e, "fp") == fp)
        .count();
    if same < 2 {
        return None;
    }
    Some(format!(
        "ambiguous {kind} \"{selector}\": fingerprint {fp} occurs {same} times in this fresh walk. {kind}: is snapshot-local and cannot name one control; fp is identity, not position, so expect_fp cannot disambiguate identical controls. Use name: with an explicit index, or a selector that matches one control."
    ))
}

/// Outcome of resolving one selector against one walk.
#[derive(Clone, Debug)]
pub enum LayoutResolve {
    Found(usize),
    Missing,
    Ambiguous(Vec<Map<String, Value>>),
    Refused(String),
}

/// Resolve one selector over entries with the desktop_do grammar and
/// precedence. Pure: the same walk the verdict reads.
pub fn resolve_layout_entry(
    entries: &[Map<String, Value>],
    selector: &str,
    index: Option<i64>,
) -> LayoutResolve {
    let s = selector.trim();
    let (role_prefix, body) = crate::shot::split_role_prefix(s);
    let (kind, val) = if role_prefix.is_some() && body.trim().is_empty() {
        ("role".to_string(), String::new())
    } else {
        match body.find(':') {
            Some(p) => (
                body[..p].trim().to_lowercase(),
                body[p + 1..].trim().to_string(),
            ),
            None => ("name".to_string(), body.to_string()),
        }
    };
    if ![
        "name",
        "auto_id",
        "autoid",
        "automationid",
        "id",
        "path",
        "ref",
        "key",
        "role",
    ]
    .contains(&kind.as_str())
    {
        return LayoutResolve::Refused(format!(
            "unknown element selector kind \"{kind}\" (want name:|auto_id:|path:|ref:|key:) or role:<Role>[;<body>]{}",
            match role_prefix {
                Some(r) if !r.is_empty() => format!(" (role \"{r}\")"),
                _ => String::new(),
            }
        ));
    }
    let mut hits: Vec<usize> = if kind == "role" {
        (0..entries.len()).collect()
    } else if kind == "path" {
        entries
            .iter()
            .enumerate()
            .filter(|(_, e)| layout_entry_str(e, "path") == val)
            .map(|(i, _)| i)
            .collect()
    } else if ["auto_id", "autoid", "automationid", "id"].contains(&kind.as_str()) {
        entries
            .iter()
            .enumerate()
            .filter(|(_, e)| layout_entry_str(e, "auto_id") == val)
            .map(|(i, _)| i)
            .collect()
    } else if kind == "name" {
        let exact: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| layout_entry_str(e, "name") == val)
            .map(|(i, _)| i)
            .collect();
        if exact.is_empty() {
            let low = val.to_lowercase();
            entries
                .iter()
                .enumerate()
                .filter(|(_, e)| layout_entry_str(e, "name").to_lowercase().contains(&low))
                .map(|(i, _)| i)
                .collect()
        } else {
            exact
        }
    } else {
        let keys = crate::shot::element_keys(entries);
        let fp = if kind == "key" {
            val.split('#').next().unwrap_or("").to_string()
        } else {
            entries
                .iter()
                .find(|e| layout_entry_str(e, "ref") == val)
                .map(|e| layout_entry_str(e, "fp"))
                .unwrap_or_default()
        };
        if let Some(msg) = layout_collision(entries, s, &kind, &fp) {
            return LayoutResolve::Refused(msg);
        }
        entries
            .iter()
            .enumerate()
            .filter(|(i, e)| {
                if kind == "ref" {
                    layout_entry_str(e, "ref") == val
                } else {
                    keys.get(*i).is_some_and(|k| k == &val)
                }
            })
            .map(|(i, _)| i)
            .collect()
    };
    if let Some(role) = role_prefix {
        if !role.is_empty() {
            hits.retain(|&i| crate::shot::entry_matches(&entries[i], None, Some(role)));
        }
    }
    if hits.is_empty() {
        return LayoutResolve::Missing;
    }
    let chosen = match index {
        None => {
            if hits.len() > 1 {
                return LayoutResolve::Ambiguous(
                    hits.iter()
                        .map(|&i| layout_candidate(&entries[i]))
                        .collect(),
                );
            }
            hits[0]
        }
        Some(n) => {
            if n < 0 || n as usize >= hits.len() {
                return LayoutResolve::Refused(format!(
                    "element index {n} out of range: {} element(s) match \"{s}\"",
                    hits.len()
                ));
            }
            hits[n as usize]
        }
    };
    if kind == "path" || ["auto_id", "autoid", "automationid", "id"].contains(&kind.as_str()) {
        let fp = layout_entry_str(&entries[chosen], "fp");
        if let Some(msg) = layout_collision(entries, s, &kind, &fp) {
            return LayoutResolve::Refused(msg);
        }
    }
    LayoutResolve::Found(chosen)
}

/// Verdict outcome: either the boolean verdict with per-check detail, or the
/// first typed refusal (stale_ref / ambiguous / refused selector), which
/// the caller returns as a tool error instead of a verdict.
#[derive(Clone, Debug)]
pub enum LayoutOutcome {
    Verdict {
        pass: bool,
        checks: Vec<Value>,
        targets: Vec<Value>,
    },
    StaleRef {
        selector: String,
        expected: String,
        actual: String,
    },
    Ambiguous {
        selector: String,
        candidates: Vec<Map<String, Value>>,
    },
    Refused {
        selector: String,
        error: String,
    },
}

fn layout_push(
    out: &mut Vec<Value>,
    target: &str,
    check: &str,
    pass: bool,
    expected: Value,
    actual: Value,
    delta: Option<f64>,
) {
    out.push(serde_json::json!({
        "target": target, "check": check, "pass": pass,
        "expected": expected, "actual": actual, "delta": delta,
    }));
}

fn rects_overlap(a: [i64; 4], b: [i64; 4]) -> bool {
    a[2] > 0
        && a[3] > 0
        && b[2] > 0
        && b[3] > 0
        && a[0] < b[0].saturating_add(b[2])
        && b[0] < a[0].saturating_add(a[2])
        && a[1] < b[1].saturating_add(b[3])
        && b[1] < a[1].saturating_add(a[3])
}

/// Evaluate every check over one fresh walk. window_rect is the locked
/// window as [x,y,w,h] screen pixels; an entry's enabled field (bool or
/// null, absent = unreadable) is read as-is, never guessed. Pure geometry:
/// no COM beyond the caller's walk.
pub fn evaluate_layout(
    entries: &[Map<String, Value>],
    targets: &[LayoutTarget],
    checks: &LayoutChecks,
    window_rect: [i64; 4],
) -> LayoutOutcome {
    let mut results: Vec<Value> = Vec::new();
    let mut views: Vec<Value> = Vec::new();
    let mut found_rects: Vec<(String, usize, [i64; 4])> = Vec::new();
    for t in targets {
        let label = t.selector.clone();
        let idx = match resolve_layout_entry(entries, &label, t.index) {
            LayoutResolve::Found(i) => i,
            LayoutResolve::Missing => {
                layout_push(
                    &mut results,
                    &label,
                    "exists",
                    !checks.expect_exists,
                    Value::from(checks.expect_exists),
                    Value::from(false),
                    None,
                );
                views.push(serde_json::json!({
                    "target": label, "found": false, "ref": Value::Null,
                    "path": Value::Null, "fp": Value::Null, "key": Value::Null,
                    "role": Value::Null, "name": Value::Null, "auto_id": Value::Null,
                    "rect": Value::Null, "enabled": Value::Null,
                    "offscreen": Value::Null, "inWindow": Value::Null,
                }));
                continue;
            }
            LayoutResolve::Ambiguous(cands) => {
                return LayoutOutcome::Ambiguous {
                    selector: label,
                    candidates: cands,
                }
            }
            LayoutResolve::Refused(msg) => {
                return LayoutOutcome::Refused {
                    selector: label,
                    error: msg,
                }
            }
        };
        let e = &entries[idx];
        let fp = layout_entry_str(e, "fp");
        if let Some(want) = &t.expect_fp {
            if want.trim().is_empty() || *want != fp {
                return LayoutOutcome::StaleRef {
                    selector: label,
                    expected: want.clone(),
                    actual: fp,
                };
            }
        }
        let rect = layout_entry_rect(e);
        let has_area = rect[2] > 0 && rect[3] > 0;
        let offscreen = e
            .get("offscreen")
            .and_then(Value::as_bool)
            .unwrap_or(!has_area);
        let overshoot = [
            window_rect[0] - rect[0],
            window_rect[1] - rect[1],
            rect[0].saturating_add(rect[2]) - window_rect[0].saturating_add(window_rect[2]),
            rect[1].saturating_add(rect[3]) - window_rect[1].saturating_add(window_rect[3]),
        ]
        .into_iter()
        .max()
        .unwrap_or(0);
        let in_window = has_area && overshoot <= 0;
        let enabled = e.get("enabled").and_then(Value::as_bool);
        if !found_rects.iter().any(|(_, i, _)| *i == idx) {
            found_rects.push((label.clone(), idx, rect));
        }
        views.push(serde_json::json!({
            "target": label, "found": true,
            "ref": e.get("ref").cloned().unwrap_or(Value::Null),
            "path": e.get("path").cloned().unwrap_or(Value::Null),
            "fp": e.get("fp").cloned().unwrap_or(Value::Null),
            "key": e.get("key").cloned().unwrap_or(Value::Null),
            "role": e.get("role").cloned().unwrap_or(Value::Null),
            "name": e.get("name").cloned().unwrap_or(Value::Null),
            "auto_id": e.get("auto_id").cloned().unwrap_or(Value::Null),
            "rect": e.get("rect").cloned().unwrap_or(Value::Null),
            "enabled": enabled.map(Value::from).unwrap_or(Value::Null),
            "offscreen": Value::from(offscreen),
            "inWindow": Value::from(in_window),
        }));
        layout_push(
            &mut results,
            &label,
            "exists",
            checks.expect_exists,
            Value::from(checks.expect_exists),
            Value::from(true),
            None,
        );
        if let Some(want) = checks.enabled {
            layout_push(
                &mut results,
                &label,
                "enabled",
                enabled == Some(want),
                Value::from(want),
                enabled.map(Value::from).unwrap_or(Value::Null),
                None,
            );
        }
        if let Some(want) = checks.in_window {
            layout_push(
                &mut results,
                &label,
                "inWindow",
                in_window == want,
                serde_json::json!(want),
                serde_json::json!({
                    "inWindow": in_window, "hasArea": has_area,
                    "rect": rect, "window": window_rect,
                    "overshoot": overshoot.max(0),
                }),
                Some(overshoot.max(0) as f64),
            );
        }
        if let Some(want) = checks.offscreen {
            layout_push(
                &mut results,
                &label,
                "offscreen",
                offscreen == want,
                Value::from(want),
                Value::from(offscreen),
                None,
            );
        }
        if let Some(spec) = &checks.expected_box {
            let measured = [
                rect[0] as f64,
                rect[1] as f64,
                rect[2] as f64,
                rect[3] as f64,
            ];
            let wants = [spec.x, spec.y, spec.w, spec.h];
            let mut pass = has_area;
            let mut delta = 0.0f64;
            for (got, want) in measured.iter().zip(wants.iter()) {
                if let Some(w) = want {
                    let d = got - w;
                    pass &= d.abs() <= spec.tolerance;
                    if d.abs() > delta.abs() {
                        delta = d;
                    }
                }
            }
            let mut expected = Map::new();
            for (k, want) in [("x", spec.x), ("y", spec.y), ("w", spec.w), ("h", spec.h)] {
                if let Some(w) = want {
                    expected.insert(k.to_string(), serde_json::json!(w));
                }
            }
            expected.insert("tolerance".to_string(), serde_json::json!(spec.tolerance));
            layout_push(
                &mut results,
                &label,
                "box",
                pass,
                Value::Object(expected),
                serde_json::json!({
                    "x": measured[0], "y": measured[1],
                    "w": measured[2], "h": measured[3],
                }),
                Some(delta),
            );
        }
    }
    if let Some(want) = checks.overlaps {
        let mut pairs: Vec<Value> = Vec::new();
        for i in 0..found_rects.len() {
            for j in (i + 1)..found_rects.len() {
                if rects_overlap(found_rects[i].2, found_rects[j].2) {
                    pairs.push(serde_json::json!([found_rects[i].0, found_rects[j].0]));
                }
            }
        }
        let any = !pairs.is_empty();
        layout_push(
            &mut results,
            "*",
            "overlaps",
            any == want,
            Value::from(want),
            serde_json::json!({"overlapping": any, "pairs": pairs}),
            None,
        );
    }
    let pass = !results.is_empty()
        && results
            .iter()
            .all(|c| c.get("pass").and_then(Value::as_bool).unwrap_or(false));
    LayoutOutcome::Verdict {
        pass,
        checks: results,
        targets: views,
    }
}

/// The fresh whole-tree walk assert_layout reads: the uncapped UIA walk,
/// or the Win32 fallback element_model serves when UIA yields nothing.
/// Returns entries, backend, truncated and depth-capped as reported.
pub fn layout_walk(hwnd: HWND, max_depth: i64) -> (Vec<Map<String, Value>>, String, bool, bool) {
    let m = crate::shot::cached_model(hwnd, max_depth);
    let dcapped = m
        .detail
        .get("depth_capped")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    (m.entries.clone(), m.backend.clone(), m.truncated, dcapped)
}

/// Shared path-walk resolver: follow `path` (`"0.1.2"`) from `el` through
/// the raw-view walker, transferring the chosen child's ref at each level.
/// Err carries the already-formatted resolve message (`UIA resolve failed:`
/// or the `went stale` form) so both activation and set_value stay closed.
fn resolve_path_el(walker: &Iface, mut el: Iface, path: &str) -> Result<Iface, String> {
    if !path.is_empty() {
        for seg in path.split('.') {
            PATH_WALK_COUNT.fetch_add(1, Ordering::Relaxed);
            let kids = raw_children(walker, &el);
            let idx: i64 = match seg.trim().parse() {
                Ok(n) => n,
                Err(e) => return Err(format!("UIA resolve failed: {e}")),
            };
            if idx < 0 || idx >= kids.len() as i64 {
                return Err(format!(
                    "UIA path {} went stale (child {seg} missing)",
                    crate::py_repr_str(path)
                ));
            }
            let next = kids[idx as usize].clone();
            drop(el);
            el = next;
        }
    }
    Ok(el)
}

/// Fire Invoke/SelectionItem/Toggle on the UIA element at path
/// (puppet.py:1391-1439). No mouse, no focus change.
/// `unconfirmed: activation needs owner permission` - implemented but never
/// exercised by the headless parity harness.
pub fn uia_activate(hwnd: i64, path: &str) -> (bool, String, Option<String>) {
    let p = path.to_string();
    match crate::deadline::bound(crate::deadline::Family::Uia, "uia_activate", move || {
        uia_activate_inner(hwnd, &p)
    }) {
        Ok(r) => r,
        Err(e) => (false, String::new(), Some(e)),
    }
}

fn uia_activate_inner(hwnd: i64, path: &str) -> (bool, String, Option<String>) {
    let auto = match automation() {
        Ok(a) => a,
        Err(e) => {
            return (
                false,
                String::new(),
                Some(format!("UIA resolve failed: {e}")),
            )
        }
    };
    let el = match element_from_handle(&auto, hwnd as HWND) {
        Ok(e) => e,
        Err(hr) => {
            return (
                false,
                String::new(),
                Some(format!("UIA resolve failed: {}", crate::hr_text(hr))),
            )
        }
    };
    let walker = match raw_view_walker(&auto) {
        Ok(w) => w,
        Err(hr) => {
            return (
                false,
                String::new(),
                Some(format!("UIA resolve failed: {}", crate::hr_text(hr))),
            )
        }
    };
    let el = match resolve_path_el(&walker, el, path) {
        Ok(e) => e,
        Err(msg) => return (false, String::new(), Some(msg)),
    };
    if let Ok(unk) = el_get_pattern(&el, UIA_InvokePatternId) {
        match unsafe { unk.query(&IID_INVOKE_PATTERN) } {
            Ok(pat) => {
                let hr = fire_pattern(&pat);
                if hr == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    return (true, "uia-invoke".to_string(), None);
                }
                return (
                    false,
                    "uia-invoke".to_string(),
                    Some(format!(
                        "uia-invoke pattern call failed: {}",
                        crate::hr_text(hr)
                    )),
                );
            }
            Err(hr) => {
                return (
                    false,
                    "uia-invoke".to_string(),
                    Some(format!(
                        "uia-invoke pattern call failed: {}",
                        crate::hr_text(hr)
                    )),
                )
            }
        }
    }
    if let Ok(unk) = el_get_pattern(&el, UIA_SelectionItemPatternId) {
        match unsafe { unk.query(&IID_SELECTIONITEM_PATTERN) } {
            Ok(pat) => {
                let hr = fire_pattern(&pat);
                if hr == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    return (true, "uia-select".to_string(), None);
                }
                return (
                    false,
                    "uia-select".to_string(),
                    Some(format!(
                        "uia-select pattern call failed: {}",
                        crate::hr_text(hr)
                    )),
                );
            }
            Err(hr) => {
                return (
                    false,
                    "uia-select".to_string(),
                    Some(format!(
                        "uia-select pattern call failed: {}",
                        crate::hr_text(hr)
                    )),
                )
            }
        }
    }
    if let Ok(unk) = el_get_pattern(&el, UIA_TogglePatternId) {
        match unsafe { unk.query(&IID_TOGGLE_PATTERN) } {
            Ok(pat) => {
                let hr = fire_pattern(&pat);
                if hr == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    return (true, "uia-toggle".to_string(), None);
                }
                return (
                    false,
                    "uia-toggle".to_string(),
                    Some(format!(
                        "uia-toggle pattern call failed: {}",
                        crate::hr_text(hr)
                    )),
                );
            }
            Err(hr) => {
                return (
                    false,
                    "uia-toggle".to_string(),
                    Some(format!(
                        "uia-toggle pattern call failed: {}",
                        crate::hr_text(hr)
                    )),
                )
            }
        }
    }
    (
        false,
        String::new(),
        Some(
            "element supports neither Invoke, SelectionItem nor Toggle: there is no pixel \
             fallback, because fallback:\"click\" is refused with no_cursor_policy and the \
             pointer is never moved"
                .to_string(),
        ),
    )
}

/// Expand or collapse the UIA element at `path` via ExpandCollapse.
/// Only that pattern is tried: a SplitButton supports both Invoke and
/// ExpandCollapse, and a state request must never blindly fire Invoke
/// (which could open a menu instead of collapsing it). `unconfirmed:
/// activation needs owner permission` ÔÇö implemented but never exercised
/// by the headless parity harness.
pub fn uia_expand_collapse(hwnd: i64, path: &str, expand: bool) -> (bool, String, Option<String>) {
    let p = path.to_string();
    match crate::deadline::bound(
        crate::deadline::Family::Uia,
        "uia_expand_collapse",
        move || uia_expand_collapse_inner(hwnd, &p, expand),
    ) {
        Ok(r) => r,
        Err(e) => (false, String::new(), Some(e)),
    }
}

fn uia_expand_collapse_inner(
    hwnd: i64,
    path: &str,
    expand: bool,
) -> (bool, String, Option<String>) {
    let via = if expand { "uia-expand" } else { "uia-collapse" };
    let auto = match automation() {
        Ok(a) => a,
        Err(e) => {
            return (
                false,
                String::new(),
                Some(format!("UIA resolve failed: {e}")),
            )
        }
    };
    let el = match element_from_handle(&auto, hwnd as HWND) {
        Ok(e) => e,
        Err(hr) => {
            return (
                false,
                String::new(),
                Some(format!("UIA resolve failed: {}", crate::hr_text(hr))),
            )
        }
    };
    let walker = match raw_view_walker(&auto) {
        Ok(w) => w,
        Err(hr) => {
            return (
                false,
                String::new(),
                Some(format!("UIA resolve failed: {}", crate::hr_text(hr))),
            )
        }
    };
    let el = match resolve_path_el(&walker, el, path) {
        Ok(e) => e,
        Err(msg) => return (false, String::new(), Some(msg)),
    };
    let unk = match el_get_pattern(&el, UIA_ExpandCollapsePatternId) {
        Ok(u) => u,
        Err(_) => {
            return (
                false,
                via.to_string(),
                Some(
                    "element has no ExpandCollapsePattern (control cannot expand/collapse)"
                        .to_string(),
                ),
            )
        }
    };
    let pat = match unsafe { unk.query(&IID_EXPANDCOLLAPSE_PATTERN) } {
        Ok(p) => p,
        Err(hr) => {
            return (
                false,
                via.to_string(),
                Some(format!(
                    "uia-expand pattern call failed: {}",
                    crate::hr_text(hr)
                )),
            )
        }
    };
    let hr = expand_fire(&pat, expand);
    if hr == 0 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        (true, via.to_string(), None)
    } else {
        (
            false,
            via.to_string(),
            Some(format!("{via} pattern call failed: {}", crate::hr_text(hr))),
        )
    }
}

/// Read CurrentExpandCollapseState for the UIA element at `path`.
/// Read-only (no focus/input); Err on any COM failure.
pub fn uia_expand_state(hwnd: i64, path: &str) -> Result<i32, String> {
    let p = path.to_string();
    crate::deadline::bound(
        crate::deadline::Family::Uia,
        "uia_expand_state",
        move || uia_expand_state_inner(hwnd, &p),
    )?
}

fn uia_expand_state_inner(hwnd: i64, path: &str) -> Result<i32, String> {
    let auto = automation().map_err(|e| format!("UIA resolve failed: {e}"))?;
    let el = element_from_handle(&auto, hwnd as HWND)
        .map_err(|hr| format!("UIA resolve failed: {}", crate::hr_text(hr)))?;
    let walker = raw_view_walker(&auto)
        .map_err(|hr| format!("UIA resolve failed: {}", crate::hr_text(hr)))?;
    let el = resolve_path_el(&walker, el, path)?;
    let unk = el_get_pattern(&el, UIA_ExpandCollapsePatternId)
        .map_err(|_| "element has no ExpandCollapsePattern".to_string())?;
    let pat = unsafe { unk.query(&IID_EXPANDCOLLAPSE_PATTERN) }
        .map_err(|hr| format!("uia-expand pattern call failed: {}", crate::hr_text(hr)))?;
    expand_state_raw(&pat)
        .map_err(|hr| format!("uia-expand state read failed: {}", crate::hr_text(hr)))
}

/// Read ValuePattern.CurrentValue for the UIA element at `path`.
/// Read-only (no focus/input); Err on any COM failure or missing pattern.
/// D3: this is the honest readback after a set_value/type act.
pub fn uia_value(hwnd: i64, path: &str) -> Result<String, String> {
    let p = path.to_string();
    crate::deadline::bound(crate::deadline::Family::Uia, "uia_value", move || {
        uia_value_inner(hwnd, &p)
    })?
}

fn uia_value_inner(hwnd: i64, path: &str) -> Result<String, String> {
    let auto = automation().map_err(|e| format!("UIA resolve failed: {e}"))?;
    let el = element_from_handle(&auto, hwnd as HWND)
        .map_err(|hr| format!("UIA resolve failed: {}", crate::hr_text(hr)))?;
    let walker = raw_view_walker(&auto)
        .map_err(|hr| format!("UIA resolve failed: {}", crate::hr_text(hr)))?;
    let el = resolve_path_el(&walker, el, path)?;
    let unk = el_get_pattern(&el, UIA_ValuePatternId)
        .map_err(|_| "element has no ValuePattern".to_string())?;
    let pat = unsafe { unk.query(&IID_VALUE_PATTERN) }
        .map_err(|hr| format!("uia-value pattern call failed: {}", crate::hr_text(hr)))?;
    value_current(&pat).map_err(|hr| format!("uia-value read failed: {}", crate::hr_text(hr)))
}

/// Read TogglePattern.CurrentToggleState for the UIA element at `path`.
/// Read-only; Err when the control exposes no TogglePattern.
pub fn uia_toggle_state(hwnd: i64, path: &str) -> Result<i32, String> {
    let p = path.to_string();
    crate::deadline::bound(
        crate::deadline::Family::Uia,
        "uia_toggle_state",
        move || uia_toggle_state_inner(hwnd, &p),
    )?
}

fn uia_toggle_state_inner(hwnd: i64, path: &str) -> Result<i32, String> {
    let auto = automation().map_err(|e| format!("UIA resolve failed: {e}"))?;
    let el = element_from_handle(&auto, hwnd as HWND)
        .map_err(|hr| format!("UIA resolve failed: {}", crate::hr_text(hr)))?;
    let walker = raw_view_walker(&auto)
        .map_err(|hr| format!("UIA resolve failed: {}", crate::hr_text(hr)))?;
    let el = resolve_path_el(&walker, el, path)?;
    let unk = el_get_pattern(&el, UIA_TogglePatternId)
        .map_err(|_| "element has no TogglePattern".to_string())?;
    let pat = unsafe { unk.query(&IID_TOGGLE_PATTERN) }
        .map_err(|hr| format!("uia-toggle pattern call failed: {}", crate::hr_text(hr)))?;
    toggle_state_raw(&pat)
        .map_err(|hr| format!("uia-toggle state read failed: {}", crate::hr_text(hr)))
}

/// Read SelectionItemPattern.CurrentIsSelected for the UIA element at `path`.
/// Read-only; Err when the control exposes no SelectionItemPattern.
pub fn uia_is_selected(hwnd: i64, path: &str) -> Result<bool, String> {
    let p = path.to_string();
    crate::deadline::bound(crate::deadline::Family::Uia, "uia_is_selected", move || {
        uia_is_selected_inner(hwnd, &p)
    })?
}

fn uia_is_selected_inner(hwnd: i64, path: &str) -> Result<bool, String> {
    let auto = automation().map_err(|e| format!("UIA resolve failed: {e}"))?;
    let el = element_from_handle(&auto, hwnd as HWND)
        .map_err(|hr| format!("UIA resolve failed: {}", crate::hr_text(hr)))?;
    let walker = raw_view_walker(&auto)
        .map_err(|hr| format!("UIA resolve failed: {}", crate::hr_text(hr)))?;
    let el = resolve_path_el(&walker, el, path)?;
    let unk = el_get_pattern(&el, UIA_SelectionItemPatternId)
        .map_err(|_| "element has no SelectionItemPattern".to_string())?;
    let pat = unsafe { unk.query(&IID_SELECTIONITEM_PATTERN) }
        .map_err(|hr| format!("uia-select pattern call failed: {}", crate::hr_text(hr)))?;
    selection_is_selected(&pat)
        .map_err(|hr| format!("uia-select state read failed: {}", crate::hr_text(hr)))
}

/// Read RangeValue.CurrentValue for the UIA element at `path`.
/// Read-only (no focus/input); Err on any COM failure or missing pattern.
pub fn uia_range_value(hwnd: i64, path: &str) -> Result<f64, String> {
    let p = path.to_string();
    crate::deadline::bound(crate::deadline::Family::Uia, "uia_range_value", move || {
        uia_range_value_inner(hwnd, &p)
    })?
}

fn uia_range_value_inner(hwnd: i64, path: &str) -> Result<f64, String> {
    let auto = automation().map_err(|e| format!("UIA resolve failed: {e}"))?;
    let el = element_from_handle(&auto, hwnd as HWND)
        .map_err(|hr| format!("UIA resolve failed: {}", crate::hr_text(hr)))?;
    let walker = raw_view_walker(&auto)
        .map_err(|hr| format!("UIA resolve failed: {}", crate::hr_text(hr)))?;
    let el = resolve_path_el(&walker, el, path)?;
    let unk = el_get_pattern(&el, UIA_RangeValuePatternId)
        .map_err(|_| "element has no RangeValuePattern".to_string())?;
    let pat = unsafe { unk.query(&IID_RANGEVALUE_PATTERN) }
        .map_err(|hr| format!("uia-set-value pattern call failed: {}", crate::hr_text(hr)))?;
    range_f64(&pat, IDX_RANGE_VALUE)
        .map_err(|hr| format!("uia-set-value value read failed: {}", crate::hr_text(hr)))
}

/// Scroll a UIA element via ScrollPattern.Scroll(horizontal, vertical).
/// Read-only in the input sense (no mouse, no focus change). `unconfirmed:
/// activation needs owner permission` ÔÇö implemented for live use, never
/// exercised by the headless parity harness.
pub fn uia_scroll(hwnd: i64, path: &str, h: i32, v: i32) -> (bool, String, Option<String>) {
    let p = path.to_string();
    match crate::deadline::bound(crate::deadline::Family::Uia, "uia_scroll", move || {
        uia_scroll_inner(hwnd, &p, h, v)
    }) {
        Ok(r) => r,
        Err(e) => (false, String::new(), Some(e)),
    }
}

fn uia_scroll_inner(hwnd: i64, path: &str, h: i32, v: i32) -> (bool, String, Option<String>) {
    let auto = match automation() {
        Ok(a) => a,
        Err(e) => {
            return (
                false,
                String::new(),
                Some(format!("UIA resolve failed: {e}")),
            )
        }
    };
    let el = match element_from_handle(&auto, hwnd as HWND) {
        Ok(e) => e,
        Err(hr) => {
            return (
                false,
                String::new(),
                Some(format!("UIA resolve failed: {}", crate::hr_text(hr))),
            )
        }
    };
    let walker = match raw_view_walker(&auto) {
        Ok(w) => w,
        Err(hr) => {
            return (
                false,
                String::new(),
                Some(format!("UIA resolve failed: {}", crate::hr_text(hr))),
            )
        }
    };
    let el = match resolve_path_el(&walker, el, path) {
        Ok(e) => e,
        Err(msg) => return (false, String::new(), Some(msg)),
    };
    let unk = match el_get_pattern(&el, UIA_ScrollPatternId) {
        Ok(u) => u,
        Err(_) => {
            return (
                false,
                "uia-scroll".to_string(),
                Some("element has no ScrollPattern (control is not scrollable)".to_string()),
            )
        }
    };
    let pat = match unsafe { unk.query(&IID_SCROLL_PATTERN) } {
        Ok(p) => p,
        Err(hr) => {
            return (
                false,
                "uia-scroll".to_string(),
                Some(format!(
                    "uia-scroll pattern call failed: {}",
                    crate::hr_text(hr)
                )),
            )
        }
    };
    let hr = scroll_fire(&pat, h, v);
    if hr == 0 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        (true, "uia-scroll".to_string(), None)
    } else {
        (
            false,
            "uia-scroll".to_string(),
            Some(format!(
                "uia-scroll pattern call failed: {}",
                crate::hr_text(hr)
            )),
        )
    }
}

/// Read the full TextPattern document text for the UIA element at `path`.
/// Read-only (no focus/input); Err when the pattern is missing or the
/// read fails. Callers cap the length (see `shot::cap_text`).
pub fn uia_element_text(hwnd: i64, path: &str) -> Result<String, String> {
    let p = path.to_string();
    crate::deadline::bound(
        crate::deadline::Family::Uia,
        "uia_element_text",
        move || uia_element_text_inner(hwnd, &p),
    )?
}

fn uia_element_text_inner(hwnd: i64, path: &str) -> Result<String, String> {
    let auto = automation().map_err(|e| format!("UIA resolve failed: {e}"))?;
    let el = element_from_handle(&auto, hwnd as HWND)
        .map_err(|hr| format!("UIA resolve failed: {}", crate::hr_text(hr)))?;
    let walker = raw_view_walker(&auto)
        .map_err(|hr| format!("UIA resolve failed: {}", crate::hr_text(hr)))?;
    let el = resolve_path_el(&walker, el, path)?;
    let unk = el_get_pattern(&el, UIA_TextPatternId)
        .map_err(|_| "element has no TextPattern (control exposes no readable text)".to_string())?;
    let pat = unsafe { unk.query(&IID_TEXT_PATTERN) }
        .map_err(|hr| format!("uia text read failed: {}", crate::hr_text(hr)))?;
    let range = text_document_range(&pat)
        .map_err(|hr| format!("uia text read failed: {}", crate::hr_text(hr)))?;
    text_range_get_text(&range)
        .map_err(|hr| format!("uia text read failed: {}", crate::hr_text(hr)))
}
/// Identity captured from a burst walk entry, re-verified on the single
/// element instance the write resolves: role/name/auto_id/invokable (the fp
/// inputs), bounding rect and path. A sibling inserted between the walk and
/// the write shifts the path index; the re-verification names the mismatch
/// typed instead of writing the wrong control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpectedElement {
    pub role: String,
    pub name: String,
    pub auto_id: String,
    pub rect: Vec<i64>,
    pub fp: String,
}

impl ExpectedElement {
    pub fn from_entry(entry: &Map<String, Value>) -> Self {
        let get = |k: &str| {
            entry
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let rect = entry
            .get("rect")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|v| v.as_i64().unwrap_or(0)).collect())
            .unwrap_or_default();
        ExpectedElement {
            role: get("role"),
            name: get("name"),
            auto_id: get("auto_id"),
            rect,
            fp: get("fp"),
        }
    }
}

fn role_of(el: &Iface) -> String {
    let ctn = el_control_type(el)
        .and_then(control_type_name)
        .unwrap_or("");
    let role = if ctn.ends_with("Control") && ctn.len() > "Control".len() {
        ctn[..ctn.len() - "Control".len()].to_string()
    } else if let Some(id) = el_control_type(el) {
        id.to_string()
    } else {
        ctn.to_string()
    };
    if role.is_empty() {
        "Unknown".to_string()
    } else {
        role
    }
}

fn verify_identity(el: &Iface, expected: &ExpectedElement) -> Result<(), String> {
    let role = role_of(el);
    let name = el_name(el);
    let aid = el_aid(el);
    let inv = el_invokable(el);
    let rect = el_rect(el);
    let fp = crate::shot::element_fp(
        &role,
        &name,
        &aid,
        inv,
        [
            rect.first().copied().unwrap_or(0),
            rect.get(1).copied().unwrap_or(0),
            rect.get(2).copied().unwrap_or(0),
            rect.get(3).copied().unwrap_or(0),
        ],
    );
    let fp_ok = expected.fp.is_empty() || fp == expected.fp;
    let fields_ok = role == expected.role && name == expected.name && aid == expected.auto_id;
    let rect_ok = expected.rect.is_empty() || rect == expected.rect;
    if fp_ok && fields_ok && rect_ok {
        return Ok(());
    }
    Err(format!(
        "stale_ref: element identity changed between snapshot and write (fp {fp} vs {}, rect mismatch={}); Nothing was written. Take a fresh elements snapshot and retry.",
        expected.fp,
        !rect_ok
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FocusSnap {
    foreground: i64,
    focus: i64,
    active: i64,
}

fn focus_snap(hwnd: i64) -> FocusSnap {
    unsafe {
        let foreground = GetForegroundWindow() as i64;
        let thread = GetWindowThreadProcessId(hwnd as HWND, std::ptr::null_mut());
        let mut info: GUITHREADINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
        let (focus, active) = if thread != 0 && GetGUIThreadInfo(thread, &mut info) != 0 {
            (info.hwndFocus as i64, info.hwndActive as i64)
        } else {
            (0, 0)
        };
        FocusSnap {
            foreground,
            focus,
            active,
        }
    }
}

fn in_tree(top: i64, h: i64) -> bool {
    if h == 0 || top == 0 {
        return false;
    }
    if h == top {
        return true;
    }
    unsafe { IsWindow(top as HWND) != 0 && IsChild(top as HWND, h as HWND) != 0 }
}

/// A write-window-attributable focus move: the foreground entered the target
/// tree, or keyboard focus inside the target tree changed while the target
/// tree held the foreground (the owner's caret lives there). An inactive
/// target thread's internal focus is not the owner's keyboard focus.
fn focus_moved(before: &FocusSnap, after: &FocusSnap, target: i64) -> bool {
    let fg_stole = after.foreground != before.foreground && in_tree(target, after.foreground);
    let fg_held = in_tree(target, before.foreground) || in_tree(target, after.foreground);
    let focus_stole = fg_held
        && after.focus != before.focus
        && in_tree(target, after.focus)
        && in_tree(target, before.focus);
    let active_stole = fg_held
        && after.active != before.active
        && in_tree(target, after.active)
        && in_tree(target, before.active);
    fg_stole || focus_stole || active_stole
}

fn focus_moved_text(before: &FocusSnap, after: &FocusSnap) -> String {
    format!(
        "focus_moved: keyboard focus or foreground changed during the pattern write attributable to the write window (foreground {} -> {}, focus {} -> {}, active {} -> {}); the value state is reported as read, but the write is not ok",
        before.foreground, after.foreground, before.focus, after.focus, before.active,
        after.active
    )
}

fn len_of(s: &str) -> usize {
    s.chars().count()
}

fn mismatch_text(expected_len: usize, actual: Option<&str>) -> String {
    match actual {
        Some(a) => format!(
            "background_unavailable: uia-set-value read-back mismatch: expected_len={expected_len}, actual_len={}. Values are redacted and never echoed. Nothing was verified.",
            len_of(a)
        ),
        None => format!(
            "background_unavailable: uia-set-value read-back unreadable: expected_len={expected_len}. Values are redacted and never echoed. Nothing was verified."
        ),
    }
}

fn became_unusable_text(pattern: &str) -> String {
    format!(
        "background_unavailable: uia-set-value read-back matched, but the control became disabled or read-only ({pattern}) during the write; reported as written-but-unusable, not a clean ok"
    )
}

fn post_write_gate_text(
    pattern: &str,
    expected_len: usize,
    is_enabled: Option<bool>,
    is_read_only: Option<bool>,
) -> Option<String> {
    match (is_enabled, is_read_only) {
        (Some(false), _) | (_, Some(true)) => Some(became_unusable_text(pattern)),
        (None, _) => Some(format!(
            "background_unavailable: uia-set-value read-back matched (expected_len={expected_len}), but IsEnabled is unreadable (unreadable enabled state); {pattern}.SetValue requires IsEnabled=true confirmed during the write; reported as written-but-unverified, not a clean ok. Values are redacted and never echoed."
        )),
        (_, None) => Some(format!(
            "background_unavailable: uia-set-value read-back matched (expected_len={expected_len}), but {pattern}.IsReadOnly is unreadable (unreadable read-only state); {pattern}.SetValue requires IsReadOnly=false confirmed during the write; reported as written-but-unverified, not a clean ok. Values are redacted and never echoed."
        )),
        (Some(true), Some(false)) => None,
    }
}

/// RangeValue fallback for `uia_set_value`: numeric controls (sliders)
/// expose RangeValue instead of ValuePattern. Parses `text` as f64,
/// honors read-only and [min, max]; every failure is a typed error.
/// Via stays `uia-set-value` like the Value path.
fn classify_no_setter(has_text_pattern: bool) -> crate::gate::SetterPattern {
    if has_text_pattern {
        crate::gate::SetterPattern::TextOnly
    } else {
        crate::gate::SetterPattern::Absent
    }
}

fn uia_set_value_range(el: &Iface, text: &str, hwnd: i64) -> (bool, String, Option<String>) {
    let via = "uia-set-value".to_string();
    let unk = match el_get_pattern(el, UIA_RangeValuePatternId) {
        Ok(u) => u,
        Err(_) => {
            let pattern = classify_no_setter(el_get_pattern(el, UIA_TextPatternId).is_ok());
            let err = crate::gate::uia_text_write_decision(pattern, true, false)
                .unwrap_err()
                .text();
            return (false, via, Some(err));
        }
    };
    let pat = match unsafe { unk.query(&IID_RANGEVALUE_PATTERN) } {
        Ok(p) => p,
        Err(hr) => {
            return (
                false,
                via,
                Some(format!(
                    "background_unavailable: uia-set-value pattern call failed: {}",
                    crate::hr_text(hr)
                )),
            )
        }
    };
    let read_only = range_is_readonly(&pat);
    if let Err(e) = crate::gate::uia_text_write_decision_ex(
        crate::gate::SetterPattern::RangeValue,
        el_is_enabled(el),
        read_only,
    ) {
        return (false, via, Some(e.text()));
    }
    let (min, max) = match (
        range_f64(&pat, IDX_RANGE_MINIMUM),
        range_f64(&pat, IDX_RANGE_MAXIMUM),
    ) {
        (Ok(lo), Ok(hi)) => (lo, hi),
        _ => {
            return (
                false,
                via,
                Some("background_unavailable: uia-set-value range read failed (cannot read RangeValue bounds)".to_string()),
            )
        }
    };
    let v = match parse_range_value(text, min, max) {
        Ok(v) => v,
        Err(e) => return (false, via, Some(format!("background_unavailable: {e}"))),
    };
    let focus_before = focus_snap(hwnd);
    let hr = range_set(&pat, v);
    if hr != 0 {
        return (
            false,
            via,
            Some(format!(
                "background_unavailable: uia-set-value pattern call failed: {}",
                crate::hr_text(hr)
            )),
        );
    }
    let first = range_f64(&pat, IDX_RANGE_VALUE);
    match first {
        Ok(actual) if (actual - v).abs() <= 1e-9 => {}
        Ok(actual) => {
            let actual_s = actual.to_string();
            return (
                false,
                via,
                Some(mismatch_text(len_of(text), Some(&actual_s))),
            );
        }
        Err(_) => return (false, via, Some(mismatch_text(len_of(text), None))),
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    match range_f64(&pat, IDX_RANGE_VALUE) {
        Ok(actual) if (actual - v).abs() <= 1e-9 => {}
        Ok(actual) => {
            let actual_s = actual.to_string();
            return (
                false,
                via,
                Some(mismatch_text(len_of(text), Some(&actual_s))),
            );
        }
        Err(_) => return (false, via, Some(mismatch_text(len_of(text), None))),
    }
    if let Some(msg) = post_write_gate_text(
        "RangeValuePattern",
        len_of(text),
        el_is_enabled(el),
        range_is_readonly(&pat),
    ) {
        return (false, via, Some(msg));
    }
    let focus_after = focus_snap(hwnd);
    if focus_moved(&focus_before, &focus_after, hwnd) {
        return (
            false,
            via,
            Some(focus_moved_text(&focus_before, &focus_after)),
        );
    }
    (true, via, None)
}

pub fn uia_set_value(hwnd: i64, path: &str, text: &str) -> (bool, String, Option<String>) {
    uia_set_value_expected(hwnd, path, text, None)
}

pub fn uia_set_value_expected(
    hwnd: i64,
    path: &str,
    text: &str,
    expected: Option<ExpectedElement>,
) -> (bool, String, Option<String>) {
    let (p, t) = (path.to_string(), text.to_string());
    match crate::deadline::bound(crate::deadline::Family::Uia, "uia_set_value", move || {
        uia_set_value_inner(hwnd, &p, &t, expected.as_ref())
    }) {
        Ok(r) => r,
        Err(e) => (
            false,
            "uia-set-value".to_string(),
            Some(format!(
                "write_may_land_late: uia_set_value did not return within its deadline; the write may still land late and its effect is unverified ({e})"
            )),
        ),
    }
}

pub fn uia_set_value_precheck(
    hwnd: i64,
    path: &str,
    text: &str,
    expected: Option<&ExpectedElement>,
) -> Result<(), String> {
    let (p, t) = (path.to_string(), text.to_string());
    let exp = expected.cloned();
    match crate::deadline::bound(
        crate::deadline::Family::Uia,
        "uia_set_value_precheck",
        move || uia_set_value_precheck_inner(hwnd, &p, &t, exp.as_ref()),
    ) {
        Ok(r) => r,
        Err(e) => Err(format!(
            "write_may_land_late: uia_set_value_precheck timed out ({e})"
        )),
    }
}

fn resolve_for_set(hwnd: i64, path: &str) -> Result<(Iface, Iface), String> {
    let auto =
        automation().map_err(|e| format!("background_unavailable: UIA resolve failed: {e}"))?;
    let el = element_from_handle(&auto, hwnd as HWND).map_err(|hr| {
        format!(
            "background_unavailable: UIA resolve failed: {}",
            crate::hr_text(hr)
        )
    })?;
    let walker = raw_view_walker(&auto).map_err(|hr| {
        format!(
            "background_unavailable: UIA resolve failed: {}",
            crate::hr_text(hr)
        )
    })?;
    let el =
        resolve_path_el(&walker, el, path).map_err(|m| format!("background_unavailable: {m}"))?;
    Ok((auto, el))
}

fn uia_set_value_precheck_inner(
    hwnd: i64,
    path: &str,
    text: &str,
    expected: Option<&ExpectedElement>,
) -> Result<(), String> {
    let (_auto, el) = resolve_for_set(hwnd, path)?;
    if let Some(exp) = expected {
        verify_identity(&el, exp)?;
    }
    if let Ok(unk) = el_get_pattern(&el, UIA_ValuePatternId) {
        let pat = unsafe { unk.query(&IID_VALUE_PATTERN) }.map_err(|hr| {
            format!(
                "background_unavailable: uia-set-value pattern call failed: {}",
                crate::hr_text(hr)
            )
        })?;
        return crate::gate::uia_text_write_decision_ex(
            crate::gate::SetterPattern::Value,
            el_is_enabled(&el),
            value_is_readonly(&pat),
        )
        .map_err(|e| e.text());
    }
    if let Ok(unk) = el_get_pattern(&el, UIA_RangeValuePatternId) {
        let pat = unsafe { unk.query(&IID_RANGEVALUE_PATTERN) }.map_err(|hr| {
            format!(
                "background_unavailable: uia-set-value pattern call failed: {}",
                crate::hr_text(hr)
            )
        })?;
        crate::gate::uia_text_write_decision_ex(
            crate::gate::SetterPattern::RangeValue,
            el_is_enabled(&el),
            range_is_readonly(&pat),
        )
        .map_err(|e| e.text())?;
        match (
            range_f64(&pat, IDX_RANGE_MINIMUM),
            range_f64(&pat, IDX_RANGE_MAXIMUM),
        ) {
            (Ok(lo), Ok(hi)) => parse_range_value(text, lo, hi)
                .map(|_| ())
                .map_err(|e| format!("background_unavailable: {e}")),
            _ => Err(
                "background_unavailable: uia-set-value range read failed (cannot read RangeValue bounds)"
                    .to_string(),
            ),
        }
    } else {
        let pattern = classify_no_setter(el_get_pattern(&el, UIA_TextPatternId).is_ok());
        Err(crate::gate::uia_text_write_decision(pattern, true, false)
            .unwrap_err()
            .text())
    }
}

fn uia_set_value_inner(
    hwnd: i64,
    path: &str,
    text: &str,
    expected: Option<&ExpectedElement>,
) -> (bool, String, Option<String>) {
    let via = "uia-set-value".to_string();
    let (_auto, el) = match resolve_for_set(hwnd, path) {
        Ok(v) => v,
        Err(msg) => return (false, String::new(), Some(msg)),
    };
    if let Some(exp) = expected {
        if let Err(msg) = verify_identity(&el, exp) {
            return (false, via, Some(msg));
        }
    }
    let unk = match el_get_pattern(&el, UIA_ValuePatternId) {
        Ok(u) => u,
        Err(_) => return uia_set_value_range(&el, text, hwnd),
    };
    let pat = match unsafe { unk.query(&IID_VALUE_PATTERN) } {
        Ok(p) => p,
        Err(hr) => {
            return (
                false,
                via,
                Some(format!(
                    "background_unavailable: uia-set-value pattern call failed: {}",
                    crate::hr_text(hr)
                )),
            )
        }
    };
    if let Err(e) = crate::gate::uia_text_write_decision_ex(
        crate::gate::SetterPattern::Value,
        el_is_enabled(&el),
        value_is_readonly(&pat),
    ) {
        return (false, via, Some(e.text()));
    }
    let focus_before = focus_snap(hwnd);
    let hr = value_set(&pat, text);
    if hr != 0 {
        return (
            false,
            via,
            Some(format!(
                "background_unavailable: uia-set-value pattern call failed: {}",
                crate::hr_text(hr)
            )),
        );
    }
    match value_current(&pat) {
        Ok(actual) if actual == text => {}
        Ok(actual) => {
            return (false, via, Some(mismatch_text(len_of(text), Some(&actual))));
        }
        Err(_) => {
            return (false, via, Some(mismatch_text(len_of(text), None)));
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    match value_current(&pat) {
        Ok(actual) if actual == text => {}
        Ok(actual) => {
            return (false, via, Some(mismatch_text(len_of(text), Some(&actual))));
        }
        Err(_) => {
            return (false, via, Some(mismatch_text(len_of(text), None)));
        }
    }
    if let Some(msg) = post_write_gate_text(
        "ValuePattern",
        len_of(text),
        el_is_enabled(&el),
        value_is_readonly(&pat),
    ) {
        return (false, via, Some(msg));
    }
    let focus_after = focus_snap(hwnd);
    if focus_moved(&focus_before, &focus_after, hwnd) {
        return (
            false,
            via,
            Some(focus_moved_text(&focus_before, &focus_after)),
        );
    }
    (true, via, None)
}
#[cfg(test)]
mod tests {
    use super::*;
    /// Drive a pager through an accepted-run with holes (unaccepted visits
    /// interleaved, as anonymous layout nodes appear in a real walk).
    fn run(pager: &mut Pager, pattern: &[bool]) -> Vec<PageAction> {
        pattern.iter().map(|&a| pager.observe(a)).collect()
    }

    fn golden(hwnd: HWND, query: Option<&str>, role: Option<&str>, offset: usize) -> String {
        let m = crate::shot::element_model_matching(hwnd, 8, offset, query, role);
        let fields = [
            "path",
            "ref",
            "fp",
            "key",
            "role",
            "name",
            "auto_id",
            "rect",
            "offscreen",
            "invokable",
        ];
        let lines: Vec<String> = m
            .entries
            .iter()
            .map(|e| {
                fields
                    .iter()
                    .map(|f| {
                        format!(
                            "{}={}",
                            f,
                            serde_json::to_string(&e.get(*f).cloned().unwrap_or(Value::Null))
                                .unwrap()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("|")
            })
            .collect();
        format!(
            "{}|count={}|next={:?}",
            lines.join("\n"),
            m.entries.len(),
            m.next_offset
        )
    }

    #[test]
    fn cached_walk_matches_raw_walk_on_fixture() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd();
        for (query, role, offset) in [
            (None, None, 0),
            (Some("edit"), None, 0),
            (None, Some("Edit"), 0),
            (None, None, 200),
        ] {
            FORCE_RAW_WALK.store(true, Ordering::Relaxed);
            let before = golden(hwnd, query, role, offset);
            if offset == 0 && query.is_none() && role.is_none() {
                assert!(
                    !before.contains("count=0"),
                    "fixture must expose UIA entries"
                );
            }
            FORCE_RAW_WALK.store(false, Ordering::Relaxed);
            let after = golden(hwnd, query, role, offset);
            assert_eq!(after, before, "cached walk drifted at offset {offset}");
        }
    }

    #[test]
    #[ignore = "perf gate; run explicitly with --ignored"]
    fn cached_walk_beats_raw_walk_median() {
        let _g = crate::fixture::desktop();
        let fx = crate::fixture::Fixture::private();
        let hwnd = fx.hwnd();
        const RUNS: usize = 30;
        let mut raw = Vec::with_capacity(RUNS);
        let mut cached = Vec::with_capacity(RUNS);
        for i in 0..RUNS + 5 {
            let force = i < RUNS / 2;
            FORCE_RAW_WALK.store(force, Ordering::Relaxed);
            for _ in 0..3 {
                crate::shot::element_model_matching(hwnd, 8, 0, None, None);
            }
            if i >= 5 {
                let t = Instant::now();
                crate::shot::element_model_matching(hwnd, 8, 0, None, None);
                let ns = t.elapsed().as_nanos() as u64;
                if force {
                    raw.push(ns)
                } else {
                    cached.push(ns)
                }
            }
        }
        FORCE_RAW_WALK.store(false, Ordering::Relaxed);
        raw.sort_unstable();
        cached.sort_unstable();
        let r = raw[raw.len() / 2];
        let c = cached[cached.len() / 2];
        println!("desktop-enumerate median raw={}ns cached={}ns", r, c);
        assert!(c <= r, "cached median {c}ns must beat raw median {r}ns");
    }

    #[test]
    fn pager_collects_first_page_and_reports_no_more() {
        let mut p = Pager::new(0, 200);
        let acts = run(&mut p, &[true; 200]);
        assert!(acts.iter().all(|a| *a == PageAction::Collect));
        assert!(
            p.truncated,
            "a full page sets truncated (legacy cap semantics)"
        );
        assert_eq!(p.next_offset(), None, "exactly-full page has no next");
        assert!(!p.finished);
    }

    #[test]
    fn pager_201st_accepted_stops_with_next_offset() {
        let mut p = Pager::new(0, 200);
        run(&mut p, &[true; 200]);
        assert_eq!(p.observe(true), PageAction::Stop);
        assert!(p.truncated);
        assert!(p.finished);
        assert_eq!(p.next_offset(), Some(200));
        assert_eq!(p.observe(true), PageAction::Skip);
        assert_eq!(p.next_offset(), Some(200));
    }

    #[test]
    fn pager_skips_offset_then_collects() {
        let mut p = Pager::new(5, 200);
        let acts = run(&mut p, &[true; 10]);
        assert_eq!(&acts[..5], &[PageAction::Skip; 5]);
        assert_eq!(&acts[5..], &[PageAction::Collect; 5]);
        assert!(!p.truncated);
        assert_eq!(p.next_offset(), None);
        assert_eq!(p.seen, 10);
        assert_eq!(p.collected, 5);
    }

    #[test]
    fn pager_offset_page_reports_next_when_more_remain() {
        let mut p = Pager::new(5, 200);
        run(&mut p, &[true; 205]);
        assert_eq!(p.observe(true), PageAction::Stop);
        assert_eq!(p.next_offset(), Some(205));
    }

    #[test]
    fn pager_offset_past_end_collects_nothing() {
        let mut p = Pager::new(1000, 200);
        let acts = run(&mut p, &[true; 3]);
        assert!(acts.iter().all(|a| *a == PageAction::Skip));
        assert!(!p.truncated);
        assert_eq!(p.next_offset(), None);
    }

    #[test]
    fn pager_ignores_unaccepted_without_counting() {
        let mut p = Pager::new(0, 200);
        let acts = run(&mut p, &[false, false, true, false, true]);
        assert_eq!(
            acts,
            vec![
                PageAction::Skip,
                PageAction::Skip,
                PageAction::Collect,
                PageAction::Skip,
                PageAction::Collect,
            ]
        );
        assert_eq!(p.seen, 2, "unaccepted visits must not advance the page");
        assert_eq!(p.collected, 2);
    }

    #[test]
    fn pager_offset_page_exactly_full_has_no_next() {
        let mut p = Pager::new(5, 200);
        let acts = run(&mut p, &[true; 205]);
        assert_eq!(&acts[..5], &[PageAction::Skip; 5]);
        assert_eq!(&acts[5..], &[PageAction::Collect; 200]);
        assert!(p.truncated);
        assert!(!p.finished);
        assert_eq!(
            p.next_offset(),
            None,
            "exactly-full offset page has no next"
        );
    }

    #[test]
    fn pager_empty_stream_stays_clean() {
        let p = Pager::new(0, 200);
        assert_eq!(p.next_offset(), None);
        assert!(!p.truncated);
        assert!(!p.finished);
    }

    #[test]
    fn mismatch_and_classify_never_echo_values() {
        let sentinel = "sentinel-secret-9812";
        let m = mismatch_text(len_of(sentinel), Some(sentinel));
        assert!(!m.contains(sentinel), "{m}");
        assert!(
            m.contains(&format!("expected_len={}", sentinel.len())),
            "{m}"
        );
        assert!(m.contains("actual_len=20"), "{m}");
        let u = mismatch_text(len_of(sentinel), None);
        assert!(!u.contains(sentinel), "{u}");
        assert!(u.contains("read-back unreadable"), "{u}");
        assert_eq!(
            classify_no_setter(true),
            crate::gate::SetterPattern::TextOnly
        );
        assert_eq!(
            classify_no_setter(false),
            crate::gate::SetterPattern::Absent
        );
        assert_ne!(classify_no_setter(true), classify_no_setter(false));
    }

    #[test]
    fn post_write_gate_unreadable_refuses_typed_without_echo() {
        let sentinel = "sentinel-secret-9812";
        for pattern in ["ValuePattern", "RangeValuePattern"] {
            assert_eq!(
                post_write_gate_text(pattern, len_of(sentinel), Some(true), Some(false)),
                None,
                "{pattern} writable post-write state stays a clean ok"
            );
            for (enabled, readonly, needle, forbidden) in [
                (
                    None,
                    Some(false),
                    "unreadable enabled state",
                    "IsEnabled=false",
                ),
                (
                    Some(true),
                    None,
                    "unreadable read-only state",
                    ".IsReadOnly=true",
                ),
                (None, None, "unreadable enabled state", "IsEnabled=false"),
            ] {
                let msg = post_write_gate_text(pattern, len_of(sentinel), enabled, readonly)
                    .unwrap_or_else(|| panic!("{pattern} unreadable post-write state must refuse"));
                assert!(msg.starts_with("background_unavailable:"), "{msg}");
                assert!(msg.contains(needle), "{msg}");
                assert!(
                    msg.contains(&format!("expected_len={}", sentinel.len())),
                    "{msg}"
                );
                assert!(msg.contains("not a clean ok"), "{msg}");
                assert!(!msg.contains(sentinel), "sentinel echoed: {msg}");
                assert!(
                    !msg.contains(forbidden),
                    "unreadable claimed a value: {msg}"
                );
            }
            for (enabled, readonly) in [(Some(false), Some(false)), (Some(true), Some(true))] {
                let msg = post_write_gate_text(pattern, len_of(sentinel), enabled, readonly)
                    .unwrap_or_else(|| panic!("{pattern} unusable post-write state must refuse"));
                assert_eq!(msg, became_unusable_text(pattern), "{msg}");
                assert!(!msg.contains(sentinel), "sentinel echoed: {msg}");
            }
        }
    }

    #[test]
    fn parse_range_value_table() {
        assert_eq!(parse_range_value("42", 0.0, 100.0), Ok(42.0));
        assert_eq!(parse_range_value(" 3.5 ", 0.0, 100.0), Ok(3.5));
        assert_eq!(parse_range_value("0", 0.0, 100.0), Ok(0.0));
        assert_eq!(parse_range_value("100", 0.0, 100.0), Ok(100.0));
        assert!(
            parse_range_value("abc", 0.0, 100.0).is_err(),
            "non-numeric must fail"
        );
        assert!(
            parse_range_value("", 0.0, 100.0).is_err(),
            "empty must fail"
        );
        assert!(
            parse_range_value("NaN", 0.0, 100.0).is_err(),
            "NaN must fail"
        );
        assert!(
            parse_range_value("inf", 0.0, 100.0).is_err(),
            "inf must fail"
        );
        let e = parse_range_value("200", 0.0, 100.0).unwrap_err();
        assert!(
            e.contains("out of range") && e.contains("0..100"),
            "range error must name the bound, got: {e}"
        );
        assert!(
            !e.contains("200"),
            "range error must never echo the value: {e}"
        );
        let sentinel = "range-sentinel-secret";
        let e = parse_range_value(sentinel, 0.0, 100.0).unwrap_err();
        assert!(
            !e.contains(sentinel),
            "non-numeric error must never echo: {e}"
        );
        assert!(
            e.contains(&format!("len={}", sentinel.len())),
            "length only, got: {e}"
        );
        assert!(parse_range_value("-1", 0.0, 100.0).is_err());
    }

    #[test]
    fn expand_state_names_match_windows_numbering() {
        assert_eq!(expand_state_name(0), "Collapsed");
        assert_eq!(expand_state_name(1), "Expanded");
        assert_eq!(expand_state_name(2), "PartiallyExpanded");
        assert_eq!(expand_state_name(3), "LeafNode");
        assert_eq!(expand_state_name(99), "Unknown");
    }

    fn layout_entry(
        name: &str,
        aid: &str,
        path: &str,
        rect: [i64; 4],
        fp: &str,
        enabled: Option<bool>,
    ) -> Map<String, Value> {
        let mut e = Map::new();
        e.insert("role".to_string(), Value::from("Button"));
        e.insert("name".to_string(), Value::from(name));
        e.insert("auto_id".to_string(), Value::from(aid));
        e.insert(
            "rect".to_string(),
            Value::from(rect.iter().map(|v| Value::from(*v)).collect::<Vec<_>>()),
        );
        e.insert(
            "offscreen".to_string(),
            Value::from(rect[2] <= 0 || rect[3] <= 0),
        );
        e.insert("invokable".to_string(), Value::from(true));
        e.insert("path".to_string(), Value::from(path));
        e.insert("ref".to_string(), Value::from(format!("42.{path}")));
        e.insert("fp".to_string(), Value::from(fp));
        e.insert(
            "enabled".to_string(),
            enabled.map(Value::from).unwrap_or(Value::Null),
        );
        e
    }

    fn layout_target(selector: &str) -> LayoutTarget {
        LayoutTarget {
            selector: selector.to_string(),
            expect_fp: None,
            index: None,
        }
    }

    #[test]
    fn layout_checks_parse_defaults_and_refuse_unknown() {
        let d = parse_layout_checks(None).unwrap();
        assert!(d.expect_exists && d.enabled.is_none() && d.expected_box.is_none());
        let c = parse_layout_checks(Some(&serde_json::json!({
            "exists": false, "enabled": true, "inWindow": true,
            "offscreen": false, "overlaps": false,
            "box": {"w": 80, "tolerance": 2}
        })))
        .unwrap();
        assert!(!c.expect_exists && c.enabled == Some(true) && c.in_window == Some(true));
        assert_eq!(c.expected_box.as_ref().unwrap().w, Some(80.0));
        assert_eq!(c.expected_box.as_ref().unwrap().tolerance, 2.0);
        let (arg, _) = parse_layout_checks(Some(&serde_json::json!({"bogus": true}))).unwrap_err();
        assert_eq!(arg, "bogus");
        let (arg, _) = parse_layout_checks(Some(&serde_json::json!({"exists": 1}))).unwrap_err();
        assert_eq!(arg, "exists");
        let (arg, _) =
            parse_layout_checks(Some(&serde_json::json!({"box": {"tolerance": -1}}))).unwrap_err();
        assert_eq!(arg, "box");
        let (arg, _) =
            parse_layout_checks(Some(&serde_json::json!({"box": {"z": 1}}))).unwrap_err();
        assert_eq!(arg, "box");
    }

    #[test]
    fn layout_targets_parse_strings_and_objects() {
        let ts = parse_layout_targets(&serde_json::json!([
            "name:OK",
            {"selector": "auto_id:cancel", "expect_fp": "abc", "index": 0},
            {"element": "path:0.1"}
        ]))
        .unwrap();
        assert_eq!(ts.len(), 3);
        assert_eq!(ts[1].expect_fp.as_deref(), Some("abc"));
        assert_eq!(ts[1].index, Some(0));
        assert_eq!(ts[2].selector, "path:0.1");
        assert!(parse_layout_targets(&serde_json::json!([])).is_err());
        assert!(parse_layout_targets(&serde_json::json!([{"index": 0}])).is_err());
        assert!(parse_layout_targets(&serde_json::json!([{"selector": "x", "bogus": 1}])).is_err());
        assert!(
            parse_layout_targets(&serde_json::json!([{"selector": "x", "index": -1}])).is_err()
        );
        assert!(parse_layout_targets(&Value::from(3)).is_err());
    }

    #[test]
    fn layout_verdict_covers_exists_enabled_box_inwindow_offscreen() {
        let entries = vec![
            layout_entry("OK", "ok", "0", [110, 120, 80, 24], "fp-ok", Some(true)),
            layout_entry("Far", "far", "1", [900, 900, 10, 10], "fp-far", None),
            layout_entry(
                "Flat",
                "flat",
                "2",
                [100, 100, 0, 0],
                "fp-flat",
                Some(false),
            ),
        ];
        let checks = parse_layout_checks(Some(&serde_json::json!({
            "enabled": true, "inWindow": true, "offscreen": false,
            "box": {"x": 111, "w": 80, "tolerance": 2}
        })))
        .unwrap();
        let out = evaluate_layout(
            &entries,
            &[layout_target("name:OK")],
            &checks,
            [100, 100, 400, 300],
        );
        let LayoutOutcome::Verdict {
            pass, checks: cs, ..
        } = out
        else {
            panic!("expected verdict");
        };
        assert!(pass, "all checks must pass: {cs:?}");
        let kinds: Vec<&str> = cs.iter().map(|c| c["check"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["exists", "enabled", "inWindow", "offscreen", "box"]);

        let out = evaluate_layout(
            &entries,
            &[layout_target("name:Far"), layout_target("name:Flat")],
            &checks,
            [100, 100, 400, 300],
        );
        let LayoutOutcome::Verdict {
            pass, checks: cs, ..
        } = out
        else {
            panic!("expected verdict");
        };
        assert!(
            !pass,
            "unreadable enabled and outside window must fail: {cs:?}"
        );

        let miss = parse_layout_checks(Some(&serde_json::json!({"exists": false}))).unwrap();
        let out = evaluate_layout(&entries, &[layout_target("name:Nope")], &miss, [0, 0, 9, 9]);
        let LayoutOutcome::Verdict { pass, .. } = out else {
            panic!("expected verdict");
        };
        assert!(pass, "missing with exists:false must pass");
    }

    #[test]
    fn layout_box_tolerance_and_delta_are_reported() {
        let entries = vec![layout_entry(
            "OK",
            "ok",
            "0",
            [110, 120, 80, 24],
            "fp-ok",
            Some(true),
        )];
        let checks = parse_layout_checks(Some(&serde_json::json!({
            "box": {"x": 100, "y": 120, "w": 80, "h": 24, "tolerance": 5}
        })))
        .unwrap();
        let LayoutOutcome::Verdict {
            pass, checks: cs, ..
        } = evaluate_layout(&entries, &[layout_target("OK")], &checks, [0, 0, 999, 999])
        else {
            panic!("expected verdict");
        };
        assert!(!pass);
        let bx = cs.iter().find(|c| c["check"] == "box").unwrap();
        assert_eq!(bx["delta"], serde_json::json!(10.0));
        assert_eq!(bx["actual"]["x"], serde_json::json!(110.0));
    }

    #[test]
    fn layout_overlaps_reports_pairs_and_stale_fp_refuses() {
        let entries = vec![
            layout_entry("A", "a", "0", [100, 100, 50, 50], "fp-a", Some(true)),
            layout_entry("B", "b", "1", [120, 120, 50, 50], "fp-b", Some(true)),
            layout_entry("C", "c", "2", [300, 300, 10, 10], "fp-c", Some(true)),
        ];
        let checks = parse_layout_checks(Some(&serde_json::json!({"overlaps": true}))).unwrap();
        let LayoutOutcome::Verdict {
            pass, checks: cs, ..
        } = evaluate_layout(
            &entries,
            &[
                layout_target("name:A"),
                layout_target("name:B"),
                layout_target("name:C"),
            ],
            &checks,
            [0, 0, 999, 999],
        )
        else {
            panic!("expected verdict");
        };
        assert!(pass, "A/B overlap must satisfy overlaps:true: {cs:?}");
        let ov = cs.iter().find(|c| c["check"] == "overlaps").unwrap();
        assert_eq!(ov["actual"]["pairs"][0][0], serde_json::json!("name:A"));
        assert_eq!(ov["actual"]["pairs"][0][1], serde_json::json!("name:B"));

        let stale = LayoutTarget {
            selector: "name:A".to_string(),
            expect_fp: Some("fp-old".to_string()),
            index: None,
        };
        match evaluate_layout(&entries, &[stale], &checks, [0, 0, 9, 9]) {
            LayoutOutcome::StaleRef {
                expected, actual, ..
            } => {
                assert_eq!(expected, "fp-old");
                assert_eq!(actual, "fp-a");
            }
            other => panic!("expected stale_ref, got: {other:?}"),
        }
    }

    #[test]
    fn layout_resolve_ambiguous_collision_and_index() {
        let entries = vec![
            layout_entry("Dup", "d1", "0", [100, 100, 10, 10], "fp-dup", Some(true)),
            layout_entry("Dup", "d2", "1", [200, 100, 10, 10], "fp-dup", Some(true)),
        ];
        match resolve_layout_entry(&entries, "name:Dup", None) {
            LayoutResolve::Ambiguous(c) => assert_eq!(c.len(), 2),
            other => panic!("expected ambiguous, got: {other:?}"),
        }
        assert!(matches!(
            resolve_layout_entry(&entries, "name:Dup", Some(1)),
            LayoutResolve::Found(1)
        ));
        match resolve_layout_entry(&entries, "path:1", None) {
            LayoutResolve::Refused(m) => assert!(m.contains("occurs 2 times"), "{m}"),
            other => panic!("expected collision refusal, got: {other:?}"),
        }
        assert!(matches!(
            resolve_layout_entry(&entries, "bogus:x", None),
            LayoutResolve::Refused(_)
        ));
        assert!(matches!(
            resolve_layout_entry(&entries, "name:None", None),
            LayoutResolve::Missing
        ));
    }
    #[test]
    fn layout_role_prefix_parity_with_desktop_do() {
        let mut entries = vec![
            layout_entry(
                "Field",
                "f0",
                "0",
                [100, 100, 10, 10],
                "fp-text",
                Some(true),
            ),
            layout_entry(
                "Field",
                "f1",
                "1",
                [200, 100, 10, 10],
                "fp-combo",
                Some(true),
            ),
            layout_entry(
                "Field",
                "f2",
                "2",
                [300, 100, 10, 10],
                "fp-edit",
                Some(true),
            ),
            layout_entry(
                "Field",
                "f3",
                "3",
                [400, 100, 10, 10],
                "fp-edit2",
                Some(true),
            ),
        ];
        for (e, role) in entries.iter_mut().zip(["Text", "ComboBox", "Edit", "Edit"]) {
            e.insert("role".to_string(), Value::from(role));
        }
        assert!(matches!(
            resolve_layout_entry(&entries, "role:ComboBox;name:Field", None),
            LayoutResolve::Found(1)
        ));
        assert!(matches!(
            resolve_layout_entry(&entries, "ROLE:comboBOX;name:Field", None),
            LayoutResolve::Found(1)
        ));
        match resolve_layout_entry(&entries, "role:Edit;name:Field", None) {
            LayoutResolve::Ambiguous(c) => assert_eq!(c.len(), 2),
            other => panic!("expected ambiguous for two same-role Edits, got: {other:?}"),
        }
        match resolve_layout_entry(&entries, "role:Edit", None) {
            LayoutResolve::Ambiguous(c) => assert_eq!(c.len(), 2),
            other => panic!("expected ambiguous for bare role:Edit, got: {other:?}"),
        }
        assert!(matches!(
            resolve_layout_entry(&entries, "role:Edit;name:Field", Some(1)),
            LayoutResolve::Found(3)
        ));
        match resolve_layout_entry(&entries, "role:Edit;bogus:Field", None) {
            LayoutResolve::Refused(m) => {
                assert!(m.contains("unknown element selector kind"), "{m}");
                assert!(m.contains("bogus"), "{m}");
                assert!(m.contains("Edit"), "{m}");
            }
            other => panic!("expected refusal naming the role, got: {other:?}"),
        }
        match resolve_layout_entry(&entries, "name:Field", None) {
            LayoutResolve::Ambiguous(c) => assert_eq!(c.len(), 4),
            other => panic!("expected plain name: to stay ambiguous, got: {other:?}"),
        }
    }
    #[test]
    fn offscreen_flag_prefers_uia_property_over_rect_area() {
        assert!(offscreen_flag(Some(true), [100, 100, 80, 24]));
        assert!(!offscreen_flag(Some(false), [100, 100, 80, 24]));
        assert!(offscreen_flag(None, [100, 100, 0, 24]));
        assert!(offscreen_flag(None, [100, 100, 80, 0]));
        assert!(!offscreen_flag(None, [100, 100, 80, 24]));
    }

    #[test]
    fn layout_empty_expect_fp_is_a_stale_mismatch_not_a_skip() {
        let entries = vec![layout_entry(
            "A",
            "a",
            "0",
            [100, 100, 50, 50],
            "fp-a",
            Some(true),
        )];
        let checks = LayoutChecks::default();
        for want in ["", "   "] {
            let t = LayoutTarget {
                selector: "name:A".to_string(),
                expect_fp: Some(want.to_string()),
                index: None,
            };
            match evaluate_layout(&entries, &[t], &checks, [0, 0, 999, 999]) {
                LayoutOutcome::StaleRef {
                    expected, actual, ..
                } => {
                    assert_eq!(expected, want);
                    assert_eq!(actual, "fp-a");
                }
                other => panic!(
                    "supplied-empty expect_fp {want:?} must refuse stale_ref, got: {other:?}"
                ),
            }
        }
    }
    #[test]
    fn scroll_pattern_args_map_sign_to_small_step() {
        assert_eq!(scroll_pattern_args("v", 1), Ok((2, 4)));
        assert_eq!(scroll_pattern_args("v", -3), Ok((2, 1)));
        assert_eq!(scroll_pattern_args("h", 2), Ok((4, 2)));
        assert_eq!(scroll_pattern_args("h", -1), Ok((1, 2)));
        assert_eq!(scroll_pattern_args("v", 0), Ok((2, 2)));
        assert!(scroll_pattern_args("x", 1).is_err());
    }
}
