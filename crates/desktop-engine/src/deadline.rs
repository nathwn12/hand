use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

pub(crate) const UIA_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const CAPTURE_TIMEOUT: Duration = Duration::from_secs(10);
const MIN_TIMEOUT: Duration = Duration::from_millis(50);
const MAX_TIMEOUT: Duration = Duration::from_secs(120);

/// K35/C115/C116: measured per-family op-latency EMA (ms, 0 = no sample).
/// The derived default follows the last-N op latency times headroom;
/// the env override becomes a ceiling on the derived value, not the
/// default itself. Error text already echoes the effective ms.
static RTT_EMA_MS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static RTT_SAMPLES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

pub(crate) fn note_op_latency(f: Family, ms: u64) {
    let i = f.idx();
    let prev = RTT_EMA_MS[i].load(Ordering::Relaxed);
    let next = if prev == 0 {
        ms
    } else {
        (prev * 7 + ms.max(1)) / 8
    };
    RTT_EMA_MS[i].store(next, Ordering::Relaxed);
    RTT_SAMPLES[i].fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn measured_rtt_ms(f: Family) -> u64 {
    RTT_EMA_MS[f.idx()].load(Ordering::Relaxed)
}

/// Derived default: 8x measured RTT + 250ms, floored at 500ms, capped
/// at MAX_TIMEOUT. With no sample yet, the family default stands.
pub(crate) fn derived_default(f: Family) -> Duration {
    let rtt = measured_rtt_ms(f);
    if rtt == 0 {
        return f.default_limit();
    }
    Duration::from_millis((rtt * 8 + 250).clamp(500, MAX_TIMEOUT.as_millis() as u64))
}

/// Effective limit: derived default, with a valid env value acting as
/// a ceiling (min of the two). Garbage env is ignored (typed parse
/// stays in parse_limit for the clamp contract).
pub(crate) fn effective_limit_ms(f: Family) -> u64 {
    let derived = derived_default(f);
    match std::env::var(f.limit_var()).ok() {
        Some(raw) => {
            let env = parse_limit(Some(&raw), derived);
            let env_ms = env.as_millis() as u64;
            if raw.trim().parse::<u64>().is_ok() {
                derived.as_millis().min(env_ms as u128) as u64
            } else {
                derived.as_millis() as u64
            }
        }
        None => derived.as_millis() as u64,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Family {
    Uia,
    Capture,
}

impl Family {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Family::Uia => "uia_timeout",
            Family::Capture => "capture_timeout",
        }
    }

    fn default_limit(self) -> Duration {
        match self {
            Family::Uia => UIA_TIMEOUT,
            Family::Capture => CAPTURE_TIMEOUT,
        }
    }

    fn limit_var(self) -> &'static str {
        match self {
            Family::Uia => "PUPPET_UIA_TIMEOUT_MS",
            Family::Capture => "PUPPET_CAPTURE_TIMEOUT_MS",
        }
    }

    fn stall_var(self) -> &'static str {
        match self {
            Family::Uia => "PUPPET_TEST_STALL_UIA_MS",
            Family::Capture => "PUPPET_TEST_STALL_CAPTURE_MS",
        }
    }

    fn idx(self) -> usize {
        match self {
            Family::Uia => 0,
            Family::Capture => 1,
        }
    }

    fn stall_armed(self) -> &'static AtomicBool {
        static UIA: AtomicBool = AtomicBool::new(true);
        static CAPTURE: AtomicBool = AtomicBool::new(true);
        match self {
            Family::Uia => &UIA,
            Family::Capture => &CAPTURE,
        }
    }
}

pub(crate) fn timeout_text(f: Family, op: &str, limit: Duration) -> String {
    format!(
        "error: {}: {} did not return within {}ms: the target's UI thread is not \
         responding; retry, or capture the desktop instead. The abandoned call may \
         still complete, so its effect is unverified.",
        f.code(),
        op,
        limit.as_millis()
    )
}

fn parse_limit(raw: Option<&str>, default: Duration) -> Duration {
    match raw.map(str::trim).and_then(|s| s.parse::<u64>().ok()) {
        Some(ms) => Duration::from_millis(ms).clamp(MIN_TIMEOUT, MAX_TIMEOUT),
        None => default,
    }
}

pub(crate) fn limit(f: Family) -> Duration {
    Duration::from_millis(effective_limit_ms(f))
}

/// Per-op RTT samples (K35/C115): ops in one family have wildly
/// different costs (a pattern activate is ~ms; a full element walk
/// can exceed 500ms cold), so a single family EMA lets cheap ops
/// starve expensive ones. Enforcement uses per-op EMAs; an op with
/// no sample yet stands at the family default.
type OpRttMap = std::collections::HashMap<(u8, String), (u64, u64)>;

static OP_RTT: std::sync::OnceLock<std::sync::Mutex<OpRttMap>> = std::sync::OnceLock::new();

fn op_rtt() -> &'static std::sync::Mutex<OpRttMap> {
    OP_RTT.get_or_init(|| std::sync::Mutex::new(OpRttMap::new()))
}

fn note_op_sample(f: Family, op: &str, ms: u64) {
    let key = (f.idx() as u8, op.to_string());
    let mut map = op_rtt().lock().unwrap_or_else(|e| e.into_inner());
    let entry = map.entry(key).or_insert((0, 0));
    entry.0 = if entry.0 == 0 {
        ms.max(1)
    } else {
        (entry.0 * 7 + ms.max(1)) / 8
    };
    entry.1 += 1;
}

fn derived_for_op(f: Family, op: &str) -> Duration {
    let key = (f.idx() as u8, op.to_string());
    let sampled = op_rtt()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .copied();
    match sampled {
        Some((ema, samples)) if samples > 0 && ema > 0 => {
            Duration::from_millis((ema * 8 + 250).clamp(500, MAX_TIMEOUT.as_millis() as u64))
        }
        _ => f.default_limit(),
    }
}

thread_local! {
    /// K35: per-call timeout override (ms), scoped by
    /// TimeoutOverrideGuard for one call/action. None = no override.
    static TIMEOUT_OVERRIDE_MS: std::cell::Cell<Option<u64>> =
        const { std::cell::Cell::new(None) };
}

/// Restores the previous override on drop, including early returns.
pub(crate) struct TimeoutOverrideGuard(Option<u64>);

impl Drop for TimeoutOverrideGuard {
    fn drop(&mut self) {
        set_timeout_override(self.0);
    }
}

fn set_timeout_override(ms: Option<u64>) -> Option<u64> {
    TIMEOUT_OVERRIDE_MS.with(|c| {
        let prev = c.get();
        c.set(ms);
        prev
    })
}

pub(crate) fn scope_timeout_override(ms: Option<u64>) -> TimeoutOverrideGuard {
    TimeoutOverrideGuard(set_timeout_override(ms))
}

fn limit_for_op(f: Family, op: &str) -> Duration {
    // K35: an explicit per-call timeout_ms wins over the derived
    // default and the env ceiling, clamped to the protocol band.
    if let Some(ms) = TIMEOUT_OVERRIDE_MS.with(|c| c.get()) {
        return Duration::from_millis(ms.clamp(50, MAX_TIMEOUT.as_millis() as u64));
    }
    let derived = derived_for_op(f, op);
    match std::env::var(f.limit_var()).ok() {
        Some(raw) => {
            let env = parse_limit(Some(&raw), derived);
            let env_ms = env.as_millis() as u64;
            if raw.trim().parse::<u64>().is_ok() {
                Duration::from_millis(derived.as_millis().min(env_ms as u128) as u64)
            } else {
                derived
            }
        }
        None => derived,
    }
}

fn stall_for(f: Family) -> Option<u64> {
    let ms = std::env::var(f.stall_var())
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    if f.stall_armed().swap(false, Ordering::SeqCst) {
        Some(ms)
    } else {
        None
    }
}

pub(crate) fn bound<T, F>(f: Family, op: &str, work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    bound_with(f, op, limit_for_op(f, op), stall_for(f), work)
}

fn bound_with<T, F>(
    f: Family,
    op: &str,
    limit: Duration,
    stall: Option<u64>,
    work: F,
) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let started = Instant::now();
    let (tx, rx) = mpsc::channel::<T>();
    let handle = match std::thread::Builder::new()
        .name(format!("puppet-{op}"))
        .spawn(move || {
            crate::uia::ensure_com();
            if let Some(ms) = stall {
                std::thread::sleep(Duration::from_millis(ms));
            }
            let _ = tx.send(work());
        }) {
        Ok(h) => h,
        Err(e) => {
            return Err(format!(
                "error: internal: could not start the {op} helper thread: {e}"
            ))
        }
    };
    match rx.recv_timeout(limit) {
        Ok(v) => {
            note_op_latency(f, started.elapsed().as_millis() as u64);
            note_op_sample(f, op, started.elapsed().as_millis() as u64);
            let _ = handle.join();
            Ok(v)
        }
        Err(RecvTimeoutError::Timeout) => {
            drop(handle);
            Err(timeout_text(f, op, limit))
        }
        Err(RecvTimeoutError::Disconnected) => {
            let _ = handle.join();
            Err(format!(
                "error: internal: the {op} helper thread ended without a result"
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_the_documented_vocabulary() {
        assert_eq!(Family::Uia.code(), "uia_timeout");
        assert_eq!(Family::Capture.code(), "capture_timeout");
    }

    #[test]
    fn deadline_defaults_when_unset_or_garbage() {
        assert_eq!(parse_limit(None, UIA_TIMEOUT), UIA_TIMEOUT);
        assert_eq!(parse_limit(None, CAPTURE_TIMEOUT), CAPTURE_TIMEOUT);
        assert_eq!(parse_limit(Some("not-a-number"), UIA_TIMEOUT), UIA_TIMEOUT);
        assert_eq!(parse_limit(Some(""), UIA_TIMEOUT), UIA_TIMEOUT);
    }

    #[test]
    fn deadline_override_is_clamped_not_unbounded() {
        assert_eq!(
            parse_limit(Some("250"), UIA_TIMEOUT),
            Duration::from_millis(250)
        );
        assert_eq!(
            parse_limit(Some(" 250 "), UIA_TIMEOUT),
            Duration::from_millis(250)
        );
        assert_eq!(parse_limit(Some("0"), UIA_TIMEOUT), MIN_TIMEOUT);
        assert_eq!(parse_limit(Some("999999999"), CAPTURE_TIMEOUT), MAX_TIMEOUT);
    }

    #[test]
    fn timeout_text_names_code_deadline_cause_and_recovery() {
        let t = timeout_text(Family::Capture, "capture_window", Duration::from_secs(10));
        assert!(
            t.starts_with("error: capture_timeout: capture_window did not return within 10000ms"),
            "{t}"
        );
        assert!(
            t.contains("the target's UI thread is not responding"),
            "{t}"
        );
        assert!(t.contains("retry, or capture the desktop instead"), "{t}");
        assert!(t.contains("unverified"), "{t}");
    }

    #[test]
    fn derived_default_follows_measured_rtt() {
        // 100ms EMA -> 8*100+250 = 1050ms; no sample -> family default.
        let saved = RTT_EMA_MS[0].swap(100, Ordering::Relaxed);
        assert_eq!(derived_default(Family::Uia), Duration::from_millis(1050));
        RTT_EMA_MS[0].store(0, Ordering::Relaxed);
        assert_eq!(derived_default(Family::Uia), UIA_TIMEOUT);
        let _ = saved;
    }

    #[test]
    fn env_is_a_ceiling_not_the_default() {
        // With a 100ms EMA (derived 1050ms) and env 800ms, the
        // effective limit is the env ceiling 800ms.
        RTT_EMA_MS[0].store(100, Ordering::Relaxed);
        std::env::set_var("PUPPET_UIA_TIMEOUT_MS", "800");
        assert_eq!(effective_limit_ms(Family::Uia), 800);
        std::env::remove_var("PUPPET_UIA_TIMEOUT_MS");
        assert_eq!(effective_limit_ms(Family::Uia), 1050);
        RTT_EMA_MS[0].store(0, Ordering::Relaxed);
    }

    #[test]
    fn bound_returns_the_typed_line_when_the_work_overruns() {
        let started = std::time::Instant::now();
        let err = bound_with(
            Family::Uia,
            "uia_activate",
            Duration::from_millis(150),
            None,
            || {
                std::thread::sleep(Duration::from_secs(2));
                7u8
            },
        )
        .expect_err("an overrunning helper must not yield a value");
        assert!(err.starts_with("error: uia_timeout: uia_activate"), "{err}");
        assert!(
            started.elapsed() < Duration::from_millis(1500),
            "the deadline must fire, not the sleep: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn bound_returns_the_value_when_the_work_finishes() {
        let got = bound_with(
            Family::Capture,
            "capture_window",
            Duration::from_secs(5),
            None,
            || 41u8 + 1,
        )
        .expect("work under the deadline returns its value");
        assert_eq!(got, 42);
    }

    #[test]
    fn per_op_cheap_samples_do_not_shrink_the_walk_budget() {
        // Cheap activates must not pull an expensive walk's budget
        // down to the 500ms floor: an unmeasured op stands at the
        // family default no matter what sibling ops sampled.
        for _ in 0..8 {
            note_op_sample(Family::Uia, "test_cheap_activate", 10);
        }
        assert_eq!(
            derived_for_op(Family::Uia, "test_cheap_activate"),
            Duration::from_millis(500)
        );
        assert_eq!(derived_for_op(Family::Uia, "test_walk_op"), UIA_TIMEOUT);
    }

    #[test]
    fn per_op_walk_derives_from_its_own_samples() {
        note_op_sample(Family::Uia, "test_walk_op2", 400);
        assert_eq!(
            derived_for_op(Family::Uia, "test_walk_op2"),
            Duration::from_millis(3450)
        );
        std::env::set_var("PUPPET_UIA_TIMEOUT_MS", "800");
        assert_eq!(
            limit_for_op(Family::Uia, "test_walk_op2"),
            Duration::from_millis(800)
        );
        std::env::remove_var("PUPPET_UIA_TIMEOUT_MS");
    }

    #[test]
    fn per_call_timeout_override_wins_and_restores() {
        note_op_sample(Family::Uia, "test_override_op", 400);
        {
            let _g = scope_timeout_override(Some(777));
            assert_eq!(
                limit_for_op(Family::Uia, "test_override_op"),
                Duration::from_millis(777)
            );
        }
        // Guard drop restores the derived value.
        assert_eq!(
            limit_for_op(Family::Uia, "test_override_op"),
            Duration::from_millis(3450)
        );
        // The env ceiling does not cap an explicit per-call override.
        std::env::set_var("PUPPET_UIA_TIMEOUT_MS", "100");
        {
            let _g = scope_timeout_override(Some(777));
            assert_eq!(
                limit_for_op(Family::Uia, "test_override_op"),
                Duration::from_millis(777)
            );
        }
        std::env::remove_var("PUPPET_UIA_TIMEOUT_MS");
        // Out-of-band values clamp to the protocol band.
        {
            let _g = scope_timeout_override(Some(10));
            assert_eq!(
                limit_for_op(Family::Uia, "test_override_op"),
                Duration::from_millis(50)
            );
        }
    }

    #[test]
    fn bound_reports_a_helper_that_dies_without_a_result() {
        let err = bound_with(
            Family::Uia,
            "uia_element_list",
            Duration::from_secs(5),
            None,
            || panic!("helper dies"),
        )
        .expect_err("a dead helper cannot produce a result");
        assert!(
            err.starts_with(
                "error: internal: the uia_element_list helper thread ended without a result"
            ),
            "{err}"
        );
    }
}
