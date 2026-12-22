use std::fmt::Arguments;
use std::io::Write;
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Level {
    Off,
    Error,
    Warn,
    Info,
    Debug,
}

impl Level {
    fn rank(self) -> u8 {
        match self {
            Level::Off => 0,
            Level::Error => 1,
            Level::Warn => 2,
            Level::Info => 3,
            Level::Debug => 4,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Level::Off => "OFF",
            Level::Error => "ERROR",
            Level::Warn => "WARN",
            Level::Info => "INFO",
            Level::Debug => "DEBUG",
        }
    }
}

fn level_from(var: Option<&str>, legacy_debug: bool) -> Level {
    match var {
        Some(v) => match v.trim().to_ascii_lowercase().as_str() {
            "off" => Level::Off,
            "error" => Level::Error,
            "info" => Level::Info,
            "debug" => Level::Debug,
            _ => Level::Warn,
        },
        None if legacy_debug => Level::Debug,
        None => Level::Warn,
    }
}

static MAX: LazyLock<Level> = LazyLock::new(|| {
    let legacy = ["HAND_DEBUG", "HAND_VERBOSE"]
        .iter()
        .any(|k| std::env::var(k).is_ok_and(|v| v == "1" || v == "true"));
    level_from(std::env::var("HAND_LOG_LEVEL").ok().as_deref(), legacy)
});

pub fn error(target: &str, args: Arguments<'_>) {
    emit(Level::Error, target, args);
}

pub fn warn(target: &str, args: Arguments<'_>) {
    emit(Level::Warn, target, args);
}

pub fn info(target: &str, args: Arguments<'_>) {
    emit(Level::Info, target, args);
}

pub fn debug(target: &str, args: Arguments<'_>) {
    emit(Level::Debug, target, args);
}

pub fn verbose() -> bool {
    MAX.rank() >= Level::Debug.rank()
}

fn emit(level: Level, target: &str, args: Arguments<'_>) {
    if level.rank() > MAX.rank() {
        return;
    }
    let message = args.to_string().replace(['\n', '\r'], " ");
    let line = format!("{} {} {target} {message}\n", stamp(), level.as_str());
    let mut stderr = std::io::stderr().lock();
    let _ = stderr.write_all(line.as_bytes());
    let _ = stderr.flush();
}

fn stamp() -> String {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = elapsed.as_secs() as i64;
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        tod / 3_600,
        (tod % 3_600) / 60,
        tod % 60,
        elapsed.subsec_millis()
    )
}

fn civil_from_days(days_in: i64) -> (i64, i64, i64) {
    let days = days_in + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_parse_defaults_warn() {
        assert_eq!(level_from(None, false), Level::Warn);
        assert_eq!(level_from(Some("warn"), false), Level::Warn);
        assert_eq!(level_from(Some("garbage"), false), Level::Warn);
        assert_eq!(level_from(Some(""), false), Level::Warn);
    }

    #[test]
    fn level_parse_named_levels() {
        assert_eq!(level_from(Some("off"), false), Level::Off);
        assert_eq!(level_from(Some(" ERROR "), false), Level::Error);
        assert_eq!(level_from(Some("Info"), false), Level::Info);
        assert_eq!(level_from(Some("debug"), false), Level::Debug);
    }

    #[test]
    fn level_parse_legacy_flags_only_when_unset() {
        assert_eq!(level_from(None, true), Level::Debug);
        assert_eq!(level_from(Some("error"), true), Level::Error);
        assert_eq!(level_from(Some("off"), true), Level::Off);
    }

    #[test]
    fn civil_vectors() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
        assert_eq!(civil_from_days(-719_468), (0, 3, 1));
    }

    #[test]
    fn level_strs() {
        assert_eq!(Level::Error.as_str(), "ERROR");
        assert_eq!(Level::Debug.as_str(), "DEBUG");
    }
}
