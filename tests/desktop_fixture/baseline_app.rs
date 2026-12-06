//! Native Win32 fixture for the baseline locator harness. Compiled with plain
//! rustc into a disposable temp directory. Two variants: the default has 20
//! distinct controls; argv "ambiguous" adds a duplicate OK pair (21 controls).
//! Never activates itself or touches the pointer, clipboard or foreground.

#![windows_subsystem = "windows"]

include!("baseline_layout.rs");

use std::ffi::c_void;
use std::ptr::null_mut;

type Handle = *mut c_void;

#[repr(C)]
struct WndClassW {
    style: u32,
    wnd_proc: Option<unsafe extern "system" fn(Handle, u32, usize, isize) -> isize>,
    cls_extra: i32,
    wnd_extra: i32,
    instance: Handle,
    icon: Handle,
    cursor: Handle,
    background: Handle,
    menu_name: *const u16,
    class_name: *const u16,
}

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct Msg {
    hwnd: Handle,
    message: u32,
    w: usize,
    l: isize,
    time: u32,
    pt: Point,
    private: u32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn SetProcessDpiAwarenessContext(context: Handle) -> i32;
    fn RegisterClassW(class: *const WndClassW) -> u16;
    fn CreateWindowExW(
        ex: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Handle,
        menu: Handle,
        instance: Handle,
        param: *const c_void,
    ) -> Handle;
    fn ShowWindow(hwnd: Handle, cmd: i32) -> i32;
    fn SetWindowTextW(hwnd: Handle, text: *const u16) -> i32;
    fn GetDlgItem(hwnd: Handle, id: i32) -> Handle;
    fn GetMessageW(msg: *mut Msg, hwnd: Handle, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn DefWindowProcW(hwnd: Handle, msg: u32, w: usize, l: isize) -> isize;
    fn DestroyWindow(hwnd: Handle) -> i32;
    fn PostQuitMessage(code: i32);
    fn LoadCursorW(instance: Handle, name: *const u16) -> Handle;
}

const WS_POPUP: u32 = 0x8000_0000;
const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const SW_SHOWNOACTIVATE: i32 = 4;
const IDC_ARROW: usize = 32512;
const COLOR_WINDOW: usize = 5;
const WM_CLOSE: u32 = 0x0010;
const WM_KEYDOWN: u32 = 0x0100;
/// Child id 15 is a STATIC control with a readable UIA name. A posted
/// WM_KEYDOWN from desktop_do or from a test renames it: a same-process do
/// retires the pinned id, while an external post leaves the pin stale.
const MUTATION_CONTROL_ID: i32 = 15;
const MUTATED_TEXT: &str = "Static-15-MUTATED";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn wndproc(hwnd: Handle, msg: u32, w: usize, l: isize) -> isize {
    if msg == WM_KEYDOWN {
        let child = GetDlgItem(hwnd, MUTATION_CONTROL_ID);
        if !child.is_null() {
            let text = wide(MUTATED_TEXT);
            SetWindowTextW(child, text.as_ptr());
        }
        return 0;
    }
    if msg == WM_CLOSE {
        DestroyWindow(hwnd);
        PostQuitMessage(0);
        return 0;
    }
    DefWindowProcW(hwnd, msg, w, l)
}

fn main() {
    unsafe {
        SetProcessDpiAwarenessContext((-4isize) as Handle);
    }
    let ambiguous = std::env::args().nth(1).as_deref() == Some("ambiguous");
    let controls: &[Control] = if ambiguous { &AMBIGUOUS } else { &MAIN };
    let class = wide(WINDOW_CLASS);
    let title = wide(&format!("{WINDOW_TITLE_PREFIX}-{}", std::process::id()));
    unsafe {
        let mut wc: WndClassW = std::mem::zeroed();
        wc.wnd_proc = Some(wndproc);
        wc.cursor = LoadCursorW(null_mut(), IDC_ARROW as *const u16);
        wc.background = COLOR_WINDOW as Handle;
        wc.class_name = class.as_ptr();
        if RegisterClassW(&wc) == 0 {
            std::process::exit(3);
        }
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_VISIBLE,
            ORIGIN.0,
            ORIGIN.1,
            WIDTH,
            HEIGHT,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        if hwnd.is_null() {
            std::process::exit(4);
        }
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        for c in controls {
            let cn = wide(c.class);
            let name = wide(c.name);
            let child = CreateWindowExW(
                0,
                cn.as_ptr(),
                name.as_ptr(),
                WS_CHILD | WS_VISIBLE | c.style,
                c.x,
                c.y,
                c.w,
                c.h,
                hwnd,
                (c.id as isize) as Handle,
                null_mut(),
                null_mut(),
            );
            if child.is_null() {
                std::process::exit(5);
            }
            SetWindowTextW(child, name.as_ptr());
        }
        let mut msg: Msg = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
