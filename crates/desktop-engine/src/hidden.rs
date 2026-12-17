use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows_sys::core::{BOOL, PWSTR};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, HWND, LPARAM, RECT, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, EnumDesktopWindows, GetThreadDesktop, OpenDesktopW,
    SetThreadDesktop, DESKTOP_READOBJECTS, HDESK,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetCurrentThreadId, OpenProcess, TerminateProcess, WaitForSingleObject,
    EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION, PROCESS_TERMINATE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetGUIThreadInfo, GetWindow, GetWindowRect, GetWindowThreadProcessId,
    IsChild, IsWindow, IsWindowVisible, PostMessageW, SendMessageTimeoutW, GUITHREADINFO, GW_OWNER,
    SMTO_ABORTIFHUNG, WM_CLOSE, WM_GETTEXT, WM_SETTEXT,
};

use crate::cap::{encode_png, Img};

const DESKTOP_ALL_ACCESS: u32 = 0x000F_01FF;
const SETUP_TIMEOUT_MS: u64 = 8000;
const TITLE_STEM_TIMEOUT_MS: u64 = 1000;
const TEARDOWN_TIMEOUT_MS: u32 = 3000;

/// C118/C119: measured hidden-desktop op-latency EMAs (ms) per recv
/// family: 0=cover handoff, 1=ready, 2=ack. Derived budgets follow
/// 4x EMA banded around the legacy values; polls follow EMA/20.
static HIDDEN_EMA_MS: [std::sync::atomic::AtomicU64; 3] = [
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
];

fn note_hidden_ms(slot: usize, ms: u64) {
    use std::sync::atomic::Ordering::Relaxed;
    let prev = HIDDEN_EMA_MS[slot].load(Relaxed);
    let next = if prev == 0 {
        ms
    } else {
        (prev * 7 + ms.max(1)) / 8
    };
    HIDDEN_EMA_MS[slot].store(next, Relaxed);
}

fn hidden_ema(slot: usize) -> u64 {
    HIDDEN_EMA_MS[slot].load(std::sync::atomic::Ordering::Relaxed)
}

fn derived_family_ms(slot: usize, legacy: u64, lo: u64, hi: u64) -> u64 {
    let ema = hidden_ema(slot);
    if ema == 0 {
        legacy
    } else {
        (ema * 4 + 1000).clamp(lo, hi)
    }
}

pub fn setup_timeout_ms() -> u64 {
    derived_family_ms(1, SETUP_TIMEOUT_MS, 2000, 120_000)
}

pub fn title_stem_timeout_ms() -> u64 {
    let ema = hidden_ema(1);
    if ema == 0 {
        TITLE_STEM_TIMEOUT_MS
    } else {
        (ema * 2 + 250).clamp(250, 10_000)
    }
}

pub fn teardown_timeout_ms() -> u32 {
    derived_family_ms(2, TEARDOWN_TIMEOUT_MS as u64, 1000, 60_000) as u32
}

pub fn derived_cover_timeout() -> Duration {
    Duration::from_millis(derived_family_ms(0, 5000, 2000, 60_000))
}

pub fn derived_ready_timeout() -> Duration {
    Duration::from_millis(derived_family_ms(1, 20_000, 5000, 180_000))
}

pub fn derived_ack_timeout() -> Duration {
    Duration::from_millis(derived_family_ms(2, 5000, 2000, 60_000))
}

pub fn derived_hidden_poll_ms() -> u64 {
    let ema = hidden_ema(1);
    if ema == 0 {
        50
    } else {
        (ema / 20).clamp(5, 100)
    }
}

fn timed_recv<T>(
    rx: &mpsc::Receiver<T>,
    dur: Duration,
    slot: usize,
) -> Result<T, mpsc::RecvTimeoutError> {
    let t0 = Instant::now();
    let r = rx.recv_timeout(dur);
    if r.is_ok() {
        note_hidden_ms(slot, t0.elapsed().as_millis() as u64);
    }
    r
}

fn unique_desktop_name() -> String {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tid_dbg = format!("{:?}", std::thread::current().id());
    let tid_digits: String = tid_dbg
        .bytes()
        .filter(|b| b.is_ascii_digit())
        .map(|b| b as char)
        .collect();
    let stack_entropy = &nanos as *const _ as usize;
    format!("puppet_hidden_{pid}_{nanos}_{tid_digits}_{stack_entropy:x}")
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

mod job {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use windows_sys::Win32::Foundation::{GetLastError, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, IsProcessInJob, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        DeleteProcThreadAttributeList, InitializeProcThreadAttributeList,
        UpdateProcThreadAttribute, LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
        STARTUPINFOEXW, STARTUPINFOW,
    };

    pub(super) struct Cover(OwnedHandle);

    impl Cover {
        pub(super) fn arm() -> Result<Cover, String> {
            unsafe {
                let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if raw.is_null() {
                    return Err(format!(
                        "CreateJobObjectW failed (GetLastError={})",
                        GetLastError()
                    ));
                }
                let cover = Cover(OwnedHandle::from_raw_handle(raw as RawHandle));
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    raw,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const std::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok == 0 {
                    return Err(format!(
                        "SetInformationJobObject(KILL_ON_JOB_CLOSE) failed (GetLastError={})",
                        GetLastError()
                    ));
                }
                Ok(cover)
            }
        }

        pub(super) fn raw(&self) -> HANDLE {
            self.0.as_raw_handle() as HANDLE
        }
    }

    pub(super) struct StartInfo {
        si: STARTUPINFOEXW,
        _attrs: Vec<usize>,
        _jobs: Box<[HANDLE; 1]>,
    }

    impl StartInfo {
        pub(super) fn new(
            job: HANDLE,
            desktop: windows_sys::core::PWSTR,
        ) -> Result<StartInfo, String> {
            unsafe {
                let mut size: usize = 0;
                InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
                if size == 0 {
                    return Err(format!(
                        "InitializeProcThreadAttributeList(size query) failed (GetLastError={})",
                        GetLastError()
                    ));
                }
                let words = size.div_ceil(std::mem::size_of::<usize>());
                let mut attrs = vec![0usize; words];
                let list = attrs.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
                if InitializeProcThreadAttributeList(list, 1, 0, &mut size) == 0 {
                    return Err(format!(
                        "InitializeProcThreadAttributeList failed (GetLastError={})",
                        GetLastError()
                    ));
                }
                let handles: Box<[HANDLE; 1]> = Box::new([job]);
                let ok = UpdateProcThreadAttribute(
                    list,
                    0,
                    PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                    handles.as_ptr() as *const std::ffi::c_void,
                    std::mem::size_of::<HANDLE>(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                );
                if ok == 0 {
                    DeleteProcThreadAttributeList(list);
                    return Err(format!(
                        "UpdateProcThreadAttribute(job list) failed (GetLastError={}); this \
                         Windows build cannot create a process inside a job",
                        GetLastError()
                    ));
                }
                let mut si: STARTUPINFOEXW = std::mem::zeroed();
                si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
                si.StartupInfo.lpDesktop = desktop;
                si.lpAttributeList = list;
                Ok(StartInfo {
                    si,
                    _attrs: attrs,
                    _jobs: handles,
                })
            }
        }

        pub(super) fn startup(&self) -> &STARTUPINFOW {
            &self.si.StartupInfo
        }
    }

    impl Drop for StartInfo {
        fn drop(&mut self) {
            unsafe { DeleteProcThreadAttributeList(self.si.lpAttributeList) };
        }
    }

    pub(super) fn contains(job: HANDLE, process: HANDLE) -> Result<bool, String> {
        let mut in_job: i32 = 0;
        if unsafe { IsProcessInJob(process, job, &mut in_job) } == 0 {
            return Err(format!("IsProcessInJob failed (GetLastError={})", unsafe {
                GetLastError()
            }));
        }
        Ok(in_job != 0)
    }
}

pub struct Ready {
    pub created: bool,
    pub set_desktop: bool,
    pub pid: Option<u32>,
    pub hwnd: Option<i64>,
    pub hwnd_class: String,
    pub hwnd_title: String,
    pub hwnd_pid: u32,
    pub on_desktop: bool,
    pub desktop_name: String,
    pub error: Option<String>,
}

pub struct Capture {
    pub ok: bool,
    pub flags: u32,
    pub w: i32,
    pub h: i32,
    pub min: u8,
    pub max: u8,
    pub png: Option<Vec<u8>>,
    pub error: Option<String>,
}

pub struct Done {
    pub alive: bool,
    pub text: Option<String>,
    pub capture: Option<Capture>,
    pub pre_drive_text: Option<String>,
    pub post_revert_text: Option<String>,
    pub reverted: bool,
    pub close_posted: bool,
    pub process_exited: bool,
    pub desktop_empty: bool,
    pub terminated: bool,
    pub restored_desktop: bool,
    pub closed_desktop: bool,
    pub open_after_close_null: bool,
    pub teardown_proven: bool,
    pub error: Option<String>,
}

pub struct Hidden {
    pub ready: Ready,
    pub hard_kill_cover: bool,
    job: Option<job::Cover>,
    tx_go: mpsc::Sender<()>,
    rx_done: mpsc::Receiver<Done>,
    join: Option<JoinHandle<()>>,
}

impl Hidden {
    pub fn teardown(mut self) -> Done {
        let _ = self.tx_go.send(());
        let limit = crate::deadline::limit(crate::deadline::Family::Capture);
        let done = match self.rx_done.recv_timeout(limit) {
            Ok(d) => d,
            Err(mpsc::RecvTimeoutError::Disconnected) => Done {
                alive: false,
                text: None,
                capture: None,
                pre_drive_text: None,
                post_revert_text: None,
                reverted: false,
                close_posted: false,
                process_exited: false,
                desktop_empty: false,
                terminated: false,
                restored_desktop: false,
                closed_desktop: false,
                open_after_close_null: false,
                teardown_proven: false,
                error: Some(
                    "the hidden launch ended during setup, so there was no capture and no \
                     teardown to report; see the setup error for the reason"
                        .to_string(),
                ),
            },
            Err(mpsc::RecvTimeoutError::Timeout) => Done {
                alive: false,
                text: None,
                capture: None,
                pre_drive_text: None,
                post_revert_text: None,
                reverted: false,
                close_posted: false,
                process_exited: false,
                desktop_empty: false,
                terminated: false,
                restored_desktop: false,
                closed_desktop: false,
                open_after_close_null: false,
                teardown_proven: false,
                error: Some(crate::deadline::timeout_text(
                    crate::deadline::Family::Capture,
                    "hidden_desktop_capture",
                    limit,
                )),
            },
        };
        if done.teardown_proven {
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
        } else {
            let _ = self.join.take();
        }
        drop(self.job.take());
        done
    }
}

pub fn program_from_background(s: &str) -> Result<String, String> {
    let t = s.trim();
    if t.is_empty() {
        return Err(
            "bad_window: desktop=\"hidden\" needs background to name the program to launch (e.g. exe:notepad.exe)"
                .to_string(),
        );
    }
    let lower = t.to_lowercase();
    for p in ["hwnd:", "pid:", "title:", "class:"] {
        if lower.starts_with(p) {
            return Err(format!(
                "bad_window: desktop=\"hidden\" cannot launch from a window selector \"{t}\"; name the program (exe:notepad.exe or a path)"
            ));
        }
    }
    let prog = if lower.starts_with("exe:") {
        &t[4..]
    } else {
        t
    };
    let prog = prog.trim().trim_matches('"').trim();
    if prog.is_empty() {
        return Err(
            "bad_window: desktop=\"hidden\" needs background to name the program to launch (e.g. exe:notepad.exe)"
                .to_string(),
        );
    }
    Ok(prog.to_string())
}

fn quote_cmd_arg(s: &str) -> String {
    if !s.is_empty()
        && !s
            .bytes()
            .any(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'"'))
    {
        return s.to_string();
    }
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    let mut backslashes = 0usize;
    for c in s.chars() {
        if c == '\\' {
            backslashes += 1;
            continue;
        }
        if c == '"' {
            o.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
        } else {
            o.extend(std::iter::repeat_n('\\', backslashes));
        }
        backslashes = 0;
        o.push(c);
    }
    o.extend(std::iter::repeat_n('\\', backslashes * 2));
    o.push('"');
    o
}

fn build_command_line(program: &str, args: &[String]) -> Vec<u16> {
    let mut cmd = format!("\"{program}\"");
    for a in args {
        cmd.push(' ');
        cmd.push_str(&quote_cmd_arg(a));
    }
    cmd.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn spawn(program: &str, args: &[String]) -> Hidden {
    let (tx_ready, rx_ready) = mpsc::channel::<Ready>();
    let (tx_go, rx_go) = mpsc::channel::<()>();
    let (tx_done, rx_done) = mpsc::channel::<Done>();
    let (tx_cover, rx_cover) = mpsc::channel::<job::Cover>();
    let (tx_ack, rx_ack) = mpsc::channel::<()>();
    let name = unique_desktop_name();
    let prog = program.to_string();
    let argv: Vec<String> = args.to_vec();
    let nm = name.clone();
    let join = std::thread::spawn(move || {
        owner(prog, argv, nm, tx_ready, tx_cover, rx_ack, rx_go, tx_done)
    });
    let job = match timed_recv(&rx_cover, derived_cover_timeout(), 0) {
        Ok(c) => {
            let _ = tx_ack.send(());
            Some(c)
        }
        Err(_) => None,
    };
    let ready = match timed_recv(&rx_ready, derived_ready_timeout(), 1) {
        Ok(r) => r,
        Err(_) => Ready {
            created: false,
            set_desktop: false,
            pid: None,
            hwnd: None,
            hwnd_class: String::new(),
            hwnd_title: String::new(),
            hwnd_pid: 0,
            on_desktop: false,
            desktop_name: name,
            error: Some("hidden-desktop setup timed out after 15s".to_string()),
        },
    };
    let hard_kill_cover = job.is_some() && ready.created;
    Hidden {
        ready,
        hard_kill_cover,
        job,
        tx_go,
        rx_done,
        join: Some(join),
    }
}

fn setup_error(name: String, created: bool, set_desktop: bool, error: String) -> Ready {
    Ready {
        created,
        set_desktop,
        pid: None,
        hwnd: None,
        hwnd_class: String::new(),
        hwnd_title: String::new(),
        hwnd_pid: 0,
        on_desktop: false,
        desktop_name: name,
        error: Some(error),
    }
}

fn close_desktop(hdesk: HDESK, original: HDESK, set_desktop: bool) {
    unsafe {
        if set_desktop {
            SetThreadDesktop(original);
        }
        CloseDesktop(hdesk);
    }
}

fn kill_target(pi: &PROCESS_INFORMATION, hdesk: HDESK, original: HDESK, set_desktop: bool) {
    unsafe {
        TerminateProcess(pi.hProcess, 1);
        WaitForSingleObject(pi.hProcess, teardown_timeout_ms());
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        close_desktop(hdesk, original, set_desktop);
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "fixture channel endpoints are explicit so ownership of each one is visible at the call site"
)]
fn owner(
    program: String,
    args: Vec<String>,
    name: String,
    tx_ready: mpsc::Sender<Ready>,
    tx_cover: mpsc::Sender<job::Cover>,
    rx_ack: mpsc::Receiver<()>,
    rx_go: mpsc::Receiver<()>,
    tx_done: mpsc::Sender<Done>,
) {
    unsafe {
        let cover = match job::Cover::arm() {
            Ok(c) => c,
            Err(e) => {
                let _ = tx_ready.send(setup_error(
                    name,
                    false,
                    false,
                    format!(
                        "cannot arm a kill-on-close job for desktop=\"hidden\" ({e}); no process \
                         was started"
                    ),
                ));
                return;
            }
        };

        let original = GetThreadDesktop(GetCurrentThreadId());
        let name_w = wide(&name);
        let hdesk = CreateDesktopW(
            name_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            DESKTOP_ALL_ACCESS,
            std::ptr::null(),
        );
        if hdesk.is_null() {
            let _ = tx_ready.send(setup_error(
                name,
                false,
                false,
                format!("CreateDesktopW failed (GetLastError={})", GetLastError()),
            ));
            return;
        }
        let set_ok = SetThreadDesktop(hdesk) != 0;

        let start = match job::StartInfo::new(cover.raw(), name_w.as_ptr() as PWSTR) {
            Ok(s) => s,
            Err(e) => {
                close_desktop(hdesk, original, set_ok);
                let _ = tx_ready.send(setup_error(
                    name,
                    false,
                    set_ok,
                    format!(
                        "cannot attach the kill-on-close job to the creation call for \
                         desktop=\"hidden\" ({e}); no process was started"
                    ),
                ));
                return;
            }
        };
        let mut cmd = build_command_line(&program, &args);
        // Explicit temp CWD (see burst spawn_owner_desktop): inheriting
        // the server CWD lets spawned apps litter the host repo with
        // CWD-relative artifacts ("%SystemDrive%\ProgramData\..." tree
        // observed live at the hand repo root).
        let mut cwd_wide: Vec<u16> = std::env::temp_dir()
            .to_string_lossy()
            .encode_utf16()
            .collect();
        cwd_wide.push(0);
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let created = CreateProcessW(
            std::ptr::null(),
            cmd.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT,
            std::ptr::null(),
            cwd_wide.as_ptr(),
            start.startup(),
            &mut pi,
        ) != 0;
        // ERROR_ACCESS_DENIED (5): packaged/stub programs (e.g. the Win11
        // Notepad stub) can refuse creation inside a job list. Retry once
        // jobless; containment then rests on the explicit teardown below
        // (close + terminate by pid) and hard_kill_cover reports false.
        let mut jobless = false;
        if !created && GetLastError() == 5 {
            use windows_sys::Win32::System::Threading::STARTUPINFOW;
            let mut si: STARTUPINFOW = std::mem::zeroed();
            si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
            si.lpDesktop = name_w.as_ptr() as PWSTR;
            let mut cmd2 = build_command_line(&program, &args);
            pi = std::mem::zeroed();
            jobless = CreateProcessW(
                std::ptr::null(),
                cmd2.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                0,
                std::ptr::null(),
                cwd_wide.as_ptr(),
                &si,
                &mut pi,
            ) != 0;
            if !jobless {
                let e = GetLastError();
                drop(start);
                close_desktop(hdesk, original, set_ok);
                let _ = tx_ready.send(setup_error(
                    name,
                    false,
                    set_ok,
                    format!(
                        "CreateProcessW failed for \"{program}\" (GetLastError={e}; \
                         jobless retry after access-denied also failed)"
                    ),
                ));
                return;
            }
        }
        if !created && !jobless {
            let e = GetLastError();
            close_desktop(hdesk, original, set_ok);
            let _ = tx_ready.send(setup_error(
                name,
                false,
                set_ok,
                format!("CreateProcessW failed for \"{program}\" (GetLastError={e})"),
            ));
            return;
        }
        drop(start);

        if jobless {
            // No cover to hand over: dropping the sender makes the parent
            // record hard_kill_cover=false instead of waiting out a timeout.
            drop(tx_cover);
            drop(cover);
        } else {
            match job::contains(cover.raw(), pi.hProcess) {
                Ok(true) => {}
                verified => {
                    let why = match verified {
                        Ok(_) => "the launched process is not in the kill-on-close job".to_string(),
                        Err(e) => e,
                    };
                    kill_target(&pi, hdesk, original, set_ok);
                    let _ = tx_ready.send(setup_error(
                        name,
                        false,
                        set_ok,
                        format!(
                            "job membership could not be verified ({why}); the launched process was \
                             terminated"
                        ),
                    ));
                    return;
                }
            }

            let handed_over = match tx_cover.send(cover) {
                Ok(()) => timed_recv(&rx_ack, derived_ack_timeout(), 2).is_ok(),
                Err(_) => false,
            };
            if !handed_over {
                kill_target(&pi, hdesk, original, set_ok);
                let _ = tx_ready.send(setup_error(
                    name,
                    false,
                    set_ok,
                    "the kill-on-close job could not be handed to this call; the launched process was \
                     terminated"
                        .to_string(),
                ));
                return;
            }
        }

        let pid = pi.dwProcessId;
        let hwnd = wait_for_window(hdesk, pid);
        if let Some(h) = hwnd {
            wait_for_text_target(h as HWND, 3000);
            wait_for_title_stem(h as HWND, &args, title_stem_timeout_ms());
        }
        let mut pre_text: Vec<TextSnapshot> = Vec::new();
        if let Some(h) = hwnd {
            snapshot_edit_texts(h as HWND, &mut pre_text);
        }
        let pre_drive_text = hwnd.and_then(read_target_text);
        let (hwnd_class, hwnd_title, hwnd_pid) = match hwnd {
            Some(h) => (
                window_class(h as HWND),
                window_title(h as HWND),
                window_pid(h as HWND),
            ),
            None => (String::new(), String::new(), 0),
        };
        let _ = tx_ready.send(Ready {
            created: true,
            set_desktop: set_ok,
            pid: Some(pid),
            hwnd,
            hwnd_class,
            hwnd_title,
            hwnd_pid,
            on_desktop: hwnd.is_some(),
            desktop_name: name.clone(),
            error: None,
        });

        let _ = rx_go.recv();

        let alive = match hwnd {
            Some(h) => IsWindow(h as HWND) != 0,
            None => false,
        };
        let text = hwnd.and_then(read_target_text);
        let capture = hwnd.map(capture_window);

        restore_edit_texts(&pre_text);
        let post_revert_text = hwnd.and_then(read_target_text);
        let reverted = post_revert_text == pre_drive_text;

        let close_posted = match hwnd {
            Some(h) => PostMessageW(h as HWND, WM_CLOSE, 0, 0) != 0,
            None => false,
        };
        let mut process_exited =
            WaitForSingleObject(pi.hProcess, teardown_timeout_ms()) == WAIT_OBJECT_0;
        let mut terminated = false;
        if !wait_desktop_empty(hdesk, 2000) {
            for p in desktop_pids(hdesk) {
                terminated |= kill_pid(p);
            }
            wait_desktop_empty(hdesk, 2000);
        }
        if !process_exited {
            terminated |= TerminateProcess(pi.hProcess, 1) != 0;
            process_exited =
                WaitForSingleObject(pi.hProcess, teardown_timeout_ms()) == WAIT_OBJECT_0;
        }
        let desktop_empty = wait_desktop_empty(hdesk, 1000);
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        let restored = SetThreadDesktop(original) != 0;
        let closed = CloseDesktop(hdesk) != 0;
        // Release any engine-retained handle to this desktop (rows_foreign
        // retains for later foreign reads) so the probe measures leaks,
        // not the deliberate cache.
        crate::target::release_retained_desktop(&name);
        let open_null = wait_open_null(&name_w, 2000);
        let _ = tx_done.send(Done {
            alive,
            text,
            capture,
            pre_drive_text,
            post_revert_text,
            reverted,
            close_posted,
            process_exited,
            desktop_empty,
            terminated,
            restored_desktop: restored,
            closed_desktop: closed,
            open_after_close_null: open_null,
            teardown_proven: restored && closed && open_null && desktop_empty,
            error: None,
        });
    }
}

struct EnumCtx {
    pid: u32,
    hwnds: Vec<isize>,
}

unsafe extern "system" fn enum_cb(hwnd: HWND, lp: LPARAM) -> BOOL {
    let ctx = &mut *(lp as *mut EnumCtx);
    ctx.hwnds.push(hwnd as isize);
    1
}

fn window_class(hwnd: HWND) -> String {
    // C125: measured/grown buffer in the shared lib helper.
    unsafe { crate::win_class(hwnd) }
}

fn window_title(hwnd: HWND) -> String {
    // C125: buffer sized by GetWindowTextLength in the lib helper.
    unsafe { crate::win_text(hwnd) }
}

fn is_noise_class(cls: &str) -> bool {
    matches!(
        cls,
        "ComboLBox"
            | "tooltips_class32"
            | "#32768"
            | "IME"
            | "MSCTFIME UI"
            | "Default IME"
            | "SysShadow"
            | "Windows.UI.Core.CoreWindow"
    )
}

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    pid
}

fn desktop_pids(hdesk: HDESK) -> Vec<u32> {
    let mut ctx = EnumCtx {
        pid: 0,
        hwnds: Vec::new(),
    };
    unsafe {
        EnumDesktopWindows(hdesk, Some(enum_cb), &mut ctx as *mut EnumCtx as LPARAM);
    }
    let mut pids: Vec<u32> = ctx
        .hwnds
        .iter()
        .map(|&h| window_pid(h as HWND))
        .filter(|p| *p != 0)
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

fn kill_pid(pid: u32) -> bool {
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if h.is_null() {
            return false;
        }
        let ok = TerminateProcess(h, 1) != 0;
        CloseHandle(h);
        ok
    }
}

fn wait_desktop_empty(hdesk: HDESK, ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(ms);
    loop {
        if desktop_pids(hdesk).is_empty() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(derived_hidden_poll_ms()));
    }
}

fn pick_window(ctx: &EnumCtx) -> Option<(i64, u8)> {
    let mut best: Option<(i64, u8)> = None;
    for &h in &ctx.hwnds {
        let hw = h as HWND;
        let cls = window_class(hw);
        if cls.is_empty() || is_noise_class(&cls) {
            continue;
        }
        let vis = unsafe { IsWindowVisible(hw) != 0 };
        let mut rc = RECT::default();
        let sized =
            unsafe { GetWindowRect(hw, &mut rc) != 0 } && rc.right > rc.left && rc.bottom > rc.top;
        let titled = !window_title(hw).is_empty();
        let unowned = unsafe { GetWindow(hw, GW_OWNER) }.is_null();
        let owned_by_launch = window_pid(hw) == ctx.pid;
        let mut score = 0u8;
        if vis {
            score = 1;
            if sized {
                score = 2;
                if unowned {
                    score = 3;
                    if titled {
                        score = 4;
                        if owned_by_launch {
                            score = 5;
                        }
                    }
                }
            }
        }
        match best {
            Some((_, bs)) if bs >= score => {}
            _ => best = Some((h as i64, score)),
        }
    }
    best
}

fn text_target_ready(h: HWND) -> bool {
    unsafe {
        if IsWindow(h) == 0 {
            return false;
        }
        let thread = GetWindowThreadProcessId(h, std::ptr::null_mut());
        if thread != 0 {
            let mut info: GUITHREADINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
            if GetGUIThreadInfo(thread, &mut info) != 0 {
                let f = info.hwndFocus;
                if !f.is_null()
                    && IsChild(h, f) != 0
                    && window_class(f).to_lowercase().contains("edit")
                {
                    return true;
                }
            }
        }
        has_text_descendant(h)
    }
}

fn has_text_descendant(h: HWND) -> bool {
    let mut kids: Vec<isize> = Vec::new();
    unsafe {
        EnumChildWindows(h, Some(child_cb), &mut kids as *mut Vec<isize> as LPARAM);
    }
    for k in &kids {
        let kh = *k as HWND;
        unsafe {
            if IsWindowVisible(kh) == 0 || IsWindowEnabled(kh) == 0 {
                continue;
            }
        }
        if window_class(kh).to_lowercase().contains("edit") {
            return true;
        }
        if has_text_descendant(kh) {
            return true;
        }
    }
    false
}

fn wait_for_text_target(h: HWND, ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while !text_target_ready(h) {
        if unsafe { IsWindow(h) } == 0 || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(derived_hidden_poll_ms()));
    }
}

fn wait_open_null(name_w: &[u16], ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(ms);
    loop {
        let reopen = unsafe { OpenDesktopW(name_w.as_ptr(), 0, 0, DESKTOP_READOBJECTS) };
        if reopen.is_null() {
            return true;
        }
        unsafe {
            CloseDesktop(reopen);
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(derived_hidden_poll_ms()));
    }
}

fn wait_for_title_stem(h: HWND, args: &[String], ms: u64) {
    let stem: Option<String> = args.first().and_then(|a| {
        let p = std::path::Path::new(a);
        if !p.is_file() {
            return None;
        }
        p.file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .filter(|s| !s.is_empty())
    });
    let Some(stem) = stem else {
        return;
    };
    let deadline = Instant::now() + Duration::from_millis(ms);
    loop {
        if unsafe { IsWindow(h) } == 0 {
            break;
        }
        if window_title(h).to_lowercase().contains(&stem) {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(derived_hidden_poll_ms()));
    }
}

fn wait_for_window(hdesk: HDESK, pid: u32) -> Option<i64> {
    let deadline = Instant::now() + Duration::from_millis(setup_timeout_ms());
    let mut weak: Option<(i64, u8)> = None;
    loop {
        let mut ctx = EnumCtx {
            pid,
            hwnds: Vec::new(),
        };
        unsafe {
            EnumDesktopWindows(hdesk, Some(enum_cb), &mut ctx as *mut EnumCtx as LPARAM);
        }
        if let Some((h, score)) = pick_window(&ctx) {
            if score >= 3 {
                return Some(h);
            }
            weak = Some((h, score));
        }
        if Instant::now() >= deadline {
            return weak.map(|(h, _)| h);
        }
        std::thread::sleep(Duration::from_millis(derived_hidden_poll_ms()));
    }
}

fn sm_get_text(hwnd: HWND) -> Option<String> {
    let mut buf = vec![0u16; 4096];
    let mut res: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_GETTEXT,
            buf.len(),
            buf.as_mut_ptr() as isize,
            SMTO_ABORTIFHUNG,
            500,
            &mut res,
        )
    };
    if ok == 0 {
        return None;
    }
    let n = res.min(buf.len());
    Some(String::from_utf16_lossy(&buf[..n]))
}

unsafe extern "system" fn child_cb(hwnd: HWND, lp: LPARAM) -> BOOL {
    let v = &mut *(lp as *mut Vec<isize>);
    v.push(hwnd as isize);
    1
}

fn read_target_text(hwnd: i64) -> Option<String> {
    let h = hwnd as HWND;
    let mut parts: Vec<String> = Vec::new();
    collect_edit_texts(h, &mut parts);
    if !parts.is_empty() {
        return Some(parts.join("\n"));
    }
    sm_get_text(h)
}

struct TextSnapshot {
    hwnd: isize,
    text: String,
}

fn snapshot_edit_texts(h: HWND, out: &mut Vec<TextSnapshot>) {
    let mut kids: Vec<isize> = Vec::new();
    unsafe {
        EnumChildWindows(h, Some(child_cb), &mut kids as *mut Vec<isize> as LPARAM);
    }
    for k in &kids {
        let kh = *k as HWND;
        if window_class(kh).to_lowercase().contains("edit") {
            out.push(TextSnapshot {
                hwnd: kh as isize,
                text: sm_get_text(kh).unwrap_or_default(),
            });
        }
        snapshot_edit_texts(kh, out);
    }
}

fn restore_edit_texts(snaps: &[TextSnapshot]) {
    for s in snaps {
        let h = s.hwnd as HWND;
        unsafe {
            if IsWindow(h) == 0 {
                continue;
            }
        }
        let wide: Vec<u16> = s.text.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let mut _res: usize = 0;
            SendMessageTimeoutW(
                h,
                WM_SETTEXT,
                0,
                wide.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                500,
                &mut _res,
            );
        }
    }
}

fn collect_edit_texts(h: HWND, parts: &mut Vec<String>) {
    let mut kids: Vec<isize> = Vec::new();
    unsafe {
        EnumChildWindows(h, Some(child_cb), &mut kids as *mut Vec<isize> as LPARAM);
    }
    for k in &kids {
        let kh = *k as HWND;
        if window_class(kh).to_lowercase().contains("edit") {
            if let Some(t) = sm_get_text(kh) {
                if !t.is_empty() {
                    parts.push(t);
                }
            }
        }
        collect_edit_texts(kh, parts);
    }
}

fn px_min_max(img: &Img) -> (u8, u8) {
    let mut mn = 255u8;
    let mut mx = 0u8;
    for &b in &img.px {
        if b < mn {
            mn = b;
        }
        if b > mx {
            mx = b;
        }
    }
    (mn, mx)
}

fn grab_dib(hwnd: HWND, w: i32, h: i32, flags: u32) -> Result<Img, String> {
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
        SelectObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HGDIOBJ,
    };
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    unsafe {
        let sdc = GetDC(std::ptr::null_mut());
        if sdc.is_null() {
            return Err("GetDC(NULL) failed".to_string());
        }
        let memdc = CreateCompatibleDC(sdc);
        if memdc.is_null() {
            ReleaseDC(std::ptr::null_mut(), sdc);
            return Err("CreateCompatibleDC failed".to_string());
        }
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let hbm = CreateDIBSection(
            sdc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if hbm.is_null() || bits.is_null() {
            DeleteDC(memdc);
            ReleaseDC(std::ptr::null_mut(), sdc);
            return Err("CreateDIBSection failed".to_string());
        }
        let old = SelectObject(memdc, hbm as HGDIOBJ);
        let ok = PrintWindow(hwnd, memdc, flags);
        SelectObject(memdc, old);
        let out = if ok == 0 {
            Err(format!("PrintWindow refused (flags={flags:#x})"))
        } else {
            let n = (w as usize) * (h as usize);
            let src = std::slice::from_raw_parts(bits as *const u8, n * 4);
            let mut px = vec![0u8; n * 3];
            for i in 0..n {
                px[3 * i] = src[4 * i + 2];
                px[3 * i + 1] = src[4 * i + 1];
                px[3 * i + 2] = src[4 * i];
            }
            Ok(Img { w, h, px })
        };
        DeleteObject(hbm as HGDIOBJ);
        DeleteDC(memdc);
        ReleaseDC(std::ptr::null_mut(), sdc);
        out
    }
}

fn capture_window(hwnd: i64) -> Capture {
    let h = hwnd as HWND;
    let mut rc = RECT::default();
    let (w, ht) = unsafe {
        if GetWindowRect(h, &mut rc) == 0 {
            (0, 0)
        } else {
            (rc.right - rc.left, rc.bottom - rc.top)
        }
    };
    if w <= 0 || ht <= 0 {
        return Capture {
            ok: false,
            flags: 2,
            w,
            h: ht,
            min: 0,
            max: 0,
            png: None,
            error: Some("zero-size hidden window rect".to_string()),
        };
    }
    let mut first: Option<(u32, Img, u8, u8)> = None;
    let mut last_err = String::from("PrintWindow refused");
    for flags in [2u32, 0u32] {
        match grab_dib(h, w, ht, flags) {
            Ok(img) => {
                let (mn, mx) = px_min_max(&img);
                if mn != mx {
                    return finish_capture(img, flags, w, ht, mn, mx);
                }
                if first.is_none() {
                    first = Some((flags, img, mn, mx));
                }
            }
            Err(e) => last_err = e,
        }
    }
    if let Some((flags, img, mn, mx)) = first {
        finish_capture(img, flags, w, ht, mn, mx)
    } else {
        Capture {
            ok: false,
            flags: 2,
            w,
            h: ht,
            min: 0,
            max: 0,
            png: None,
            error: Some(last_err),
        }
    }
}

fn finish_capture(img: Img, flags: u32, w: i32, h: i32, mn: u8, mx: u8) -> Capture {
    match encode_png(&img) {
        Ok(bytes) => Capture {
            ok: true,
            flags,
            w,
            h,
            min: mn,
            max: mx,
            png: Some(bytes),
            error: None,
        },
        Err(e) => Capture {
            ok: false,
            flags,
            w,
            h,
            min: mn,
            max: mx,
            png: None,
            error: Some(e),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd_line(program: &str, args: &[&str]) -> String {
        let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let w = build_command_line(program, &argv);
        String::from_utf16(&w[..w.len() - 1]).expect("command line is UTF-16")
    }

    #[test]
    fn command_line_bare_program_is_historically_quoted() {
        assert_eq!(cmd_line("notepad.exe", &[]), "\"notepad.exe\"");
    }

    #[test]
    fn command_line_quotes_args_with_spaces() {
        assert_eq!(
            cmd_line("notepad.exe", &["C:\\a b\\c d.txt"]),
            "\"notepad.exe\" \"C:\\a b\\c d.txt\""
        );
        assert_eq!(
            cmd_line("notepad.exe", &["plain.txt"]),
            "\"notepad.exe\" plain.txt"
        );
        assert_eq!(cmd_line("notepad.exe", &[""]), "\"notepad.exe\" \"\"");
    }

    #[test]
    fn command_line_escapes_quotes_and_backslashes() {
        assert_eq!(cmd_line("prog", &["a\"b"]), "\"prog\" \"a\\\"b\"");
        assert_eq!(
            cmd_line("prog", &["C:\\dir with space\\"]),
            "\"prog\" \"C:\\dir with space\\\\\""
        );
        assert_eq!(cmd_line("prog", &["C:\\dir\\"]), "\"prog\" C:\\dir\\");
    }
}
