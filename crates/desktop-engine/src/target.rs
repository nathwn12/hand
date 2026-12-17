use serde_json::{Map, Value};
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const AMBIGUOUS: &str = "ambiguous_target";
pub const GONE: &str = "target_gone";
pub const BAD: &str = "bad_target";

#[derive(Debug, Clone)]
pub struct TargetError {
    pub code: &'static str,
    pub message: String,
    pub candidates: Option<Vec<Map<String, Value>>>,
}

impl TargetError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        TargetError {
            code,
            message: message.into(),
            candidates: None,
        }
    }

    pub fn text(&self) -> String {
        format!("{}: {}", self.code, self.message)
    }

    pub fn to_map(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("ok".to_string(), Value::from(false));
        m.insert("code".to_string(), Value::from(self.code));
        m.insert("error".to_string(), Value::from(self.text()));
        if let Some(c) = &self.candidates {
            m.insert(
                "candidates".to_string(),
                Value::Array(c.iter().cloned().map(Value::Object).collect()),
            );
        }
        m
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TargetSpec {
    pub hwnd: Option<i64>,
    pub pid: Option<u32>,
    pub exe: Option<String>,
    pub app_id: Option<String>,
    pub title_contains: Option<String>,
    pub class_name: Option<String>,
}

impl TargetSpec {
    pub fn parse(v: &Value) -> Result<Self, TargetError> {
        match v {
            Value::String(s) => Self::parse_selector_string(s),
            Value::Object(o) => Self::parse_object(o),
            _ => Err(TargetError::new(
                BAD,
                "target must be an object {hwnd?, pid?, exe?, appId?, titleContains?, className?} or a selector string",
            )),
        }
    }

    fn parse_selector_string(s: &str) -> Result<Self, TargetError> {
        let t = s.trim();
        if t.is_empty() {
            return Err(TargetError::new(BAD, "target string is empty"));
        }
        // A stringified JSON object target ({"hwnd":264014}) must parse as
        // the object it names, never as a literal titleContains substring.
        if t.starts_with('{') {
            if let Ok(Value::Object(o)) = serde_json::from_str::<Value>(t) {
                return Self::parse_object(&o);
            }
        }
        let (kind, val) = crate::parse_selector(t);
        let mut spec = TargetSpec::default();
        let want_int = |val: &str| -> Result<i64, TargetError> {
            crate::parse_int_loose(val).ok_or_else(|| {
                TargetError::new(BAD, format!("target has a non-integer value {val:?}"))
            })
        };
        match kind.as_str() {
            "hwnd" => spec.hwnd = Some(want_int(&val)?),
            "pid" => {
                let n = want_int(&val)?;
                if n < 0 || n > u32::MAX as i64 {
                    return Err(TargetError::new(BAD, format!("pid out of range: {n}")));
                }
                spec.pid = Some(n as u32);
            }
            "exe" => spec.exe = Some(val),
            "title" => spec.title_contains = Some(val),
            "class" => spec.class_name = Some(val),
            _ => match crate::parse_int_loose(t) {
                Some(h) => spec.hwnd = Some(h),
                None => spec.title_contains = Some(t.to_string()),
            },
        }
        if spec.is_empty() {
            return Err(TargetError::new(BAD, "target selects nothing"));
        }
        Ok(spec)
    }

    fn parse_object(o: &Map<String, Value>) -> Result<Self, TargetError> {
        for k in o.keys() {
            if !["hwnd", "pid", "exe", "appId", "titleContains", "className"].contains(&k.as_str())
            {
                return Err(TargetError::new(
                    BAD,
                    format!("unknown target field {k:?} (want hwnd|pid|exe|appId|titleContains|className)"),
                ));
            }
        }
        let mut spec = TargetSpec::default();
        if let Some(v) = o.get("hwnd") {
            if !v.is_null() {
                spec.hwnd = Some(int_of(v, "hwnd")?);
            }
        }
        if let Some(v) = o.get("pid") {
            if !v.is_null() {
                let n = int_of(v, "pid")?;
                if n < 0 || n > u32::MAX as i64 {
                    return Err(TargetError::new(BAD, format!("pid out of range: {n}")));
                }
                spec.pid = Some(n as u32);
            }
        }
        if let Some(v) = o.get("exe") {
            if !v.is_null() {
                let s = string_of(v, "exe")?;
                if s.trim().is_empty() {
                    return Err(TargetError::new(BAD, "exe is empty"));
                }
                spec.exe = Some(s);
            }
        }
        if let Some(v) = o.get("appId") {
            if !v.is_null() {
                let s = string_of(v, "appId")?;
                if s.trim().is_empty() {
                    return Err(TargetError::new(BAD, "appId is empty"));
                }
                spec.app_id = Some(s);
            }
        }
        for (key, slot) in [
            ("titleContains", &mut spec.title_contains),
            ("className", &mut spec.class_name),
        ] {
            if let Some(v) = o.get(key) {
                if !v.is_null() {
                    let s = string_of(v, key)?;
                    if s.is_empty() {
                        return Err(TargetError::new(BAD, format!("{key} is empty")));
                    }
                    *slot = Some(s);
                }
            }
        }
        if spec.is_empty() {
            return Err(TargetError::new(
                BAD,
                "target needs at least one of hwnd|pid|exe|appId|titleContains|className",
            ));
        }
        Ok(spec)
    }

    pub fn is_empty(&self) -> bool {
        self.hwnd.is_none()
            && self.pid.is_none()
            && self.exe.is_none()
            && self.app_id.is_none()
            && self.title_contains.is_none()
            && self.class_name.is_none()
    }

    pub fn describe(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(h) = self.hwnd {
            parts.push(format!("hwnd={h}"));
        }
        if let Some(p) = self.pid {
            parts.push(format!("pid={p}"));
        }
        if let Some(e) = &self.exe {
            parts.push(format!("exe={e}"));
        }
        if let Some(a) = &self.app_id {
            parts.push(format!("appId={a}"));
        }
        if let Some(t) = &self.title_contains {
            parts.push(format!("titleContains={t}"));
        }
        if let Some(c) = &self.class_name {
            parts.push(format!("className={c}"));
        }
        parts.join(" ")
    }

    fn matches_row(&self, r: &Row) -> bool {
        let host = r.host.as_ref();
        if let Some(h) = self.hwnd {
            if r.hwnd != h && host.is_none_or(|x| x.hwnd != h) {
                return false;
            }
        }
        if let Some(p) = self.pid {
            if r.pid != p && host.is_none_or(|x| x.pid != p) {
                return false;
            }
        }
        if let Some(e) = &self.exe {
            let want = crate::exe_stem(e);
            if crate::exe_stem(&r.exe) != want
                && host.is_none_or(|x| crate::exe_stem(&x.exe) != want)
            {
                return false;
            }
        }
        if let Some(t) = &self.title_contains {
            let want = t.to_lowercase();
            if !r.title.to_lowercase().contains(&want)
                && host.is_none_or(|x| !x.title.to_lowercase().contains(&want))
            {
                return false;
            }
        }
        if let Some(c) = &self.class_name {
            if !r.class.eq_ignore_ascii_case(c)
                && host.is_none_or(|x| !x.class.eq_ignore_ascii_case(c))
            {
                return false;
            }
        }
        if let Some(a) = &self.app_id {
            match &r.app_id {
                Some(got) if got.eq_ignore_ascii_case(a) => {}
                _ => return false,
            }
        }
        true
    }
}

fn int_of(v: &Value, key: &str) -> Result<i64, TargetError> {
    match v {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()))
            .ok_or_else(|| TargetError::new(BAD, format!("{key} must be an integer"))),
        Value::String(s) => crate::parse_int_loose(s)
            .ok_or_else(|| TargetError::new(BAD, format!("{key} must be an integer"))),
        _ => Err(TargetError::new(BAD, format!("{key} must be an integer"))),
    }
}

fn string_of(v: &Value, key: &str) -> Result<String, TargetError> {
    match v {
        Value::String(s) => Ok(s.clone()),
        _ => Err(TargetError::new(BAD, format!("{key} must be a string"))),
    }
}

pub const HOST_CLASS: &str = "ApplicationFrameWindow";
pub const HOST_EXE: &str = "ApplicationFrameHost";
pub const APP_CLASS: &str = "Windows.UI.Core.CoreWindow";

#[derive(Clone, Debug)]
pub struct HostIdentity {
    pub hwnd: i64,
    pub pid: u32,
    pub created: u64,
    pub exe: String,
    pub title: String,
    pub class: String,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub hwnd: i64,
    pub pid: u32,
    pub created: Option<u64>,
    pub exe: String,
    pub title: String,
    pub class: String,
    pub app_id: Option<String>,
    pub host: Option<HostIdentity>,
}

fn is_hosted_frame(r: &Row) -> bool {
    r.class.eq_ignore_ascii_case(HOST_CLASS)
        || crate::exe_stem(&r.exe).eq_ignore_ascii_case(HOST_EXE)
}

fn hosted_app_row(frame: &Row) -> Option<Row> {
    let host = HostIdentity {
        hwnd: frame.hwnd,
        pid: frame.pid,
        created: frame.created.unwrap_or(0),
        exe: frame.exe.clone(),
        title: frame.title.clone(),
        class: frame.class.clone(),
    };
    let mut best: Option<(Row, u8)> = None;
    for kid in crate::enum_child_windows(frame.hwnd as HWND).ok()? {
        let class = unsafe { crate::win_class(kid) };
        let pid = crate::pid_of(kid);
        if !class.eq_ignore_ascii_case(APP_CLASS) && pid == frame.pid {
            continue;
        }
        let hwnd = kid as i64;
        let row = Row {
            hwnd,
            pid,
            created: crate::process_created(pid),
            exe: crate::exe_of_pid(pid),
            title: unsafe { crate::win_text(kid) },
            app_id: app_id_of(hwnd),
            class,
            host: Some(host.clone()),
        };
        let score = if row.app_id.is_some() {
            2
        } else if row.class.eq_ignore_ascii_case(APP_CLASS) {
            1
        } else {
            0
        };
        if best.as_ref().is_none_or(|(_, s)| score > *s) {
            best = Some((row, score));
        }
    }
    best.map(|(r, _)| r)
}

fn row_of(hwnd: i64) -> Option<Row> {
    if hwnd == 0 {
        return None;
    }
    let h = hwnd as HWND;
    unsafe {
        // IsWindow reads false for foreign-desktop windows once the
        // desktop handle closes; pid_of (kernel lookup) stays truthful.
        let pid = crate::pid_of(h);
        if pid == 0 {
            return None;
        }
        let row = Row {
            hwnd,
            pid,
            created: crate::process_created(pid),
            exe: crate::exe_of_pid(pid),
            title: crate::win_text(h),
            class: crate::win_class(h),
            app_id: None,
            host: None,
        };
        if is_hosted_frame(&row) {
            if let Some(app) = hosted_app_row(&row) {
                return Some(app);
            }
        }
        Some(row)
    }
}

pub fn rows() -> Vec<Row> {
    let mut out = Vec::new();
    for h in crate::enum_windows() {
        if unsafe { IsWindowVisible(h) } == 0 {
            continue;
        }
        if let Some(r) = row_of(h as i64) {
            out.push(r);
        }
    }
    out
}

unsafe extern "system" fn enum_desktop_windows_cb(hwnd: HWND, lp: LPARAM) -> i32 {
    let v = &mut *(lp as *mut Vec<i64>);
    v.push(hwnd as i64);
    1
}

unsafe extern "system" fn enum_desktops_cb(name: *const u16, lp: LPARAM) -> i32 {
    let v = &mut *(lp as *mut Vec<String>);
    let mut units = Vec::new();
    let mut p = name;
    while !p.is_null() && *p != 0 {
        units.push(*p);
        p = p.add(1);
    }
    v.push(String::from_utf16_lossy(&units));
    1
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Desktop handles retained for the process lifetime. user32 reads on a
/// foreign-desktop window (GetWindowThreadProcessId, GetWindowTextW,
/// GetWindowRect, PrintWindow) only succeed while an HDESK handle to
/// that desktop is open in this process; closing it after enumeration
/// makes every later read on those windows fail. The set is bounded by
/// the number of desktops on the station (a handful), so retaining is
/// cheaper than re-opening per call and keeps later ops truthful.
static RETAINED_DESKTOPS: std::sync::Mutex<Option<std::collections::HashMap<String, isize>>> =
    std::sync::Mutex::new(None);

fn retained_desktop(name: &str) -> Option<windows_sys::Win32::System::StationsAndDesktops::HDESK> {
    use windows_sys::Win32::System::StationsAndDesktops::{OpenDesktopW, DESKTOP_READOBJECTS};
    let mut guard = RETAINED_DESKTOPS.lock().ok()?;
    let map = guard.get_or_insert_with(std::collections::HashMap::new);
    if let Some(&h) = map.get(name) {
        return Some(h as windows_sys::Win32::System::StationsAndDesktops::HDESK);
    }
    let nw = wide(name);
    let hd = unsafe { OpenDesktopW(nw.as_ptr(), 0, 0, DESKTOP_READOBJECTS) };
    if hd.is_null() {
        return None;
    }
    map.insert(name.to_string(), hd as isize);
    Some(hd)
}

/// Close and forget a retained desktop handle. Retention is deliberate for
/// live desktops (later cross-desktop reads need it), but teardown proofs
/// must be able to release it: a destroyed desktop held only by our cache
/// would otherwise stay alive and fail every open-after-close probe.
pub(crate) fn release_retained_desktop(name: &str) {
    use windows_sys::Win32::System::StationsAndDesktops::CloseDesktop;
    let removed = {
        let Ok(mut guard) = RETAINED_DESKTOPS.lock() else {
            return;
        };
        match guard.as_mut() {
            Some(map) => map.remove(name),
            None => None,
        }
    };
    if let Some(h) = removed {
        unsafe {
            CloseDesktop(h as windows_sys::Win32::System::StationsAndDesktops::HDESK);
        }
    }
}

/// Visible top-level rows that live on OTHER desktops of this process's
/// window station (hidden/private desktops included), excluding every hwnd
/// already in `owner_hwnds`.
///
/// Enumeration only: `EnumDesktopWindows` takes the desktop handle, so the
/// calling thread never switches desktops (no `SetThreadDesktop`, hence no
/// ERROR_BUSY risk and no desktop state to restore). Cross-desktop reads
/// (`GetWindowTextW`, `GetWindowRect`, PrintWindow, UIA) work from the owner
/// thread for GDI windows; this was proven live against a Notepad launched
/// on a hidden desktop (capture + element walk from the owner desktop).
/// Desktops that refuse `OpenDesktopW` (Winlogon) are skipped silently.
pub fn rows_foreign(owner_hwnds: &std::collections::HashSet<i64>) -> Vec<Row> {
    use windows_sys::Win32::System::StationsAndDesktops::{
        EnumDesktopWindows, EnumDesktopsW, GetProcessWindowStation,
    };
    let mut out = Vec::new();
    let dbg = std::env::var_os("HAND_DEBUG_FOREIGN").is_some();
    let log = |m: String| {
        if dbg {
            eprintln!("[rows_foreign] {m}");
        }
    };
    unsafe {
        let station = GetProcessWindowStation();
        if station.is_null() {
            log("station null".to_string());
            return out;
        }
        let mut names: Vec<String> = Vec::new();
        if EnumDesktopsW(
            station,
            Some(enum_desktops_cb),
            &mut names as *mut Vec<String> as LPARAM,
        ) == 0
        {
            log(format!(
                "EnumDesktopsW failed err={}",
                std::io::Error::last_os_error()
            ));
            return out;
        }
        log(format!("desktops={names:?}"));
        let own = crate::thread_desktop_name();
        log(format!("own={own:?}"));
        for name in names {
            if own
                .as_deref()
                .is_some_and(|o| o.eq_ignore_ascii_case(&name))
            {
                continue;
            }
            let hd = match retained_desktop(&name) {
                Some(hd) => hd,
                None => {
                    log(format!(
                        "open {name:?} failed err={}",
                        std::io::Error::last_os_error()
                    ));
                    continue;
                }
            };
            let mut hwnds: Vec<i64> = Vec::new();
            EnumDesktopWindows(
                hd,
                Some(enum_desktop_windows_cb),
                &mut hwnds as *mut Vec<i64> as LPARAM,
            );
            log(format!("desktop {name:?} hwnds={}", hwnds.len()));
            for h in hwnds {
                if owner_hwnds.contains(&h) {
                    continue;
                }
                // IsWindowVisible reads false for foreign-desktop windows
                // once our handle to that desktop is closed (and can read
                // false cross-process generally), so test the WS_VISIBLE
                // style bit directly while the handle is still open.
                let style = GetWindowLongPtrW(h as HWND, GWL_STYLE);
                if style & WS_VISIBLE as isize == 0 {
                    log(format!("skip invisible hwnd={h}"));
                    continue;
                }
                if let Some(r) = row_of(h) {
                    out.push(r);
                } else {
                    log(format!("row_of none hwnd={h}"));
                }
            }
            // Handle retained in RETAINED_DESKTOPS on purpose: later
            // user32 reads on these windows need it open (see above).
        }
    }
    out
}

fn candidate_map(r: &Row) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("hwnd".to_string(), Value::from(r.hwnd));
    m.insert("pid".to_string(), Value::from(r.pid as i64));
    m.insert("exe".to_string(), Value::from(r.exe.clone()));
    m.insert("title".to_string(), Value::from(r.title.clone()));
    m.insert("class".to_string(), Value::from(r.class.clone()));
    if let Some(a) = &r.app_id {
        m.insert("appId".to_string(), Value::from(a.clone()));
    }
    if let Some(h) = &r.host {
        m.insert("hostHwnd".to_string(), Value::from(h.hwnd));
    }
    m
}

#[derive(Clone, Debug)]
pub struct TargetLock {
    pub hwnd: i64,
    pub pid: u32,
    pub created: u64,
    pub exe: String,
    pub class: String,
    pub app_id: Option<String>,
    pub host: Option<HostIdentity>,
    pub spec: TargetSpec,
}

impl TargetLock {
    pub fn revalidate(&self) -> Result<(), TargetError> {
        let h = self.hwnd as HWND;
        // pid_of is desktop-agnostic; IsWindow is not (foreign-desktop
        // windows read false). Recycle safety comes from the pid /
        // creation-time / exe / class rechecks below.
        if self.hwnd == 0 || crate::pid_of(h) == 0 {
            return Err(TargetError::new(
                GONE,
                format!("target hwnd {} no longer exists", self.hwnd),
            ));
        }
        let pid = crate::pid_of(h);
        if pid != self.pid {
            return Err(TargetError::new(
                GONE,
                format!(
                    "target hwnd {} changed owner pid ({} -> {pid}); handle was recycled",
                    self.hwnd, self.pid
                ),
            ));
        }
        if self.created != 0 {
            let now = crate::process_created(pid).unwrap_or(0);
            if now != self.created {
                return Err(TargetError::new(
                    GONE,
                    format!(
                        "target hwnd {} pid {pid} is a DIFFERENT process (creation time {} != \
                         {}); the pid was recycled",
                        self.hwnd, now, self.created
                    ),
                ));
            }
        }
        let exe = crate::exe_of_pid(pid);
        if crate::exe_stem(&exe) != crate::exe_stem(&self.exe) {
            return Err(TargetError::new(
                GONE,
                format!(
                    "target hwnd {} now belongs to {exe}, expected {}",
                    self.hwnd, self.exe
                ),
            ));
        }
        let class = unsafe { crate::win_class(h) };
        if class != self.class {
            return Err(TargetError::new(
                GONE,
                format!(
                    "target hwnd {} changed window class ({:?} -> {:?})",
                    self.hwnd, self.class, class
                ),
            ));
        }
        if let Some(want) = &self.app_id {
            match app_id_of(self.hwnd) {
                Some(got) if got.eq_ignore_ascii_case(want) => {}
                other => {
                    return Err(TargetError::new(
                        GONE,
                        format!(
                            "target hwnd {} changed AppUserModelID ({want:?} -> {other:?})",
                            self.hwnd
                        ),
                    ))
                }
            }
        }
        if let Some(host) = &self.host {
            let hh = host.hwnd as HWND;
            if host.hwnd == 0 || crate::pid_of(hh) == 0 {
                return Err(TargetError::new(
                    GONE,
                    format!("hosted frame hwnd {} no longer exists", host.hwnd),
                ));
            }
            let hpid = crate::pid_of(hh);
            if hpid != host.pid {
                return Err(TargetError::new(
                    GONE,
                    format!(
                        "hosted frame hwnd {} changed owner pid ({} -> {hpid})",
                        host.hwnd, host.pid
                    ),
                ));
            }
            if host.created != 0 && crate::process_created(hpid).unwrap_or(0) != host.created {
                return Err(TargetError::new(
                    GONE,
                    format!(
                        "hosted frame hwnd {} is a different process (pid recycled)",
                        host.hwnd
                    ),
                ));
            }
            let hexe = crate::exe_of_pid(hpid);
            if crate::exe_stem(&hexe) != crate::exe_stem(&host.exe) {
                return Err(TargetError::new(
                    GONE,
                    format!("hosted frame hwnd {} now belongs to {hexe}", host.hwnd),
                ));
            }
            let hclass = unsafe { crate::win_class(hh) };
            if hclass != host.class {
                return Err(TargetError::new(
                    GONE,
                    format!(
                        "hosted frame hwnd {} changed window class ({:?} -> {:?})",
                        host.hwnd, host.class, hclass
                    ),
                ));
            }
        }
        Ok(())
    }
}

pub fn resolve_from(spec: &TargetSpec, rows: Vec<Row>) -> Result<Row, TargetError> {
    let want_app_id = spec.app_id.is_some();
    let hits: Vec<Row> = rows
        .into_iter()
        .filter_map(|mut r| {
            if want_app_id && r.app_id.is_none() {
                r.app_id = app_id_of(r.hwnd);
            }
            if spec.matches_row(&r) {
                Some(r)
            } else {
                None
            }
        })
        .collect();
    match hits.len() {
        0 => Err(TargetError::new(
            GONE,
            format!(
                "no visible top-level window matches target ({})",
                spec.describe()
            ),
        )),
        1 => Ok(hits.into_iter().next().unwrap()),
        n => {
            let cands: Vec<Map<String, Value>> = hits.iter().map(candidate_map).collect();
            Err(TargetError {
                code: AMBIGUOUS,
                message: format!(
                    "{n} windows match target ({}); narrow it with hwnd/pid/titleContains/className",
                    spec.describe()
                ),
                candidates: Some(cands),
            })
        }
    }
}

pub fn lock(spec: &TargetSpec) -> Result<TargetLock, TargetError> {
    if spec.is_empty() {
        return Err(TargetError::new(
            BAD,
            "target needs at least one of hwnd|pid|exe|appId|titleContains|className",
        ));
    }
    let row = match spec.hwnd {
        Some(h) => {
            let mut r = match row_of(h) {
                Some(r) => r,
                None => rows_foreign(&std::collections::HashSet::new())
                    .into_iter()
                    .find(|r| r.hwnd == h)
                    .ok_or_else(|| {
                        TargetError::new(
                            GONE,
                            format!("no window with hwnd {h} (closed or recycled)"),
                        )
                    })?,
            };
            if r.app_id.is_none() {
                r.app_id = app_id_of(r.hwnd);
            }
            if !spec.matches_row(&r) {
                return Err(TargetError::new(
                    GONE,
                    format!(
                        "hwnd {h} does not match the rest of the target ({})",
                        spec.describe()
                    ),
                ));
            }
            r
        }
        None => {
            let owner_rows = rows();
            let owner_hwnds: std::collections::HashSet<i64> =
                owner_rows.iter().map(|r| r.hwnd).collect();
            let mut r = match resolve_from(spec, owner_rows) {
                Ok(r) => r,
                Err(owner_err) if owner_err.code == GONE => {
                    // Foreign-desktop fallback (DEFECT A): windows on hidden
                    // or private desktops are invisible to EnumWindows on
                    // this thread's desktop. Owner hits and owner ambiguity
                    // stay byte-identical; only a clean owner miss consults
                    // other desktops, and a foreign miss returns the
                    // original owner GONE error unchanged.
                    match resolve_from(spec, rows_foreign(&owner_hwnds)) {
                        Ok(r) => r,
                        Err(e) if e.code == AMBIGUOUS => return Err(e),
                        Err(_) => return Err(owner_err),
                    }
                }
                Err(e) => return Err(e),
            };
            if r.app_id.is_none() {
                r.app_id = app_id_of(r.hwnd);
            }
            r
        }
    };
    Ok(TargetLock {
        hwnd: row.hwnd,
        pid: row.pid,
        created: row.created.unwrap_or(0),
        exe: row.exe,
        class: row.class,
        app_id: row.app_id,
        host: row.host,
        spec: spec.clone(),
    })
}

fn app_user_model_pkey() -> windows::Win32::Foundation::PROPERTYKEY {
    windows::Win32::Foundation::PROPERTYKEY {
        fmtid: windows::core::GUID::from_u128(0x9f4c_2855_9f79_4b39_a8d0_e1d4_2de1_d5f3),
        pid: 5,
    }
}

pub fn app_id_of(hwnd: i64) -> Option<String> {
    // Run the COM property-store query on a short-lived helper thread,
    // never on the caller. Initializing an STA apartment (and querying a
    // cross-desktop window's store) on the calling thread leaves that
    // thread unable to switch desktops after a later cross-desktop UIA
    // walk (SetThreadDesktop ERROR_BUSY 170); see the regression test in
    // capture_background.rs. The helper is joined before returning, on
    // every exit, so the caller's apartment/desktop state is untouched.
    match std::thread::Builder::new()
        .name("hand-appid".to_string())
        .spawn(move || app_id_of_direct(hwnd))
    {
        Ok(handle) => handle.join().ok().flatten(),
        Err(_) => None,
    }
}

fn app_id_of_direct(hwnd: i64) -> Option<String> {
    use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PROPVARIANT};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::PropertiesSystem::{
        IPropertyStore, SHGetPropertyStoreForWindow,
    };
    if hwnd == 0 {
        return None;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let store: IPropertyStore = SHGetPropertyStoreForWindow::<IPropertyStore>(
            windows::Win32::Foundation::HWND(hwnd as *mut core::ffi::c_void),
        )
        .ok()?;
        let key = app_user_model_pkey();
        let mut pv: PROPVARIANT = store.GetValue(&key).ok()?;
        let vt = pv.Anonymous.Anonymous.vt;
        let out = if vt == windows::Win32::System::Variant::VT_LPWSTR {
            let p = pv.Anonymous.Anonymous.Anonymous.pwszVal;
            if p.is_null() {
                None
            } else {
                Some(p.to_string().ok()?)
            }
        } else {
            None
        };
        let _ = PropVariantClear(&mut pv);
        out
    }
}

pub fn client_rect_screen(hwnd: i64) -> Option<[i64; 4]> {
    if hwnd == 0 {
        return None;
    }
    unsafe {
        let h = hwnd as HWND;
        let mut rc = RECT::default();
        if GetClientRect(h, &mut rc) == 0 {
            return None;
        }
        let mut p0 = POINT { x: 0, y: 0 };
        let mut p1 = POINT {
            x: rc.right,
            y: rc.bottom,
        };
        if ClientToScreen(h, &mut p0) == 0 || ClientToScreen(h, &mut p1) == 0 {
            return None;
        }
        Some([p0.x as i64, p0.y as i64, p1.x as i64, p1.y as i64])
    }
}

pub fn screen_point_to_client(hwnd: i64, x: i64, y: i64) -> Option<(i64, i64)> {
    if hwnd == 0
        || !(i32::MIN as i64..=i32::MAX as i64).contains(&x)
        || !(i32::MIN as i64..=i32::MAX as i64).contains(&y)
    {
        return None;
    }
    unsafe {
        let mut pt = POINT {
            x: x as i32,
            y: y as i32,
        };
        if ScreenToClient(hwnd as HWND, &mut pt) == 0 {
            None
        } else {
            Some((pt.x as i64, pt.y as i64))
        }
    }
}

pub fn client_point_to_screen(hwnd: i64, cx: i64, cy: i64) -> Option<(i64, i64)> {
    if hwnd == 0
        || !(i32::MIN as i64..=i32::MAX as i64).contains(&cx)
        || !(i32::MIN as i64..=i32::MAX as i64).contains(&cy)
    {
        return None;
    }
    unsafe {
        let mut pt = POINT {
            x: cx as i32,
            y: cy as i32,
        };
        if ClientToScreen(hwnd as HWND, &mut pt) == 0 {
            None
        } else {
            Some((pt.x as i64, pt.y as i64))
        }
    }
}

pub fn dpi_of(hwnd: i64) -> u32 {
    if hwnd == 0 {
        return 96;
    }
    unsafe { GetDpiForWindow(hwnd as HWND) }
}

pub fn scale_at_dpi(dpi: u32) -> f64 {
    dpi as f64 / 96.0
}

pub fn offset_point(origin: (i64, i64), p: (i64, i64)) -> (i64, i64) {
    (origin.0 + p.0, origin.1 + p.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn spec_parses_every_field() {
        let s = TargetSpec::parse(&json!({
            "hwnd": 4321,
            "pid": 99,
            "exe": "Notepad.EXE",
            "appId": "Microsoft.Windows.Notepad",
            "titleContains": "untitled",
            "className": "Notepad"
        }))
        .expect("object spec parses");
        assert_eq!(s.hwnd, Some(4321));
        assert_eq!(s.pid, Some(99));
        assert_eq!(s.exe.as_deref(), Some("Notepad.EXE"));
        assert_eq!(s.app_id.as_deref(), Some("Microsoft.Windows.Notepad"));
        assert_eq!(s.title_contains.as_deref(), Some("untitled"));
        assert_eq!(s.class_name.as_deref(), Some("Notepad"));
    }

    #[test]
    fn spec_rejects_unknown_and_empty() {
        let e = TargetSpec::parse(&json!({"windows": 1})).unwrap_err();
        assert_eq!(e.code, BAD);
        assert!(e.text().contains("unknown target field"), "{}", e.text());
        let e = TargetSpec::parse(&json!({})).unwrap_err();
        assert_eq!(e.code, BAD);
        assert!(e.text().contains("at least one"), "{}", e.text());
        let e = TargetSpec::parse(&json!(7)).unwrap_err();
        assert_eq!(e.code, BAD);
    }

    #[test]
    fn spec_accepts_selector_string_sugar() {
        let s = TargetSpec::parse(&json!("hwnd:1234")).unwrap();
        assert_eq!(s.hwnd, Some(1234));
        let s = TargetSpec::parse(&json!("exe:notepad.exe")).unwrap();
        assert_eq!(s.exe.as_deref(), Some("notepad.exe"));
        let s = TargetSpec::parse(&json!("title:Untitled")).unwrap();
        assert_eq!(s.title_contains.as_deref(), Some("Untitled"));
        let s = TargetSpec::parse(&json!("1234")).unwrap();
        assert_eq!(s.hwnd, Some(1234), "bare digits are an hwnd, as before");
    }

    #[test]
    fn spec_parses_stringified_object_target_not_as_title() {
        // G2 lock: {"hwnd":264014} arriving as a string must lock the hwnd,
        // not become titleContains={"hwnd":264014}.
        let s = TargetSpec::parse(&json!("{\"hwnd\":264014}")).unwrap();
        assert_eq!(s.hwnd, Some(264014));
        assert_eq!(s.title_contains, None);
        let s = TargetSpec::parse(&json!("{\"pid\":99,\"titleContains\":\"untitled\"}")).unwrap();
        assert_eq!(s.pid, Some(99));
        assert_eq!(s.title_contains.as_deref(), Some("untitled"));
        // A plain title string still falls back to title_contains.
        let s = TargetSpec::parse(&json!("Untitled - Notepad")).unwrap();
        assert_eq!(s.title_contains.as_deref(), Some("Untitled - Notepad"));
        assert_eq!(s.hwnd, None);
    }

    fn row(hwnd: i64, pid: u32, exe: &str, title: &str, class: &str) -> Row {
        Row {
            hwnd,
            pid,
            created: None,
            exe: exe.to_string(),
            title: title.to_string(),
            class: class.to_string(),
            app_id: None,
            host: None,
        }
    }

    #[test]
    fn matching_is_and_case_insensitive() {
        let r = row(1, 2, "notepad.exe", "Untitled - Notepad", "Notepad");
        let s = TargetSpec {
            exe: Some("NOTEPAD".to_string()),
            title_contains: Some("untitled".to_string()),
            class_name: Some("notepad".to_string()),
            pid: Some(2),
            ..TargetSpec::default()
        };
        assert!(s.matches_row(&r));
        let s = TargetSpec { pid: Some(3), ..s };
        assert!(!s.matches_row(&r), "every present field must match");
    }

    #[test]
    fn app_id_filter_requires_an_exact_store_value() {
        let mut r = row(1, 2, "app.exe", "t", "C");
        let s = TargetSpec {
            app_id: Some("Microsoft.Windows.Notepad".to_string()),
            ..TargetSpec::default()
        };
        assert!(!s.matches_row(&r), "no appId on the window -> no match");
        r.app_id = Some("microsoft.windows.notepad".to_string());
        assert!(s.matches_row(&r), "appId comparison is case-insensitive");
    }

    #[test]
    fn ambiguity_reports_candidates_and_never_picks_one() {
        let rows = vec![row(1, 2, "a.exe", "A", "C1"), row(3, 4, "a.exe", "B", "C2")];
        let mut spec = TargetSpec {
            exe: Some("a.exe".to_string()),
            ..TargetSpec::default()
        };
        let e = resolve_from(&spec, rows.clone()).expect_err("must be ambiguous");
        assert_eq!(e.code, AMBIGUOUS);
        let cands = e.candidates.clone().expect("candidate list");
        assert_eq!(cands.len(), 2);
        let m = e.to_map();
        assert_eq!(m["code"], json!(AMBIGUOUS));
        assert_eq!(m["candidates"].as_array().map(|a| a.len()), Some(2));

        spec.exe = Some("nope.exe".to_string());
        assert_eq!(resolve_from(&spec, rows.clone()).unwrap_err().code, GONE);
        spec.exe = Some("a.exe".to_string());
        spec.title_contains = Some("b".to_string());
        let one = resolve_from(&spec, rows).expect("case-insensitive single hit");
        assert_eq!(one.hwnd, 3);
    }

    #[test]
    fn hosted_frame_selector_binds_the_app_child() {
        let host = HostIdentity {
            hwnd: 10,
            pid: 20,
            created: 0,
            exe: "ApplicationFrameHost.exe".to_string(),
            title: "Host".to_string(),
            class: HOST_CLASS.to_string(),
        };
        let child = Row {
            hwnd: 11,
            pid: 21,
            created: None,
            exe: "app.exe".to_string(),
            title: "App".to_string(),
            class: APP_CLASS.to_string(),
            app_id: Some("Contoso.App".to_string()),
            host: Some(host.clone()),
        };
        let spec = TargetSpec {
            class_name: Some(HOST_CLASS.to_string()),
            ..TargetSpec::default()
        };
        assert!(spec.matches_row(&child), "frame class must match the pair");
        let spec = TargetSpec {
            app_id: Some("contoso.app".to_string()),
            ..TargetSpec::default()
        };
        assert!(spec.matches_row(&child), "appId names the child window");
        let got = resolve_from(&spec, vec![child.clone()]).expect("one hosted app");
        assert_eq!(got.hwnd, 11);
        assert_eq!(got.host.expect("host kept").hwnd, 10);
    }

    #[test]
    fn hosted_pair_revalidation_checks_the_frame_identity() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let host_hwnd = f.hwnd_i64();
        let spec = TargetSpec {
            hwnd: Some(host_hwnd),
            ..TargetSpec::default()
        };
        let base = lock(&spec).expect("fixture locks");
        let mut paired = base.clone();
        paired.host = Some(HostIdentity {
            hwnd: host_hwnd,
            pid: base.pid,
            created: base.created.wrapping_add(1),
            exe: base.exe.clone(),
            title: unsafe { crate::win_text(host_hwnd as HWND) },
            class: base.class.clone(),
        });
        let e = paired
            .revalidate()
            .expect_err("forged host must be refused");
        assert_eq!(e.code, GONE, "{}", e.text());
        assert!(e.text().contains("hosted frame"), "{}", e.text());
    }

    #[test]
    fn foreign_desktop_window_is_found_from_the_owner_thread() {
        let _g = crate::fixture::desktop();
        let desk = crate::private_desk::PrivateDesk::start().expect("private desk starts");
        let fx = desk
            .fixture(crate::private_desk::WindowKind::Paint)
            .expect("paint fixture on the private desktop");
        let owner_rows = rows();
        assert!(
            !owner_rows.iter().any(|r| r.hwnd == fx.hwnd),
            "owner enumeration must not see the private-desktop window"
        );
        let owner_set: std::collections::HashSet<i64> = owner_rows.iter().map(|r| r.hwnd).collect();
        let foreign = rows_foreign(&owner_set);
        assert!(
            foreign.iter().any(|r| r.hwnd == fx.hwnd),
            "foreign enumeration must find the private-desktop window"
        );
        let by_title = lock(&TargetSpec {
            title_contains: Some(fx.title.clone()),
            ..TargetSpec::default()
        })
        .expect("title lock resolves the foreign window");
        assert_eq!(by_title.hwnd, fx.hwnd);
        by_title.revalidate().expect("foreign lock revalidates");
        let by_hwnd = lock(&TargetSpec {
            hwnd: Some(fx.hwnd),
            ..TargetSpec::default()
        })
        .expect("hwnd lock resolves the foreign window");
        assert_eq!(by_hwnd.hwnd, fx.hwnd);
        // app_id_of above RPCs into the desk thread (property store); give
        // its queue a settle beat so the teardown desktop restore is not
        // raced (SetThreadDesktop ERROR_BUSY) under parallel test load.
        std::thread::sleep(std::time::Duration::from_millis(250));
        let proof = desk.close();
        assert!(proof.proven, "teardown proven: {proof:?}");
        println!("FOREIGN_DESKTOP_OK hwnd={} title={}", fx.hwnd, fx.title);
    }

    #[test]
    fn gone_and_bad_are_distinct_codes() {
        assert_eq!(TargetError::new(GONE, "x").text(), "target_gone: x");
        assert_eq!(TargetError::new(BAD, "y").text(), "bad_target: y");
    }

    #[test]
    fn coordinate_math_matches_the_documented_convention() {
        assert_eq!(offset_point((100, 50), (10, 20)), (110, 70));
        assert_eq!(offset_point((-1920, -10), (0, 0)), (-1920, -10));
        assert_eq!(scale_at_dpi(96), 1.0);
        assert_eq!(scale_at_dpi(144), 1.5);
        assert_eq!(scale_at_dpi(192), 2.0);
    }

    #[test]
    fn pid_reuse_with_a_different_creation_time_is_rejected() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let top = f.hwnd_i64();
        let spec = TargetSpec {
            hwnd: Some(top),
            ..TargetSpec::default()
        };
        let l = lock(&spec).expect("hwnd lock resolves");
        assert!(l.created != 0, "GetProcessTimes must yield a creation time");
        l.revalidate().expect("the real lock validates");
        let mut forged = l.clone();
        forged.created = l.created.wrapping_add(1);
        let e = forged
            .revalidate()
            .expect_err("a reused pid must be refused");
        assert_eq!(e.code, GONE, "{}", e.text());
        assert!(
            e.text().contains("creation time"),
            "the refusal must name the creation time: {}",
            e.text()
        );
        println!("PID_REUSE_OK created={} refusal={}", l.created, e.text());
    }

    #[test]
    fn live_lock_survives_the_target_being_backgrounded() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let top = f.hwnd_i64();
        let l = lock(&TargetSpec {
            hwnd: Some(top),
            ..TargetSpec::default()
        })
        .expect("fixture locks");
        let fg = crate::fixture::foreground_now();
        assert_ne!(
            fg, top,
            "the fixture must not be foreground for this proof to mean anything"
        );
        l.revalidate()
            .expect("a backgrounded target still validates (identity, not focus)");
        println!("LOCK_BACKGROUND_OK target={top} foreground={fg}");
    }

    #[test]
    fn live_app_id_resolves_through_the_property_store() {
        let mut sample: Option<(String, i64)> = None;
        for r in rows().into_iter().take(40) {
            if let Some(a) = app_id_of(r.hwnd) {
                if !a.trim().is_empty() {
                    sample = Some((a, r.hwnd));
                    break;
                }
            }
        }
        let Some((app_id, hwnd)) = sample else {
            println!("APPID_SKIP: no visible window exposes an AppUserModelID on this desktop");
            return;
        };
        let spec = TargetSpec {
            app_id: Some(app_id.clone()),
            ..TargetSpec::default()
        };
        match lock(&spec) {
            Ok(l) => {
                assert_eq!(
                    app_id_of(l.hwnd).as_deref(),
                    Some(app_id.as_str()),
                    "resolved window must carry the requested appId"
                );
                println!("APPID_OK appId={app_id} hwnd={}", l.hwnd);
            }
            Err(e) => {
                assert_eq!(e.code, AMBIGUOUS, "{}", e.text());
                assert!(e.candidates.is_some());
                println!(
                    "APPID_AMBIGUOUS_OK appId={app_id} hwnd={hwnd} ({})",
                    e.text()
                );
            }
        }
    }

    #[test]
    #[ignore = "target discovery enumerates owner-desktop windows only"]
    fn live_lock_resolves_and_revalidates_the_fixture() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let top = f.hwnd_i64();
        let fg_before = crate::fixture::foreground_now();
        let spec = TargetSpec {
            hwnd: Some(top),
            ..TargetSpec::default()
        };
        let l = lock(&spec).expect("hwnd lock resolves");
        assert_eq!(l.hwnd, top);
        assert_eq!(l.pid, std::process::id());
        l.revalidate().expect("fresh lock revalidates");

        let by_class = TargetSpec {
            pid: Some(std::process::id()),
            class_name: Some(l.class.clone()),
            ..TargetSpec::default()
        };
        let again = lock(&by_class).expect("pid + exact class resolves the fixture");
        assert_eq!(again.hwnd, top);

        let bad = TargetSpec {
            hwnd: Some(top),
            pid: Some(std::process::id() + 1),
            ..TargetSpec::default()
        };
        let e = lock(&bad).expect_err("hwnd + wrong pid must not resolve");
        assert_eq!(e.code, GONE, "{}", e.text());

        drop(f);
        let e = lock(&TargetSpec {
            hwnd: Some(top),
            ..TargetSpec::default()
        })
        .expect_err("destroyed hwnd is gone");
        assert_eq!(e.code, GONE);

        if fg_before != 0 {
            assert_eq!(
                crate::fixture::foreground_now(),
                fg_before,
                "resolution must never change the foreground window"
            );
        }
    }

    #[test]
    fn live_client_conversion_matches_client_to_screen() {
        let _g = crate::fixture::desktop();
        let f = crate::fixture::Fixture::private();
        let top = f.hwnd_i64();
        let rect = client_rect_screen(top).expect("client rect readable");
        let origin = screen_point_to_client(top, rect[0], rect[1]).expect("origin maps");
        assert_eq!(origin, (0, 0), "client rect origin maps to client (0,0)");
        for (cx, cy) in [(0, 0), (10, 10), (120, 24)] {
            let screen = client_point_to_screen(top, cx, cy).expect("client->screen");
            assert_eq!(
                screen,
                offset_point((rect[0], rect[1]), (cx, cy)),
                "ClientToScreen must equal origin + client point"
            );
            let back = screen_point_to_client(top, screen.0, screen.1).expect("screen->client");
            assert_eq!(back, (cx, cy), "round trip is exact");
        }
        assert!(dpi_of(top) >= 48, "DPI is readable for a real window");
    }
}
