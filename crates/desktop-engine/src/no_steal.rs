//! Attribution for the two resources a read-only desktop call must not touch:
//! the pointer and the foreground window.
//!
//! Both are process-global. `GetCursorPos` and `GetForegroundWindow` report
//! whoever last changed them, so a raw before/after equality check cannot say
//! *this process* did it. The first 100-attempt `desktop-capture` receipt
//! rejected 37 attempts for a pointer delta that no pointer-writing call in
//! this binary can produce: the owner's mouse moved during the measured window.
//! `tests/no_steal.rs` already treats the pointer as telemetry for that reason;
//! the benchmark gate demanded positional equality anyway.
//!
//! This module keeps the raw booleans (`cursorUnchanged`,
//! `foregroundUnchanged`) and adds the evidence needed to attribute a change:
//!
//! * `bannedImports` is the executable's own import table, read at runtime,
//!   MINUS the three opt-in writers. `optInImports` names those separately:
//!   `SetCursorPos`, `SendInput` and `SetForegroundWindow` are linked for the
//!   explicit `allow_cursor`/`allow_foreground` paths and the point guard.
//!   Every OTHER pointer/focus writer is banned, and a capture still fails
//!   closed if a banned one appears or the table is unreadable.
//! * `inputTickBefore/After` come from `GetLastInputInfo`. A changed tick
//!   proves input occurred somewhere in the session; another application's
//!   `SendInput` also advances it. The 32-bit counter wraps about every 49.7
//!   days; a backward sample is unreadable and is reported as `defect`.
//! * `cursorAttribution` names the verdict from four facts: the position
//!   delta, the session input tick, whether this call delivered input, and
//!   whether another delivery of ours overlapped this window. `session-input`
//!   and `foreign-move` name what is proven, not who moved the pointer.
//!   `externalInput` stays a boolean meaning "not us". This block is
//!   POINTER-ONLY; foreground changes are reported in `noSteal.foreground`.
//! * `cursorUnchanged` means "this call did not move the pointer", not raw
//!   position equality. The raw before/after positions stay in the pointer
//!   block.
//! * `stolen` is true only when the new foreground belongs to this process or
//!   the locked target became foreground. A third party's window is an external
//!   change, the same classification `tests/no_steal.rs` applies.
//!
//! Nothing here suppresses a measurement: the raw samples stay in the payload.

use serde_json::{Map, Value};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

/// APIs that can move the pointer or take the foreground. The capture and
/// element paths must link none of them; `banned_imports()` reads the running
/// executable's import table and reports any that appear.
/// The three writers reachable only behind a top-level opt-in flag. They are
/// reported, not hidden: an empty `bannedImports` no longer means the process
/// has no pointer writer, it means every writer it has is an opt-in one.
const OPT_IN: &[&str] = &["SendInput", "SetCursorPos", "SetForegroundWindow"];

pub const BANNED: &[&str] = &[
    "mouse_event",
    "keybd_event",
    "SetPhysicalCursorPos",
    "BringWindowToTop",
    "SetActiveWindow",
    "SwitchToThisWindow",
    "AttachThreadInput",
    "SetFocus",
    "FlashWindow",
    "FlashWindowEx",
    "MessageBeep",
    "MessageBoxA",
    "MessageBoxW",
    "SetCapture",
    "ReleaseCapture",
];

#[derive(Clone, Debug)]
pub struct Audit {
    /// True when the import table was read; a parse failure is reported, never
    /// treated as a clean audit.
    pub ok: bool,
    pub banned: Vec<String>,
    /// Pointer/focus writers that ARE linked, reachable only via opt-in.
    pub opt_in: Vec<String>,
    pub error: Option<String>,
}

static AUDIT: OnceLock<Audit> = OnceLock::new();

/// The import-table audit for the running executable, computed once.
pub fn banned_imports() -> &'static Audit {
    AUDIT.get_or_init(|| match std::env::current_exe() {
        Ok(path) => match std::fs::read(&path) {
            Ok(bytes) => match pe_import_names(&bytes) {
                Ok(names) => {
                    let mut banned: Vec<String> = Vec::new();
                    let mut opt_in: Vec<String> = Vec::new();
                    for name in names {
                        if OPT_IN.iter().any(|b| b.eq_ignore_ascii_case(&name)) {
                            opt_in.push(name);
                        } else if BANNED.iter().any(|b| b.eq_ignore_ascii_case(&name)) {
                            banned.push(name);
                        }
                    }
                    banned.sort();
                    banned.dedup();
                    opt_in.sort();
                    opt_in.dedup();
                    Audit {
                        ok: true,
                        banned,
                        opt_in,
                        error: None,
                    }
                }
                Err(e) => Audit {
                    ok: false,
                    banned: Vec::new(),
                    opt_in: Vec::new(),
                    error: Some(format!("cannot parse the executable's import table: {e}")),
                },
            },
            Err(e) => Audit {
                ok: false,
                banned: Vec::new(),
                opt_in: Vec::new(),
                error: Some(format!(
                    "cannot read the executable for the import audit: {e}"
                )),
            },
        },
        Err(e) => Audit {
            ok: false,
            banned: Vec::new(),
            opt_in: Vec::new(),
            error: Some(format!(
                "cannot locate the executable for the import audit: {e}"
            )),
        },
    })
}

fn cursor() -> Option<(i64, i64)> {
    let mut pt = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    unsafe { (GetCursorPos(&mut pt) != 0).then_some((pt.x as i64, pt.y as i64)) }
}

/// Session-wide input tick. Public so integration tests can sample the same
/// counter the payload reports.
pub fn input_tick() -> Option<u32> {
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    unsafe { (GetLastInputInfo(&mut info) != 0).then_some(info.dwTime) }
}

/// Whether the session input tick changed between two samples. `None` means
/// unreadable or wrap-ambiguous: `GetLastInputInfo` is a 32-bit millisecond
/// counter that wraps about every 49.7 days, so a lower later value can be a
/// wrap with no input rather than a real tick change. Attribution must not be
/// claimed from an ambiguous tick.
pub fn input_tick_change(before: Option<u32>, after: Option<u32>) -> Option<bool> {
    match (before, after) {
        (Some(b), Some(a)) if a >= b => Some(a != b),
        _ => None,
    }
}

/// The six pointer verdicts. These names are published in
/// `noSteal.pointer.cursorAttribution`; `externalInput` stays a boolean and
/// never names an actor. `Ambiguous` is a normal concurrency outcome, not a
/// contradiction: another delivery of ours overlapped this window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerAttribution {
    Unchanged,
    Ours,
    SessionInput,
    ForeignMove,
    Ambiguous,
    Defect,
}

impl PointerAttribution {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unchanged => "unchanged",
            Self::Ours => "ours",
            Self::SessionInput => "session-input",
            Self::ForeignMove => "foreign-move",
            Self::Ambiguous => "ambiguous",
            Self::Defect => "defect",
        }
    }
}

/// Process-wide delivery epoch. The broader scope is deliberate: when a
/// private-desktop delivery and a visible-cursor delivery disagree, a false
/// `Ambiguous` costs availability while a missed overlap restores the bug.
static DELIVERY_EPOCH: AtomicU64 = AtomicU64::new(0);
thread_local! {
    /// Deliveries stamped by this thread, so a call's own bump is not an overlap.
    static OWN_DELIVERIES: Cell<u64> = const { Cell::new(0) };
}

/// Reading taken before a measured window opens.
#[derive(Clone, Copy, Debug)]
pub struct DeliveryMark {
    epoch: u64,
    own: u64,
}

/// Stamp one input delivery. The pointer I/O wrapper calls this BEFORE the
/// Win32 call, so a delivery that finishes after another call's sample is
/// still visible to that call. A restore move does not stamp: it returns the
/// pointer to the position it already had.
pub fn stamp_delivery() {
    DELIVERY_EPOCH.fetch_add(1, Ordering::SeqCst);
    OWN_DELIVERIES.with(|n| n.set(n.get() + 1));
}

pub fn delivery_epoch() -> u64 {
    DELIVERY_EPOCH.load(Ordering::SeqCst)
}

pub fn delivery_mark() -> DeliveryMark {
    DeliveryMark {
        epoch: DELIVERY_EPOCH.load(Ordering::SeqCst),
        own: OWN_DELIVERIES.with(|n| n.get()),
    }
}

impl PointerFacts {
    /// One-line fact dump for test diagnostics; no attribution claim.
    pub fn describe(&self) -> String {
        format!(
            "delta={} tick_changed={:?} ours={} restored={} overlap={}",
            self.delta, self.tick_changed, self.ours, self.cursor_restored, self.overlap
        )
    }
}

impl DeliveryMark {
    /// True when a delivery other than this thread's own changed the epoch.
    pub fn overlapped(self) -> bool {
        let now = delivery_mark();
        now.epoch.wrapping_sub(self.epoch) > now.own.wrapping_sub(self.own)
    }
}

/// Raw evidence for the one fact assembler. Fields are explicit so a test can
/// inject fact combinations without a desktop, through the pure seam.
#[derive(Clone, Copy, Debug)]
pub struct PointerEvidence {
    pub cursor_before: Option<(i64, i64)>,
    pub cursor_after: Option<(i64, i64)>,
    pub tick_before: Option<u32>,
    pub tick_after: Option<u32>,
    /// Authoritative `cursorMoved`, published by `do` only.
    pub cursor_moved: Option<bool>,
    /// Authoritative `cursorRestored`, published by `do` only; null is None.
    pub cursor_restored: Option<bool>,
    /// Fallback delivery counters, read only when `cursorMoved` is absent.
    pub delivered: bool,
    /// Fact 3 = this call delivered, fact 4 = another of ours delivered, tick = the session saw input at all. That is three independent questions.
    pub overlap: bool,
}

impl PointerEvidence {
    /// Read the authoritative fields when a tool publishes them. Read-only
    /// tools publish neither, so their counters (always zero) are the fallback.
    pub fn from_payload(
        payload: &Map<String, Value>,
        cursor_before: Option<(i64, i64)>,
        cursor_after: Option<(i64, i64)>,
        tick_before: Option<u32>,
        tick_after: Option<u32>,
        overlap: bool,
    ) -> Self {
        Self {
            cursor_before,
            cursor_after,
            tick_before,
            tick_after,
            cursor_moved: payload.get("cursorMoved").and_then(Value::as_bool),
            cursor_restored: payload.get("cursorRestored").and_then(Value::as_bool),
            delivered: delivered_input(payload),
            overlap,
        }
    }
}

/// The only `PointerFacts` constructor. Fields are private, so a second fact
/// assembler cannot be written outside this function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointerFacts {
    delta: bool,
    tick_changed: Option<bool>,
    ours: bool,
    cursor_restored: bool,
    overlap: bool,
}

/// Assemble facts from raw evidence. `cursorMoved` / `cursorRestored` win where
/// they exist because they cover every pointer write, including absolute moves
/// and failed restores that the counters never saw. Only when neither field is
/// present do the counters stand in for `ours`, and position equality stands
/// in for `cursor_restored`.
pub fn assemble_pointer_facts(e: PointerEvidence) -> PointerFacts {
    let readable = e.cursor_before.is_some() && e.cursor_after.is_some();
    let positional_delta = readable && e.cursor_before != e.cursor_after;
    let ours = e.cursor_moved.unwrap_or(e.delivered);
    let delta = e.cursor_moved.unwrap_or(positional_delta);
    let cursor_restored = e
        .cursor_restored
        .unwrap_or(!delta || !ours || e.cursor_before == e.cursor_after);
    PointerFacts {
        delta,
        tick_changed: input_tick_change(e.tick_before, e.tick_after),
        ours,
        cursor_restored,
        overlap: e.overlap,
    }
}

/// Pure attribution. No desktop call, no global state, no dependency on the
/// caller's threading: tests exercise every fact combination through this
/// seam. `Ambiguous` is checked before every label, so no confident verdict
/// can come from a default branch when another delivery overlapped.
pub fn classify_pointer(facts: PointerFacts) -> PointerAttribution {
    if facts.overlap {
        return PointerAttribution::Ambiguous;
    }
    if !facts.delta {
        return if facts.cursor_restored {
            PointerAttribution::Unchanged
        } else {
            PointerAttribution::Defect
        };
    }
    if facts.tick_changed.is_none() {
        // A backward tick may be a 32-bit wrap, so `tick_changed` is unknown.
        return PointerAttribution::Defect;
    }
    if facts.ours {
        return if facts.cursor_restored {
            PointerAttribution::Ours
        } else {
            PointerAttribution::Defect
        };
    }
    // Both remaining branches are explicit; no confident label comes from a
    // fallback branch.
    match facts.tick_changed {
        Some(true) => PointerAttribution::SessionInput,
        Some(false) => PointerAttribution::ForeignMove,
        None => PointerAttribution::Defect,
    }
}

/// `externalInput` means "not us". It stays boolean; `cursorAttribution`
/// carries the explicit label. Ambiguous and Defect never claim external input.
pub fn pointer_external_input(attribution: PointerAttribution) -> bool {
    matches!(
        attribution,
        PointerAttribution::SessionInput | PointerAttribution::ForeignMove
    )
}

/// POINTER-ONLY: true means "this call did not move the pointer". A foreign or
/// session move is unchanged for us; the raw before/after positions stay in
/// the pointer block. Ambiguous did not move it either; Defect is unproven.
pub fn pointer_cursor_unchanged(facts: PointerFacts) -> bool {
    match classify_pointer(facts) {
        PointerAttribution::Defect => false,
        PointerAttribution::Unchanged
        | PointerAttribution::Ours
        | PointerAttribution::SessionInput
        | PointerAttribution::ForeignMove
        | PointerAttribution::Ambiguous => true,
    }
}

/// Test policy: fail for an ambiguous overlap, our own unrestored move and an
/// unproven combination. Skip only for an attributed non-ours move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerTestDecision {
    Proceed,
    Skip(&'static str),
    Fail(&'static str),
}

pub fn pointer_test_decision(facts: PointerFacts) -> PointerTestDecision {
    // Keep the negative check reachable even though an unrestored own move is
    // published as `defect`: our movement must never take a skip path.
    if facts.delta && facts.ours && !facts.cursor_restored {
        return PointerTestDecision::Fail(
            "ours: our input moved the pointer and it was not restored",
        );
    }
    match classify_pointer(facts) {
        PointerAttribution::SessionInput => PointerTestDecision::Skip(
            "session-input: input occurred in the session; we did not deliver it and the source is unidentified"
        ),
        PointerAttribution::ForeignMove => PointerTestDecision::Skip(
            "foreign-move: the pointer moved without session input; we did not cause it and the process is unidentified"
        ),
        PointerAttribution::Ambiguous => PointerTestDecision::Fail(
            "ambiguous: another delivery of ours overlapped this window; no label is claimed"
        ),
        PointerAttribution::Ours | PointerAttribution::Unchanged => PointerTestDecision::Proceed,
        PointerAttribution::Defect => {
            PointerTestDecision::Fail("defect: the four facts do not prove attribution")
        }
    }
}

/// True when this call itself delivered input. The two counters are published
/// by the burst path; read-only callers omit them and report `ours: false`.
fn delivered_input(payload: &Map<String, Value>) -> bool {
    ["sendinput_calls", "events"].iter().any(|key| {
        payload
            .get(*key)
            .and_then(Value::as_u64)
            .is_some_and(|count| count > 0)
    })
}

/// The state sampled before a read-only desktop call, finished after it.
pub struct Evidence {
    foreground_before: i64,
    cursor_before: Option<(i64, i64)>,
    input_before: Option<u32>,
    mark: DeliveryMark,
}

impl Evidence {
    /// `foreground_before` and `cursor_before` are supplied by the caller so
    /// each call site keeps its own test seam; the input tick has no seam.
    pub fn begin(foreground_before: i64, cursor_before: Option<(i64, i64)>) -> Self {
        Self {
            foreground_before,
            cursor_before,
            input_before: input_tick(),
            mark: delivery_mark(),
        }
    }

    /// Sample the same way `begin` did, for callers that need a fresh reading
    /// (the desktop capture names the cursor at return).
    pub fn cursor_now() -> Option<(i64, i64)> {
        cursor()
    }

    pub fn finish(
        self,
        foreground_after: i64,
        cursor_after: Option<(i64, i64)>,
        target: i64,
        payload: &mut Map<String, Value>,
    ) {
        let input_after = input_tick();
        // The raw inequality stays in the payload for compatibility. The
        // classifier uses `input_tick_change`, which rejects a wrap.
        let input_during = matches!((self.input_before, input_after), (Some(a), Some(b)) if a != b);

        let readable = self.cursor_before.is_some() && cursor_after.is_some();
        let moved = readable && self.cursor_before != cursor_after;
        let facts = assemble_pointer_facts(PointerEvidence::from_payload(
            payload,
            self.cursor_before,
            cursor_after,
            self.input_before,
            input_after,
            self.mark.overlapped(),
        ));
        let attribution = classify_pointer(facts);

        let fg_moved = foreground_after != self.foreground_before;
        let after_pid = if foreground_after != 0 {
            crate::pid_of(foreground_after as windows_sys::Win32::Foundation::HWND)
        } else {
            0
        };
        let after_owned = after_pid == std::process::id();
        let target_was_foreground = target != 0 && self.foreground_before == target;
        let target_is_foreground = target != 0 && foreground_after == target;
        let target_activated = target_is_foreground && !target_was_foreground;
        let stolen = fg_moved && (after_owned || target_activated);
        let fg_external = fg_moved && !stolen;

        payload.insert(
            "cursorUnchanged".to_string(),
            Value::from(pointer_cursor_unchanged(facts)),
        );
        payload.insert("foregroundUnchanged".to_string(), Value::from(!fg_moved));

        let audit = banned_imports();
        let mut ns = Map::new();
        ns.insert("audited".to_string(), Value::from(audit.ok));
        if let Some(e) = &audit.error {
            ns.insert("auditError".to_string(), Value::from(e.clone()));
        }
        ns.insert(
            "bannedImports".to_string(),
            Value::from(audit.banned.clone()),
        );
        ns.insert(
            "optInImports".to_string(),
            Value::from(audit.opt_in.clone()),
        );

        let mut pointer = Map::new();
        pointer.insert("readable".to_string(), Value::from(readable));
        pointer.insert("before".to_string(), pair(self.cursor_before));
        pointer.insert("after".to_string(), pair(cursor_after));
        pointer.insert("inputTickBefore".to_string(), opt_u32(self.input_before));
        pointer.insert("inputTickAfter".to_string(), opt_u32(input_after));
        pointer.insert("inputDuringCall".to_string(), Value::from(input_during));
        pointer.insert("moved".to_string(), Value::from(moved));
        pointer.insert(
            "externalInput".to_string(),
            Value::from(pointer_external_input(attribution)),
        );
        pointer.insert(
            "cursorAttribution".to_string(),
            Value::from(attribution.as_str()),
        );
        ns.insert("pointer".to_string(), Value::Object(pointer));

        let mut foreground = Map::new();
        foreground.insert("before".to_string(), Value::from(self.foreground_before));
        foreground.insert("after".to_string(), Value::from(foreground_after));
        foreground.insert("afterPid".to_string(), Value::from(after_pid as i64));
        foreground.insert(
            "afterExe".to_string(),
            if after_pid == 0 {
                Value::Null
            } else {
                Value::from(crate::exe_of_pid(after_pid))
            },
        );
        foreground.insert(
            "afterOwnedByThisProcess".to_string(),
            Value::from(after_owned),
        );
        foreground.insert("target".to_string(), Value::from(target));
        foreground.insert(
            "targetWasForeground".to_string(),
            Value::from(target_was_foreground),
        );
        foreground.insert(
            "targetIsForeground".to_string(),
            Value::from(target_is_foreground),
        );
        foreground.insert("targetActivated".to_string(), Value::from(target_activated));
        foreground.insert("moved".to_string(), Value::from(fg_moved));
        foreground.insert("externalChange".to_string(), Value::from(fg_external));
        foreground.insert("stolen".to_string(), Value::from(stolen));
        ns.insert("foreground".to_string(), Value::Object(foreground));

        ns.insert("stolen".to_string(), Value::from(stolen));
        payload.insert("noSteal".to_string(), Value::Object(ns));
    }
}

fn pair(value: Option<(i64, i64)>) -> Value {
    match value {
        Some((x, y)) => Value::from(vec![Value::from(x), Value::from(y)]),
        None => Value::Null,
    }
}

fn opt_u32(value: Option<u32>) -> Value {
    match value {
        Some(v) => Value::from(v),
        None => Value::Null,
    }
}

fn u16le(bytes: &[u8], at: usize) -> Result<u16, String> {
    let chunk = bytes
        .get(at..at + 2)
        .ok_or_else(|| format!("u16 read past the end at {at:#x}"))?;
    Ok(u16::from_le_bytes([chunk[0], chunk[1]]))
}

fn u32le(bytes: &[u8], at: usize) -> Result<u32, String> {
    let chunk = bytes
        .get(at..at + 4)
        .ok_or_else(|| format!("u32 read past the end at {at:#x}"))?;
    Ok(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
}

fn u64le(bytes: &[u8], at: usize) -> Result<u64, String> {
    let chunk = bytes
        .get(at..at + 8)
        .ok_or_else(|| format!("u64 read past the end at {at:#x}"))?;
    Ok(u64::from_le_bytes([
        chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
    ]))
}

/// Every function name in a PE file's import table. Names only: the imported
/// module (USER32.dll, …) is not part of the answer.
fn pe_import_names(bytes: &[u8]) -> Result<Vec<String>, String> {
    if bytes.len() < 0x40 || &bytes[0..2] != b"MZ" {
        return Err("no MZ header".to_string());
    }
    let pe = u32le(bytes, 0x3c)? as usize;
    if bytes.get(pe..pe + 4) != Some(b"PE\0\0") {
        return Err("no PE signature".to_string());
    }
    let coff = pe + 4;
    let section_count = u16le(bytes, coff + 2)? as usize;
    let optional_size = u16le(bytes, coff + 16)? as usize;
    let optional = coff + 20;
    let magic = u16le(bytes, optional)?;
    let directories = match magic {
        0x10b => optional + 96,
        0x20b => optional + 112,
        other => return Err(format!("unknown optional-header magic {other:#x}")),
    };
    let import_rva = u32le(bytes, directories + 8)? as usize;
    if import_rva == 0 {
        return Ok(Vec::new());
    }

    let section_table = optional + optional_size;
    let mut sections: Vec<(usize, usize, usize)> = Vec::with_capacity(section_count);
    for index in 0..section_count {
        let at = section_table + index * 40;
        let virtual_size = u32le(bytes, at + 8)? as usize;
        let virtual_address = u32le(bytes, at + 12)? as usize;
        let raw_size = u32le(bytes, at + 16)? as usize;
        let raw_pointer = u32le(bytes, at + 20)? as usize;
        sections.push((virtual_address, virtual_size.max(raw_size), raw_pointer));
    }
    let map = |rva: usize| -> Result<usize, String> {
        for (address, size, raw) in &sections {
            if rva >= *address && rva < address + size {
                return Ok(raw + (rva - address));
            }
        }
        if rva < bytes.len() {
            Ok(rva)
        } else {
            Err(format!("rva {rva:#x} is outside the image"))
        }
    };

    let thunk_size = if magic == 0x20b { 8 } else { 4 };
    let mut names = Vec::new();
    let mut descriptor = map(import_rva)?;
    for _ in 0..4096 {
        let original_thunk = u32le(bytes, descriptor)? as usize;
        let name_rva = u32le(bytes, descriptor + 12)? as usize;
        let first_thunk = u32le(bytes, descriptor + 16)? as usize;
        if original_thunk == 0 && name_rva == 0 && first_thunk == 0 {
            break;
        }
        let thunks = if original_thunk != 0 {
            original_thunk
        } else {
            first_thunk
        };
        let mut thunk = map(thunks)?;
        for _ in 0..65536 {
            let value = if thunk_size == 8 {
                u64le(bytes, thunk)?
            } else {
                u32le(bytes, thunk)? as u64
            };
            if value == 0 {
                break;
            }
            let by_ordinal = value >> (thunk_size * 8 - 1);
            if by_ordinal == 0 {
                let name_at = map(value as usize)?;
                let _hint = u16le(bytes, name_at)?;
                let start = name_at + 2;
                let mut end = start;
                while end < bytes.len() && bytes[end] != 0 {
                    end += 1;
                }
                if end == bytes.len() {
                    return Err("unterminated import name".to_string());
                }
                if let Ok(name) = std::str::from_utf8(&bytes[start..end]) {
                    names.push(name.to_string());
                }
            }
            thunk += thunk_size;
        }
        descriptor += 20;
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The running test binary imports user32 through the same library as
    /// the product. Only the three opt-in writers may appear: everything
    /// else that can move the pointer or steal focus must be absent.
    #[test]
    fn the_running_binary_links_only_the_opt_in_pointer_writers() {
        let audit = banned_imports();
        assert!(
            audit.ok,
            "the import audit must succeed, not pass silently: {:?}",
            audit.error
        );
        assert!(
            audit.banned.is_empty(),
            "banned imports present: {:?}",
            audit.banned
        );
        assert_eq!(
            audit.opt_in,
            vec![
                "SendInput".to_string(),
                "SetCursorPos".to_string(),
                "SetForegroundWindow".to_string()
            ],
            "exactly the opt-in writers must be linked, and reported honestly"
        );
        for name in OPT_IN {
            assert!(
                !BANNED.contains(name),
                "opt-in writer must not also be banned"
            );
        }
    }

    #[test]
    fn a_non_pe_file_is_a_typed_error_not_an_empty_audit() {
        let error = pe_import_names(b"not a portable executable").expect_err("must refuse");
        assert!(error.contains("MZ"), "{error}");
    }

    /// `GetLastInputInfo` is the attribution source. If it stops working on a
    /// real session the gate should fail closed, so the sample must be present
    /// here rather than silently null on the owner's desktop.
    #[test]
    fn the_input_tick_is_readable_on_a_live_session() {
        let tick = input_tick();
        assert!(tick.is_some(), "GetLastInputInfo failed");
    }

    /// All five verdicts come from synthetic facts only: no desktop required.
    /// Build facts directly in tests only. Production has one assembler; the
    /// `#[cfg(test)]` mask lets the guard test ignore this constructor.
    fn facts(
        delta: bool,
        tick: Option<bool>,
        ours: bool,
        restored: bool,
        overlap: bool,
    ) -> PointerFacts {
        PointerFacts {
            delta,
            tick_changed: tick,
            ours,
            cursor_restored: restored,
            overlap,
        }
    }

    /// All 16 combinations of the four public facts. The restore fact is held
    /// at true (a successful restore, or no restore needed); the unrestored
    /// negative case has its own test. Unreachable rows are named in the
    /// report and still have a deterministic label.
    #[test]
    fn classify_pointer_covers_sixteen_fact_combinations() {
        for delta in [false, true] {
            for tick in [false, true] {
                for ours in [false, true] {
                    for overlap in [false, true] {
                        let f = facts(delta, Some(tick), ours, true, overlap);
                        let want = if overlap {
                            PointerAttribution::Ambiguous
                        } else if !delta {
                            PointerAttribution::Unchanged
                        } else if ours {
                            PointerAttribution::Ours
                        } else if tick {
                            PointerAttribution::SessionInput
                        } else {
                            PointerAttribution::ForeignMove
                        };
                        assert_eq!(
                            classify_pointer(f),
                            want,
                            "delta={delta} tick={tick} ours={ours} overlap={overlap}"
                        );
                    }
                }
            }
        }
        assert_eq!(
            input_tick_change(Some(u32::MAX - 1), Some(1)),
            None,
            "a wrapped tick is ambiguous"
        );
        assert_eq!(input_tick_change(Some(10), Some(10)), Some(false));
        assert_eq!(input_tick_change(Some(10), Some(41)), Some(true));
    }

    #[test]
    fn ambiguous_never_restores_or_claims_an_owner() {
        let f = facts(true, Some(true), false, true, true);
        let attribution = classify_pointer(f);
        assert_eq!(attribution, PointerAttribution::Ambiguous);
        assert_eq!(attribution.as_str(), "ambiguous");
        assert!(
            !pointer_external_input(attribution),
            "ambiguity must not claim a mover"
        );
        assert!(
            pointer_cursor_unchanged(f),
            "this call did not move the pointer: ambiguous stays unchanged"
        );
        assert_eq!(
            pointer_test_decision(f),
            PointerTestDecision::Fail(
                "ambiguous: another delivery of ours overlapped this window; no label is claimed"
            ),
            "ambiguity fails; it never skips and never restores"
        );
    }

    #[test]
    fn five_original_outcomes_never_become_ambiguous() {
        for (f, want) in [
            (
                facts(false, Some(false), false, true, false),
                PointerAttribution::Unchanged,
            ),
            (
                facts(true, Some(true), true, true, false),
                PointerAttribution::Ours,
            ),
            (
                facts(true, Some(true), false, true, false),
                PointerAttribution::SessionInput,
            ),
            (
                facts(true, Some(false), false, true, false),
                PointerAttribution::ForeignMove,
            ),
            (
                facts(true, Some(false), true, false, false),
                PointerAttribution::Defect,
            ),
        ] {
            assert_eq!(classify_pointer(f), want, "facts: {f:?}");
        }
    }

    #[test]
    fn external_pointer_motion_without_our_input_sets_external_input() {
        let f = facts(true, Some(false), false, true, false);
        let attribution = classify_pointer(f);
        eprintln!(
            "SKIP attribution={} delta={} tick_changed={:?} ours={} restored={} overlap={}",
            attribution.as_str(),
            f.delta,
            f.tick_changed,
            f.ours,
            f.cursor_restored,
            f.overlap
        );
        assert_eq!(attribution, PointerAttribution::ForeignMove);
        assert_eq!(attribution.as_str(), "foreign-move");
        assert!(pointer_external_input(attribution));
        assert!(pointer_cursor_unchanged(f));
        assert!(matches!(
            pointer_test_decision(f),
            PointerTestDecision::Skip(_)
        ));
    }

    #[test]
    fn our_own_input_move_still_fails_the_restore_proof() {
        let f = facts(true, Some(true), true, false, false);
        let attribution = classify_pointer(f);
        assert_eq!(attribution, PointerAttribution::Defect);
        assert!(!pointer_external_input(attribution));
        assert!(!pointer_cursor_unchanged(f));
        assert_eq!(
            pointer_test_decision(f),
            PointerTestDecision::Fail("ours: our input moved the pointer and it was not restored")
        );
        let defect = facts(true, None, false, true, false);
        assert_eq!(
            pointer_test_decision(defect),
            PointerTestDecision::Fail("defect: the four facts do not prove attribution")
        );
        let restored = facts(true, Some(true), true, true, false);
        assert_eq!(classify_pointer(restored), PointerAttribution::Ours);
        assert_eq!(
            pointer_test_decision(restored),
            PointerTestDecision::Proceed
        );
    }

    #[test]
    fn assembler_prefers_authoritative_fields_over_counters() {
        let mut payload = Map::new();
        payload.insert("sendinput_calls".to_string(), Value::from(0));
        payload.insert("events".to_string(), Value::from(0));
        payload.insert("cursorMoved".to_string(), Value::from(true));
        payload.insert("cursorRestored".to_string(), Value::from(false));
        let f = assemble_pointer_facts(PointerEvidence::from_payload(
            &payload,
            Some((1, 1)),
            Some((2, 2)),
            Some(10),
            Some(11),
            false,
        ));
        assert_eq!(
            pointer_test_decision(f),
            PointerTestDecision::Fail("ours: our input moved the pointer and it was not restored"),
            "cursorMoved reaches the negative case even with zero counters: {f:?}"
        );
        let mut restored = payload.clone();
        restored.insert("cursorRestored".to_string(), Value::from(true));
        let f = assemble_pointer_facts(PointerEvidence::from_payload(
            &restored,
            Some((1, 1)),
            Some((1, 1)),
            Some(10),
            Some(11),
            false,
        ));
        assert_eq!(classify_pointer(f), PointerAttribution::Ours, "{f:?}");
        assert!(pointer_cursor_unchanged(f));
    }
}
