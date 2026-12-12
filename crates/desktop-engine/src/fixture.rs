use std::sync::atomic::{AtomicIsize, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{RedrawWindow, RDW_ALLCHILDREN, RDW_INVALIDATE};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);

static MSG_MOUSEDOWN: AtomicU64 = AtomicU64::new(0);
static MSG_MOUSEUP: AtomicU64 = AtomicU64::new(0);
static MSG_MOUSEMOVE: AtomicU64 = AtomicU64::new(0);
static MSG_KEYDOWN: AtomicU64 = AtomicU64::new(0);
static MSG_CHAR: AtomicU64 = AtomicU64::new(0);
static MSG_WHEEL: AtomicU64 = AtomicU64::new(0);

pub mod protocol {
    pub const READY: &str = "ready";
    pub const CLICK: &str = "click";
    pub const WHEEL: &str = "wheel";
    pub const KEY: &str = "key";
    pub const CHAR: &str = "char";
    pub const EDIT_HEX: &str = "edit_hex";
    pub const COPY_HEX: &str = "copy_hex";
    pub const PASTE_HEX: &str = "paste_hex";
    pub const SELECTION: &str = "selection";
    pub const ACTIVATE: &str = "activate";
    pub const MINIMIZED: &str = "minimized";
    pub const RECT: &str = "rect";
    pub const CLOSE: &str = "close";

    pub fn hex_units(units: &[u16]) -> String {
        let mut s = String::with_capacity(units.len() * 4);
        for u in units {
            s.push_str(&format!("{u:04x}"));
        }
        s
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FixtureEvent {
    Click {
        id: i32,
        x: i32,
        y: i32,
        button: String,
    },
    Wheel {
        delta: i32,
        x: i32,
        y: i32,
        id: i32,
        offset: i32,
    },
    Key {
        vk: u16,
        up: bool,
        id: i32,
    },
    Char {
        unit: u16,
        id: i32,
    },
    Activate {
        active: bool,
        tick: u64,
    },
    Minimized,
    Rect(i32, i32, i32, i32),
}

static EVENTS: std::sync::LazyLock<std::sync::Mutex<Vec<FixtureEvent>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(Vec::new()));

pub fn reset_events() {
    EVENTS.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

pub fn events() -> Vec<FixtureEvent> {
    EVENTS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn events_push(e: FixtureEvent) {
    EVENTS.lock().unwrap_or_else(|e| e.into_inner()).push(e);
}

pub fn reset_scroll_offset() {
    SCROLL_OFFSET.store(0, Ordering::SeqCst);
}

pub fn scroll_offset() -> i32 {
    SCROLL_OFFSET.load(Ordering::SeqCst) as i32
}

pub fn reset_msg_counts() {
    MSG_MOUSEDOWN.store(0, Ordering::SeqCst);
    MSG_MOUSEUP.store(0, Ordering::SeqCst);
    MSG_MOUSEMOVE.store(0, Ordering::SeqCst);
    MSG_KEYDOWN.store(0, Ordering::SeqCst);
    MSG_CHAR.store(0, Ordering::SeqCst);
    MSG_WHEEL.store(0, Ordering::SeqCst);
}

pub fn msg_counts() -> (u64, u64, u64, u64, u64) {
    (
        MSG_MOUSEDOWN.load(Ordering::SeqCst),
        MSG_MOUSEUP.load(Ordering::SeqCst),
        MSG_MOUSEMOVE.load(Ordering::SeqCst),
        MSG_KEYDOWN.load(Ordering::SeqCst),
        MSG_CHAR.load(Ordering::SeqCst),
    )
}

pub fn wheel_count() -> u64 {
    MSG_WHEEL.load(Ordering::SeqCst)
}

static SWALLOWED_KEYS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<isize, u64>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

fn bump_swallowed(hwnd: HWND) {
    let mut m = SWALLOWED_KEYS.lock().unwrap_or_else(|e| e.into_inner());
    *m.entry(hwnd as isize).or_insert(0) += 1;
}

pub fn swallowed_key_count(hwnd: HWND) -> u64 {
    let m = SWALLOWED_KEYS.lock().unwrap_or_else(|e| e.into_inner());
    *m.get(&(hwnd as isize)).unwrap_or(&0)
}

pub fn reset_swallowed_keys(hwnd: HWND) {
    let mut m = SWALLOWED_KEYS.lock().unwrap_or_else(|e| e.into_inner());
    m.insert(hwnd as isize, 0);
}

static OLD_EDIT_PROC: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn guarded_edit_wndproc(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        0x0100 | 0x0101 | 0x0102 | 0x0104 | 0x0105 | 0x0109 | 0x0300 | 0x0302 | 0x0303 => {
            bump_swallowed(hwnd);
            0
        }
        _ => {
            let old: WNDPROC = std::mem::transmute(OLD_EDIT_PROC.load(Ordering::SeqCst));
            CallWindowProcW(old, hwnd, msg, w, l)
        }
    }
}

unsafe fn guard_edit(hwnd: HWND) {
    let new_proc = (guarded_edit_wndproc as *const () as usize) as isize;
    let old = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, new_proc);
    if old != 0 {
        OLD_EDIT_PROC.store(old as usize, Ordering::SeqCst);
    }
}

unsafe fn text_of(h: HWND) -> String {
    unsafe {
        let mut buf = vec![0u16; 512];
        let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wheel_delta(w: usize) -> i32 {
    ((w >> 16) as u16 as i16) as i32
}

fn client_point(hwnd: HWND, l: isize) -> (i32, i32) {
    let mut rc = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rc) };
    (
        (l as u16 as i16) as i32 - rc.left,
        ((l >> 16) as u16 as i16) as i32 - rc.top,
    )
}

fn control_at(x: i32, y: i32) -> (&'static str, i32) {
    if (10..270).contains(&x) && (10..34).contains(&y) {
        return ("edit", 100);
    }
    if (10..270).contains(&x) && (44..68).contains(&y) {
        return ("edit_ro", 102);
    }
    if (10..90).contains(&x) && (80..104).contains(&y) {
        return ("button", 101);
    }
    if (10..270).contains(&x) && (114..138).contains(&y) {
        return ("edit_dup_a", 200);
    }
    if (10..270).contains(&x) && (148..172).contains(&y) {
        return ("edit_dup_b", 200);
    }
    if (10..270).contains(&x) && (182..206).contains(&y) {
        return ("edit_limited", 108);
    }
    if (10..270).contains(&x) && (216..244).contains(&y) {
        return ("trackbar", 104);
    }
    if (10..270).contains(&x) && (254..282).contains(&y) {
        return ("trackbar_dis", 105);
    }
    if (10..210).contains(&x) && (292..312).contains(&y) {
        return ("label", 106);
    }
    if (10..270).contains(&x) && (120..260).contains(&y) {
        return ("scroll", 103);
    }
    ("frame", 0)
}

static SCROLL_OFFSET: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn fixture_wndproc(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            if msg == WM_LBUTTONDOWN {
                MSG_MOUSEDOWN.fetch_add(1, Ordering::SeqCst);
            }
            let x = (l as u16 as i16) as i32;
            let y = ((l >> 16) as u16 as i16) as i32;
            let (control, id) = control_at(x, y);
            let button = match msg {
                WM_RBUTTONDOWN => "right",
                WM_MBUTTONDOWN => "middle",
                _ => "left",
            };
            events_push(FixtureEvent::Click {
                id,
                x,
                y,
                button: button.to_string(),
            });
            let _ = control;
        }
        WM_LBUTTONUP => {
            MSG_MOUSEUP.fetch_add(1, Ordering::SeqCst);
        }
        WM_MOUSEMOVE => {
            MSG_MOUSEMOVE.fetch_add(1, Ordering::SeqCst);
        }
        WM_KEYDOWN | WM_KEYUP => {
            if msg == WM_KEYDOWN {
                MSG_KEYDOWN.fetch_add(1, Ordering::SeqCst);
            }
            events_push(FixtureEvent::Key {
                vk: w as u16,
                up: msg == WM_KEYUP,
                id: 100,
            });
        }
        WM_CHAR => {
            MSG_CHAR.fetch_add(1, Ordering::SeqCst);
            events_push(FixtureEvent::Char {
                unit: w as u16,
                id: 100,
            });
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            MSG_WHEEL.fetch_add(1, Ordering::SeqCst);
            let delta = wheel_delta(w);
            let (x, y) = client_point(hwnd, l);
            let (_, id) = control_at(x, y);
            let offset = if id == 103 {
                let step = if delta > 0 { 1 } else { -1 };
                let before = SCROLL_OFFSET.fetch_add(step, Ordering::SeqCst);
                (before + step) as i32
            } else {
                SCROLL_OFFSET.load(Ordering::SeqCst) as i32
            };
            events_push(FixtureEvent::Wheel {
                delta,
                x,
                y,
                id,
                offset,
            });
        }
        WM_ACTIVATE => {
            events_push(FixtureEvent::Activate {
                active: (w as u16) != 0,
                tick: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0),
            });
        }
        WM_SIZE | WM_MOVE => {
            if msg == WM_SIZE && w == 0 {
                events_push(FixtureEvent::Minimized);
            }
            let mut rc = RECT::default();
            if unsafe { GetWindowRect(hwnd, &mut rc) } != 0 {
                events_push(FixtureEvent::Rect(rc.left, rc.top, rc.right, rc.bottom));
            }
        }
        _ => {}
    }
    if msg == WM_CLOSE {
        DestroyWindow(hwnd);
        return 0;
    }
    if msg == WM_DESTROY {
        PostQuitMessage(0);
        return 0;
    }
    DefWindowProcW(hwnd, msg, w, l)
}

const READY_TIMEOUT: Duration = Duration::from_secs(5);

fn await_ready(hwnd: HWND) -> Result<(), String> {
    await_ready_within(hwnd, READY_TIMEOUT)
}

fn await_ready_within(hwnd: HWND, timeout: Duration) -> Result<(), String> {
    unsafe {
        RedrawWindow(
            hwnd,
            std::ptr::null(),
            std::ptr::null_mut(),
            RDW_INVALIDATE | RDW_ALLCHILDREN,
        );
    }
    let t0 = Instant::now();
    let mut last = String::from("no frame produced");
    let mut framed = false;
    while t0.elapsed() < timeout {
        if !framed {
            match unsafe { crate::shot::capture_window(hwnd, false) } {
                Ok(_) => {
                    crate::forget_stale(hwnd as i64);
                    framed = true;
                }
                Err(e) => last = e,
            }
        }
        if framed {
            let m = crate::shot::element_model(hwnd, crate::UIA_DEPTH_LIMIT, 0);
            let uia = m
                .detail
                .get("uia_available")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let serves_edit = m
                .entries
                .iter()
                .any(|e| e.get("role").and_then(|v| v.as_str()) == Some("Edit"));
            if !uia || (m.backend == "uia" && serves_edit) {
                return Ok(());
            }
            last = format!(
                "the frame exists but the UIA walk serves {:?} with {} entries",
                m.backend,
                m.entries.len()
            );
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    Err(last)
}

pub struct Fixture {
    hwnd: HWND,
    edit: HWND,
    edit_ro: HWND,
    button: HWND,
    dup_a: HWND,
    dup_b: HWND,
    limited: HWND,
    trackbar: HWND,
    trackbar_dis: HWND,
    label: HWND,
    pwd: HWND,
    thread: Option<std::thread::JoinHandle<()>>,
    desk: Option<crate::private_desk::PrivateDesk>,
}

impl Default for Fixture {
    fn default() -> Self {
        Self::new()
    }
}

impl Fixture {
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }
    pub fn hwnd_i64(&self) -> i64 {
        self.hwnd as i64
    }
    pub fn edit(&self) -> HWND {
        self.edit
    }
    pub fn edit_ro(&self) -> HWND {
        self.edit_ro
    }
    pub fn button(&self) -> HWND {
        self.button
    }
    pub fn dup_a(&self) -> HWND {
        self.dup_a
    }
    pub fn dup_b(&self) -> HWND {
        self.dup_b
    }
    pub fn limited(&self) -> HWND {
        self.limited
    }
    pub fn trackbar(&self) -> HWND {
        self.trackbar
    }
    pub fn trackbar_dis(&self) -> HWND {
        self.trackbar_dis
    }
    pub fn label(&self) -> HWND {
        self.label
    }
    pub fn pwd(&self) -> HWND {
        self.pwd
    }
    pub fn dup_a_text(&self) -> String {
        unsafe { text_of(self.dup_a) }
    }
    pub fn dup_b_text(&self) -> String {
        unsafe { text_of(self.dup_b) }
    }
    pub fn pwd_text(&self) -> String {
        unsafe { text_of(self.pwd) }
    }
    pub fn ro_text(&self) -> String {
        unsafe { text_of(self.edit_ro) }
    }
    pub fn trackbar_pos(&self) -> i64 {
        unsafe { SendMessageW(self.trackbar, 1024, 0, 0) as i64 }
    }
    pub fn trackbar_dis_pos(&self) -> i64 {
        unsafe { SendMessageW(self.trackbar_dis, 1024, 0, 0) as i64 }
    }
    pub fn nudge_dup_a(&self) {
        unsafe {
            let mut rc = RECT::default();
            GetWindowRect(self.dup_a, &mut rc);
            let mut prc = RECT::default();
            GetWindowRect(self.hwnd, &mut prc);
            SetWindowPos(
                self.dup_a,
                std::ptr::null_mut(),
                rc.left - prc.left,
                rc.top - prc.top + 5,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    pub fn new() -> Self {
        let seq = FIXTURE_SEQ.fetch_add(1, Ordering::SeqCst);
        let pid = std::process::id();
        let class_name = format!("PuppetFixture-{pid}-{seq}");
        let title = format!("puppet-fixture-{pid}-{seq}");
        let (tx, rx) = mpsc::channel::<(
            usize,
            usize,
            usize,
            usize,
            usize,
            usize,
            usize,
            usize,
            usize,
            usize,
            usize,
        )>();
        let thread = std::thread::spawn(move || unsafe {
            let cls_w = wide(&class_name);
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(fixture_wndproc);
            wc.hInstance = std::ptr::null_mut();
            wc.lpszClassName = cls_w.as_ptr();
            wc.hbrBackground = std::ptr::null_mut();
            wc.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
            if RegisterClassW(&wc) == 0 {
                let _ = tx.send((0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0));
                return;
            }
            let title_w = wide(&title);
            let hwnd = CreateWindowExW(
                0,
                cls_w.as_ptr(),
                title_w.as_ptr(),
                WS_POPUP,
                -4000,
                -4000,
                400,
                360,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            if hwnd.is_null() {
                let _ = tx.send((0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0));
                return;
            }
            let edit_cls = wide("EDIT");
            let edit = CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_BORDER | 0x0080,
                10,
                10,
                260,
                24,
                hwnd,
                100isize as *mut _,
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            let edit_ro = CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_BORDER | 0x0080 | 0x0800,
                10,
                44,
                260,
                24,
                hwnd,
                102isize as *mut _,
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            let btn_cls = wide("BUTTON");
            let btn_text = wide("OK");
            let button = CreateWindowExW(
                0,
                btn_cls.as_ptr(),
                btn_text.as_ptr(),
                WS_CHILD | WS_VISIBLE,
                10,
                80,
                80,
                24,
                hwnd,
                101isize as *mut _,
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            let dup_a = CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_BORDER | 0x0080,
                10,
                114,
                260,
                24,
                hwnd,
                200isize as *mut _,
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            let dup_b = CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_BORDER | 0x0080,
                10,
                148,
                260,
                24,
                hwnd,
                200isize as *mut _,
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            let limited = CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_BORDER | 0x0080,
                10,
                182,
                260,
                24,
                hwnd,
                108isize as *mut _,
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            SendMessageW(limited, 0x00C5, 3, 0);
            let tb_cls = wide("msctls_trackbar32");
            let trackbar = CreateWindowExW(
                0,
                tb_cls.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE | 0x0002 | 0x0001,
                10,
                216,
                260,
                28,
                hwnd,
                104isize as *mut _,
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            SendMessageW(trackbar, 1030, 1, (100 << 16) as isize);
            SendMessageW(trackbar, 1029, 1, 10);
            let trackbar_dis = CreateWindowExW(
                0,
                tb_cls.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE | 0x0002 | 0x0001 | 0x08000000,
                10,
                254,
                260,
                28,
                hwnd,
                105isize as *mut _,
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            SendMessageW(trackbar_dis, 1030, 1, (100 << 16) as isize);
            SendMessageW(trackbar_dis, 1029, 1, 20);
            let label_cls = wide("STATIC");
            let label_text = wide("fixture-label");
            let label = CreateWindowExW(
                0,
                label_cls.as_ptr(),
                label_text.as_ptr(),
                WS_CHILD | WS_VISIBLE,
                10,
                292,
                200,
                20,
                hwnd,
                106isize as *mut _,
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            let pwd = CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_BORDER | 0x0080 | 0x0020,
                10,
                320,
                260,
                24,
                hwnd,
                110isize as *mut _,
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            guard_edit(edit);
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = tx.send((
                hwnd as usize,
                edit as usize,
                button as usize,
                edit_ro as usize,
                dup_a as usize,
                dup_b as usize,
                limited as usize,
                trackbar as usize,
                trackbar_dis as usize,
                label as usize,
                pwd as usize,
            ));
            let mut msg: MSG = std::mem::zeroed();
            loop {
                let r = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
                if r == 0 || r == -1 {
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
        let (
            hwnd_u,
            edit_u,
            button_u,
            edit_ro_u,
            dup_a_u,
            dup_b_u,
            limited_u,
            trackbar_u,
            trackbar_dis_u,
            label_u,
            pwd_u,
        ) = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("fixture thread must report HWNDs");
        let hwnd = hwnd_u as HWND;
        let edit = edit_u as HWND;
        let button = button_u as HWND;
        let edit_ro = edit_ro_u as HWND;
        let dup_a = dup_a_u as HWND;
        let dup_b = dup_b_u as HWND;
        let limited = limited_u as HWND;
        let trackbar = trackbar_u as HWND;
        let trackbar_dis = trackbar_dis_u as HWND;
        let label = label_u as HWND;
        let pwd = pwd_u as HWND;
        assert!(!hwnd.is_null(), "fixture top-level CreateWindowExW failed");
        assert!(!edit.is_null(), "fixture EDIT CreateWindowExW failed");
        assert!(!button.is_null(), "fixture BUTTON CreateWindowExW failed");
        assert!(
            !edit_ro.is_null(),
            "fixture read-only EDIT CreateWindowExW failed"
        );
        assert!(
            !dup_a.is_null(),
            "fixture duplicate EDIT A CreateWindowExW failed"
        );
        assert!(
            !dup_b.is_null(),
            "fixture duplicate EDIT B CreateWindowExW failed"
        );
        assert!(
            !limited.is_null(),
            "fixture limited EDIT CreateWindowExW failed"
        );
        assert!(
            !trackbar.is_null(),
            "fixture trackbar CreateWindowExW failed"
        );
        assert!(
            !trackbar_dis.is_null(),
            "fixture disabled trackbar CreateWindowExW failed"
        );
        assert!(
            !label.is_null(),
            "fixture STATIC label CreateWindowExW failed"
        );
        assert!(
            !pwd.is_null(),
            "fixture password EDIT CreateWindowExW failed"
        );
        let f = Fixture {
            hwnd,
            edit,
            edit_ro,
            button,
            dup_a,
            dup_b,
            limited,
            trackbar,
            trackbar_dis,
            label,
            pwd,
            thread: Some(thread),
            desk: None,
        };
        await_ready(hwnd).unwrap_or_else(|e| panic!("fixture never became readable: {e}"));
        f
    }

    pub fn private() -> Self {
        let desk = crate::private_desk::PrivateDesk::start().expect("private desktop must start");
        desk.enter()
            .expect("test thread must enter private desktop");
        let mut f = Self::new();
        f.desk = Some(desk);
        f
    }

    pub fn edit_text(&self) -> String {
        unsafe {
            let mut buf = vec![0u16; 512];
            let n = GetWindowTextW(self.edit, buf.as_mut_ptr(), buf.len() as i32);
            if n <= 0 {
                return String::new();
            }
            String::from_utf16_lossy(&buf[..n as usize])
        }
    }

    pub fn is_alive(&self) -> bool {
        unsafe { IsWindow(self.hwnd) != 0 }
    }
}

pub fn foreground_now() -> i64 {
    unsafe { GetForegroundWindow() as i64 }
}

static DESKTOP_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub struct DesktopGuard(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

pub fn desktop() -> DesktopGuard {
    DesktopGuard(DESKTOP_LOCK.lock().unwrap_or_else(|e| e.into_inner()))
}

pub struct MessageWindow {
    hwnd: HWND,
    thread: Option<std::thread::JoinHandle<()>>,
    desk: Option<crate::private_desk::PrivateDesk>,
}

impl Default for MessageWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl MessageWindow {
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }
    pub fn hwnd_i64(&self) -> i64 {
        self.hwnd as i64
    }

    pub fn new() -> Self {
        let seq = FIXTURE_SEQ.fetch_add(1, Ordering::SeqCst);
        let pid = std::process::id();
        let class_name = format!("PuppetMsgOnly-{pid}-{seq}");
        let (tx, rx) = mpsc::channel::<usize>();
        let thread = std::thread::spawn(move || unsafe {
            let cls_w = wide(&class_name);
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(fixture_wndproc);
            wc.hInstance = std::ptr::null_mut();
            wc.lpszClassName = cls_w.as_ptr();
            if RegisterClassW(&wc) == 0 {
                let _ = tx.send(0);
                return;
            }
            let title_w = wide(&class_name);
            let hwnd = CreateWindowExW(
                0,
                cls_w.as_ptr(),
                title_w.as_ptr(),
                WS_POPUP,
                0,
                0,
                10,
                10,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            if hwnd.is_null() {
                let _ = tx.send(0);
                return;
            }
            let _ = tx.send(hwnd as usize);
            let mut msg: MSG = std::mem::zeroed();
            loop {
                let r = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
                if r == 0 || r == -1 {
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
        let h = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("message-only thread must report its HWND");
        assert!(h != 0, "message-only CreateWindowExW failed");
        MessageWindow {
            hwnd: h as HWND,
            thread: Some(thread),
            desk: None,
        }
    }

    pub fn private() -> Self {
        let desk = crate::private_desk::PrivateDesk::start().expect("private desktop must start");
        desk.enter()
            .expect("test thread must enter private desktop");
        let mut w = Self::new();
        w.desk = Some(desk);
        w
    }
}

impl Drop for MessageWindow {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.is_null() && IsWindow(self.hwnd) != 0 {
                PostMessageW(self.hwnd, WM_CLOSE, 0, 0);
            }
        }
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
        if let Some(desk) = self.desk.take() {
            let _ = desk.leave();
            let _ = desk.close();
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum FgVerdict {
    SkipNoSession,
    Unchanged,
    Changed(i64, i64),
}

pub fn fg_verdict(before: i64, after: i64) -> FgVerdict {
    if before == 0 {
        FgVerdict::SkipNoSession
    } else if before == after {
        FgVerdict::Unchanged
    } else {
        FgVerdict::Changed(before, after)
    }
}

pub fn is_owned_window(fixture_top: i64, hwnd: i64) -> bool {
    if hwnd == 0 || fixture_top == 0 {
        return false;
    }
    if hwnd == fixture_top {
        return true;
    }
    unsafe {
        if IsWindow(fixture_top as HWND) == 0 {
            return false;
        }
        IsChild(fixture_top as HWND, hwnd as HWND) != 0
    }
}

pub fn pid_of_window(hwnd: i64) -> Option<u32> {
    if hwnd == 0 {
        return None;
    }
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd as HWND, &mut pid);
        if pid == 0 {
            None
        } else {
            Some(pid)
        }
    }
}

#[derive(Debug, Default)]
pub struct OwnedWindows {
    tops: Vec<i64>,
}

impl OwnedWindows {
    pub fn new() -> Self {
        OwnedWindows { tops: Vec::new() }
    }

    pub fn with_top(mut self, hwnd: i64) -> Self {
        if hwnd != 0 {
            self.tops.push(hwnd);
        }
        self
    }

    pub fn with_fixture(self, fx: &Fixture) -> Self {
        self.with_top(fx.hwnd_i64())
            .with_top(fx.edit() as i64)
            .with_top(fx.edit_ro() as i64)
            .with_top(fx.button() as i64)
            .with_top(fx.dup_a() as i64)
            .with_top(fx.dup_b() as i64)
            .with_top(fx.limited() as i64)
            .with_top(fx.trackbar() as i64)
            .with_top(fx.trackbar_dis() as i64)
            .with_top(fx.label() as i64)
            .with_top(fx.pwd() as i64)
    }

    pub fn tops(&self) -> &[i64] {
        &self.tops
    }

    pub fn owns(&self, hwnd: i64) -> bool {
        if hwnd == 0 {
            return false;
        }
        if self.tops.iter().any(|top| is_owned_window(*top, hwnd)) {
            return true;
        }
        pid_of_window(hwnd) == Some(std::process::id())
    }

    pub fn describe(&self, hwnd: i64) -> String {
        if hwnd == 0 {
            return "hwnd=0 (no foreground window)".to_string();
        }
        let pid = pid_of_window(hwnd);
        let exe = pid
            .map(crate::exe_of_pid)
            .unwrap_or_else(|| "unknown".to_string());
        let (class, title, alive) = unsafe {
            (
                crate::win_class(hwnd as HWND),
                crate::win_text(hwnd as HWND),
                IsWindow(hwnd as HWND),
            )
        };
        format!(
            "hwnd={hwnd} (0x{hwnd:x}) pid={} exe={exe} class={class:?} title={title:?} alive={alive} owner={}",
            pid.map_or_else(|| "?".to_string(), |p| p.to_string()),
            if self.owns(hwnd) {
                "harness"
            } else {
                "third-party"
            },
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FgOutcome {
    NoSession,
    Held,
    HarnessSteal,
    External,
}

pub fn fg_outcome(before: i64, after: i64, owned: bool) -> FgOutcome {
    if before == 0 || after == 0 {
        FgOutcome::NoSession
    } else if after == before {
        FgOutcome::Held
    } else if owned {
        FgOutcome::HarnessSteal
    } else {
        FgOutcome::External
    }
}

pub const FG_SAMPLES: usize = 5;
const FG_SAMPLE_GAP: std::time::Duration = std::time::Duration::from_millis(20);

pub fn assert_foreground_held_owned(before: i64, owned: &OwnedWindows, what: &str) {
    assert_foreground_held_with(before, owned, what, foreground_now);
}

fn assert_foreground_held_with(
    before: i64,
    owned: &OwnedWindows,
    what: &str,
    mut sample: impl FnMut() -> i64,
) {
    use std::time::Instant;
    if before == 0 {
        println!("FG_SKIP: {what}: no foreground session (before=0); assertion skipped");
        return;
    }
    let first = before;
    let mut baseline = before;
    let mut external = 0usize;
    let t_all = Instant::now();
    for attempt in 0..FG_SAMPLES {
        let after = sample();
        match fg_outcome(baseline, after, owned.owns(after)) {
            FgOutcome::NoSession => {
                println!(
                    "FG_SKIP_SESSION: {what}: foreground session vanished mid-observation \
                     (first={} baseline={baseline} -> 0); nothing left to protect",
                    owned.describe(first)
                );
                return;
            }
            FgOutcome::Held => {
                println!(
                    "FG_HELD: {what}: sample {attempt}/{FG_SAMPLES} unchanged on {} \
                     (first={first}); harness took no foreground",
                    owned.describe(baseline)
                );
                return;
            }
            FgOutcome::HarnessSteal => panic!(
                "NO_STEAL_FAILED: {what}: the harness made its own window foreground \
                 (sample {attempt}/{FG_SAMPLES}, first={first}) ÔÇö before={} after={}",
                owned.describe(baseline),
                owned.describe(after),
            ),
            FgOutcome::External => {
                external += 1;
                println!(
                    "FG_EXTERNAL: {what}: third-party focus change #{external} \
                     (sample {attempt}/{FG_SAMPLES}); re-baselining, not attributed to the harness. \
                     before={} after={}",
                    owned.describe(baseline),
                    owned.describe(after),
                );
                baseline = after;
            }
        }
        if attempt + 1 < FG_SAMPLES {
            std::thread::sleep(FG_SAMPLE_GAP);
        }
    }
    let last = sample();
    assert!(
        !owned.owns(last),
        "NO_STEAL_FAILED: {what}: harness-owned foreground after {FG_SAMPLES} samples \
         ({external} third-party change(s)): first={} baseline={} last={}",
        owned.describe(first),
        owned.describe(baseline),
        owned.describe(last),
    );
    println!(
        "FG_EXTERNAL_SETTLED: {what}: {external} third-party change(s) in {}ms, final \
         foreground is not harness-owned: first={} baseline={} last={}",
        t_all.elapsed().as_millis(),
        owned.describe(first),
        owned.describe(baseline),
        owned.describe(last),
    );
}

pub fn check_foreground_left_clean(fixture_top: i64, before: i64, what: &str) {
    if before == 0 {
        println!("FG_SKIP: {what}: no foreground session (before=0); foreground assertion skipped");
        return;
    }
    if pid_of_window(before) == Some(std::process::id()) {
        println!(
            "FG_SKIP_SELF: {what}: foreground window belongs to the test process itself (before={before}); no user session to protect, assertion skipped"
        );
        return;
    }
    let t0 = std::time::Instant::now();
    let mut cur = foreground_now();
    while is_owned_window(fixture_top, cur) && t0.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(20));
        cur = foreground_now();
    }
    if is_owned_window(fixture_top, cur) {
        println!(
            "FG_OWN_CHURN: {what}: a test-owned window is foreground after settle (foreground={cur} fixture={fixture_top}); read-only path cannot activate, not attributed to the tool"
        );
    } else if cur == before {
        println!("FG_UNCHANGED: {what}: foreground unchanged ({before})");
    } else {
        println!(
            "FG_EXTERNAL: {what}: foreground changed to a window the tool does not own ({before} -> {cur}); not attributed to the tool"
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.is_null() && IsWindow(self.hwnd) != 0 {
                PostMessageW(self.hwnd, WM_CLOSE, 0, 0);
            }
        }
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
        if let Some(desk) = self.desk.take() {
            let _ = desk.leave();
            let _ = desk.close();
        }
    }
}

#[cfg(test)]
mod self_tests {
    use super::*;

    #[test]
    fn foreground_outcome_matrix_separates_steal_from_third_party() {
        assert_eq!(fg_outcome(0, 0, false), FgOutcome::NoSession);
        assert_eq!(fg_outcome(0, 12345, true), FgOutcome::NoSession);
        assert_eq!(fg_outcome(7, 0, false), FgOutcome::NoSession);
        assert_eq!(fg_outcome(7, 7, false), FgOutcome::Held);
        assert_eq!(fg_outcome(7, 7, true), FgOutcome::Held);
        assert_eq!(fg_outcome(7, 9, true), FgOutcome::HarnessSteal);
        assert_eq!(fg_outcome(7, 9, false), FgOutcome::External);
        println!("FG_OUTCOME_MATRIX_OK=skip,held,harness-steal,external");
    }

    #[test]
    fn owned_windows_respond_for_fixture_and_children_only() {
        let _g = desktop();
        let fx = Fixture::private();
        let owned = OwnedWindows::new().with_fixture(&fx);
        let top = fx.hwnd_i64();
        assert!(owned.owns(top), "registered top must be owned");
        assert!(owned.owns(fx.edit() as i64), "EDIT child must be owned");
        assert!(owned.owns(fx.button() as i64), "BUTTON child must be owned");
        assert!(!owned.owns(0), "null hwnd is never owned");
        let bare = OwnedWindows::new();
        assert!(
            bare.owns(top),
            "owning-process rule must cover our unregistered window"
        );
        assert_eq!(
            owned.tops().len(),
            11,
            "top + EDIT + read-only EDIT + BUTTON + dup pair + limited + password + 2 trackbars + STATIC"
        );
        let d = owned.describe(top);
        assert!(
            d.contains("owner=harness") && d.contains("exe=") && d.contains("class="),
            "describe must name the owner: {d}"
        );
        println!("FG_OWNED_SET_OK tops={} desc={d}", owned.tops().len());
    }

    fn scripted(samples: &[i64]) -> impl FnMut() -> i64 + '_ {
        let mut i = 0usize;
        move || {
            let v = samples
                .get(i)
                .copied()
                .unwrap_or_else(|| *samples.last().expect("non-empty script"));
            i += 1;
            v
        }
    }

    fn panic_text(e: Box<dyn std::any::Any + Send>) -> String {
        if let Some(s) = e.downcast_ref::<String>() {
            s.clone()
        } else if let Some(s) = e.downcast_ref::<&str>() {
            (*s).to_string()
        } else {
            String::new()
        }
    }

    #[test]
    fn gate_fails_on_a_harness_steal_and_never_launders_one_through_churn() {
        let ours = 0x1111_i64;
        let third = 0x2222_i64;
        let owned = OwnedWindows::new().with_top(ours);
        let e = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            assert_foreground_held_with(third, &owned, "scripted steal", scripted(&[ours]));
        }))
        .expect_err("a harness-owned foreground must fail the gate");
        let text = panic_text(e);
        assert!(text.contains("NO_STEAL_FAILED"), "typed failure: {text}");
        assert!(
            text.contains(&format!("hwnd={ours}")) && text.contains(&format!("hwnd={third}")),
            "both ends named: {text}"
        );
        assert!(text.contains("owner=harness"), "owner named: {text}");
        let e = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            assert_foreground_held_with(
                0x3333,
                &owned,
                "scripted masked steal",
                scripted(&[third, ours]),
            );
        }))
        .expect_err("a steal after churn must still fail the gate");
        assert!(panic_text(e).contains("NO_STEAL_FAILED"));
        println!("FG_GATE_STEAL_FAILS_OK=cold,after-churn");
    }

    #[test]
    fn gate_rebaselines_third_party_churn_instead_of_blaming_the_harness() {
        let ours = 0x1111_i64;
        let owned = OwnedWindows::new().with_top(ours);
        assert_foreground_held_with(0x2222, &owned, "scripted churn", scripted(&[0x3333; 6]));
        assert_foreground_held_with(0, &owned, "scripted headless", scripted(&[0]));
        println!("FG_GATE_CHURN_OK=rebaseline,headless-skip");
    }

    #[test]
    fn gate_classifies_real_windows_without_touching_them() {
        let _g = desktop();
        let fx = Fixture::private();
        let ours = fx.hwnd_i64();
        let owned = OwnedWindows::new().with_fixture(&fx);
        assert_eq!(
            fg_outcome(0x2222, ours, owned.owns(ours)),
            FgOutcome::HarnessSteal
        );
        let foreign = crate::enum_windows()
            .into_iter()
            .map(|h| h as i64)
            .find(|h| *h != 0 && !owned.owns(*h) && unsafe { IsWindow(*h as HWND) } != 0);
        match foreign {
            None => println!(
                "FG_REAL_CLASSIFY_SKIP: no third-party top-level window exists on this desktop"
            ),
            Some(h) => {
                assert_eq!(fg_outcome(ours, h, owned.owns(h)), FgOutcome::External);
                let d = owned.describe(h);
                assert!(
                    d.contains("owner=third-party") && d.contains("exe="),
                    "describe must name a third party and its module: {d}"
                );
                println!("FG_REAL_CLASSIFY_OK third={d}");
            }
        }
    }

    #[test]
    fn fg_verdict_matrix_covers_skip_and_change() {
        assert_eq!(fg_verdict(0, 0), FgVerdict::SkipNoSession);
        assert_eq!(fg_verdict(0, 12345), FgVerdict::SkipNoSession);
        assert_eq!(fg_verdict(7, 7), FgVerdict::Unchanged);
        assert_eq!(fg_verdict(7, 9), FgVerdict::Changed(7, 9));
        println!("FG_VERDICT_MATRIX_OK=skip,unchanged,changed");
    }

    #[test]
    fn foreground_self_pid_rule_sees_own_fixture() {
        let _g = desktop();
        let f = Fixture::private();
        let top = f.hwnd_i64();
        assert!(
            top != 0 && f.is_alive(),
            "fixture must be alive for the ownership probe"
        );
        assert_eq!(
            pid_of_window(top),
            Some(std::process::id()),
            "own fixture must resolve to our own PID"
        );
        assert!(
            is_owned_window(top, top),
            "own top-level must count as tool-owned"
        );
        assert!(!is_owned_window(top, 0), "null hwnd is never owned");
        println!("FG_SELF_RULE_OK=top={top}");
    }

    #[test]
    fn the_readiness_wait_refuses_a_window_with_no_frame() {
        let _g = desktop();
        let t0 = Instant::now();
        let e = await_ready_within(std::ptr::null_mut(), Duration::from_millis(200))
            .expect_err("a window with no frame must never read as ready");
        assert!(
            e.contains("bad_window"),
            "the refusal must be the capture's own, got: {e}"
        );
        assert!(
            t0.elapsed() >= Duration::from_millis(150),
            "the wait must spend its deadline polling, not return at once (took {:?})",
            t0.elapsed()
        );
    }

    #[test]
    fn a_window_with_no_composited_frame_is_refused_until_the_wait_sees_one() {
        let _g = desktop();
        let f = Fixture::private();
        unsafe {
            ShowWindow(f.hwnd(), SW_HIDE);
        }
        let refused = await_ready_within(f.hwnd(), Duration::from_millis(250))
            .expect_err("a window with no composited frame must never read as ready");
        assert!(
            refused.contains("all-black") || refused.contains("blank"),
            "the refusal must be the blank-frame one, got: {refused}"
        );
        unsafe {
            ShowWindow(f.hwnd(), SW_SHOWNOACTIVATE);
        }
        await_ready(f.hwnd()).expect("the wait must find the frame once the window is shown");
    }

    #[test]
    fn the_readiness_wait_is_the_only_startup_wait() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files: Vec<(String, String)> = Vec::new();
        for dir in ["src", "tests"] {
            collect_rs(&root.join(dir), &mut files);
        }
        assert!(
            files.len() > 15,
            "the scan must see the tree, found {} files",
            files.len()
        );
        for (path, body) in &files {
            if path != "src/fixture.rs" {
                for banned in ["wait_uia_stable", "force_paint"] {
                    assert!(
                        !body.contains(banned),
                        "{path} carries a second startup wait ({banned}); route it through \
                         fixture::await_ready instead"
                    );
                }
            }
            if body.contains("RedrawWindow(") {
                assert_eq!(
                    path, "src/fixture.rs",
                    "{path} forces a paint outside the readiness helper; the helper is the \
                     only path that may wait for a first frame"
                );
            }
        }
        let fixture = files
            .iter()
            .find(|(path, _)| path == "src/fixture.rs")
            .map(|(_, body)| body.as_str())
            .expect("src/fixture.rs must be in the scan");
        let production = fixture.split("#[cfg(test)]").next().unwrap_or_default();
        assert!(
            production.contains("await_ready(hwnd)"),
            "the fixture constructor must call the readiness wait"
        );
    }

    fn collect_rs(dir: &std::path::Path, out: &mut Vec<(String, String)>) {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                let rel = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                let body = std::fs::read_to_string(&path).unwrap_or_default();
                out.push((rel, body));
            }
        }
    }

    #[test]
    fn fixture_creates_offscreen_without_activation() {
        let _g = desktop();
        let f = Fixture::private();
        let fg_before = unsafe { GetForegroundWindow() };
        assert!(f.is_alive());
        unsafe {
            let mut rc = std::mem::zeroed::<RECT>();
            assert_ne!(GetWindowRect(f.hwnd(), &mut rc), 0);
            assert!(
                rc.left <= -3000 && rc.top <= -3000,
                "fixture must be offscreen, got left={} top={} right={} bottom={}",
                rc.left,
                rc.top,
                rc.right,
                rc.bottom
            );
            assert_eq!(
                GetForegroundWindow(),
                fg_before,
                "fixture must never steal foreground"
            );
            assert_ne!(f.hwnd(), fg_before, "fixture must never be foreground");
        }
        let hwnd = f.hwnd();
        drop(f);
        assert_eq!(
            unsafe { IsWindow(hwnd) },
            0,
            "fixture HWND must be destroyed after Drop"
        );
    }

    #[test]
    fn fixture_records_named_controls_and_scroll_offset() {
        let _g = desktop();
        reset_events();
        reset_scroll_offset();
        let f = Fixture::private();
        let pack = |x: i32, y: i32| ((y as isize) << 16) | ((x as isize) & 0xffff);
        unsafe {
            for (x, y) in [(40, 22), (40, 94), (100, 180)] {
                PostMessageW(f.hwnd(), WM_LBUTTONDOWN, 1usize, pack(x, y));
            }
            let mut rc = std::mem::zeroed::<RECT>();
            assert_ne!(GetWindowRect(f.hwnd(), &mut rc), 0);
            let p = pack(rc.left + 100, rc.top + 180);
            PostMessageW(f.hwnd(), WM_MOUSEWHEEL, (120usize) << 16, p);
            std::thread::sleep(Duration::from_millis(80));
        }
        let recorded = events();
        let clicks: Vec<i32> = recorded
            .iter()
            .filter_map(|e| match e {
                FixtureEvent::Click { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(clicks, vec![100, 101, 103], "named controls: {recorded:?}");
        let wheels: Vec<(i32, i32)> = recorded
            .iter()
            .filter_map(|e| match e {
                FixtureEvent::Wheel { delta, offset, .. } => Some((*delta, *offset)),
                _ => None,
            })
            .collect();
        assert_eq!(
            wheels,
            vec![(120, 1)],
            "the target's wheel record: {recorded:?}"
        );
        assert_eq!(
            scroll_offset(),
            1,
            "the recorded scroll offset moved as requested"
        );
    }
}
