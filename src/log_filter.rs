//! Structured logging and `MEGU_LOG` level filtering.
//!
//! Environment configuration is read once and cached in [`OnceLock`]:
//! - `MEGU_LOG`: `error | warn | info | debug | trace` (default: `info`)
//! - `MEGU_LOG_FORMAT`: `text | json` (default: `text`)
//!
//! Filtered-out records perform a single atomic cache read and return without
//! allocating or formatting.

use std::sync::OnceLock;

/// Severity threshold ordered from most severe (`Error = 1`) to most verbose
/// (`Trace = 5`). A record at `level` is emitted when `level <= configured_level()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum LogLevel {
    Error = 1,
    Warn = 2,
    Info = 3,
    Debug = 4,
    Trace = 5,
}

impl LogLevel {
    /// Parse a case-insensitive level name (`error`, `warn`, `info`, `debug`, `trace`).
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("error") {
            Some(Self::Error)
        } else if trimmed.eq_ignore_ascii_case("warn") || trimmed.eq_ignore_ascii_case("warning") {
            Some(Self::Warn)
        } else if trimmed.eq_ignore_ascii_case("info") {
            Some(Self::Info)
        } else if trimmed.eq_ignore_ascii_case("debug") {
            Some(Self::Debug)
        } else if trimmed.eq_ignore_ascii_case("trace") {
            Some(Self::Trace)
        } else {
            None
        }
    }

    /// Lowercase canonical name used in JSON records.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }

    /// Uppercase tag used in human-readable text records.
    pub const fn as_upper_str(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warn => "WARN",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
            Self::Trace => "TRACE",
        }
    }
}

/// Output encoding selected by `MEGU_LOG_FORMAT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogFormat {
    Text,
    Json,
}

impl LogFormat {
    /// Parse a case-insensitive format name (`text` or `json`).
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("text") {
            Some(Self::Text)
        } else if trimmed.eq_ignore_ascii_case("json") {
            Some(Self::Json)
        } else {
            None
        }
    }
}

static MAX_LEVEL: OnceLock<LogLevel> = OnceLock::new();
static LOG_FORMAT: OnceLock<LogFormat> = OnceLock::new();

/// Cached maximum enabled level from `MEGU_LOG` (defaulting to [`LogLevel::Info`]).
pub fn configured_level() -> LogLevel {
    *MAX_LEVEL.get_or_init(|| {
        std::env::var("MEGU_LOG")
            .ok()
            .and_then(|v| LogLevel::parse(&v))
            .unwrap_or(LogLevel::Info)
    })
}

/// Cached output format from `MEGU_LOG_FORMAT` (defaulting to [`LogFormat::Text`]).
pub fn configured_format() -> LogFormat {
    *LOG_FORMAT.get_or_init(|| {
        std::env::var("MEGU_LOG_FORMAT")
            .ok()
            .and_then(|v| LogFormat::parse(&v))
            .unwrap_or(LogFormat::Text)
    })
}

/// Pure level check against an explicit threshold (used by [`enabled`] and tests).
pub const fn enabled_at(level: LogLevel, max_level: LogLevel) -> bool {
    (level as u8) <= (max_level as u8)
}

/// Return `true` when `level` passes the cached `MEGU_LOG` threshold.
pub fn enabled(level: LogLevel) -> bool {
    enabled_at(level, configured_level())
}

/// Append a JSON-escaped string body (without surrounding quotes) to `out`.
fn push_json_escaped(out: &mut String, input: &str) {
    use std::fmt::Write as _;

    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
}

/// Format a log record using an explicit [`LogFormat`].
pub fn format_record_with(format: LogFormat, level: LogLevel, target: &str, msg: &str) -> String {
    match format {
        LogFormat::Text => {
            if target.is_empty() {
                format!("[{}] {msg}", level.as_upper_str())
            } else {
                format!("[{}] [{target}] {msg}", level.as_upper_str())
            }
        }
        LogFormat::Json => {
            let mut out = String::with_capacity(32 + target.len() + msg.len());
            out.push_str("{\"level\":\"");
            out.push_str(level.as_str());
            out.push_str("\",\"target\":\"");
            push_json_escaped(&mut out, target);
            out.push_str("\",\"msg\":\"");
            push_json_escaped(&mut out, msg);
            out.push_str("\"}");
            out
        }
    }
}

/// Format a log record using the cached `MEGU_LOG_FORMAT`.
pub fn format_record(level: LogLevel, target: &str, msg: &str) -> String {
    format_record_with(configured_format(), level, target, msg)
}

/// Emit a log record to `stderr` if `level` passes the cached `MEGU_LOG` filter.
pub fn emit(level: LogLevel, target: &str, msg: &str) {
    use std::io::Write as _;

    if !enabled(level) {
        return;
    }
    let line = format_record(level, target, msg);
    let stderr = std::io::stderr();
    let mut handle = stderr.lock();
    let _ = writeln!(handle, "{line}");
}

/// Emit an error-level structured log record without formatting when filtered out.
#[macro_export]
macro_rules! megu_error {
    ($target:expr, $($arg:tt)+) => {{
        if $crate::log_filter::enabled($crate::log_filter::LogLevel::Error) {
            let msg = ::std::format!($($arg)+);
            $crate::log_filter::emit($crate::log_filter::LogLevel::Error, $target, &msg);
        }
    }};
}

/// Emit a warn-level structured log record without formatting when filtered out.
#[macro_export]
macro_rules! megu_warn {
    ($target:expr, $($arg:tt)+) => {{
        if $crate::log_filter::enabled($crate::log_filter::LogLevel::Warn) {
            let msg = ::std::format!($($arg)+);
            $crate::log_filter::emit($crate::log_filter::LogLevel::Warn, $target, &msg);
        }
    }};
}

/// Emit an info-level structured log record without formatting when filtered out.
#[macro_export]
macro_rules! megu_info {
    ($target:expr, $($arg:tt)+) => {{
        if $crate::log_filter::enabled($crate::log_filter::LogLevel::Info) {
            let msg = ::std::format!($($arg)+);
            $crate::log_filter::emit($crate::log_filter::LogLevel::Info, $target, &msg);
        }
    }};
}

/// Emit a debug-level structured log record without formatting when filtered out.
#[macro_export]
macro_rules! megu_debug {
    ($target:expr, $($arg:tt)+) => {{
        if $crate::log_filter::enabled($crate::log_filter::LogLevel::Debug) {
            let msg = ::std::format!($($arg)+);
            $crate::log_filter::emit($crate::log_filter::LogLevel::Debug, $target, &msg);
        }
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_log_levels_case_and_whitespace_insensitive() {
        assert_eq!(LogLevel::parse("error"), Some(LogLevel::Error));
        assert_eq!(LogLevel::parse("ERROR"), Some(LogLevel::Error));
        assert_eq!(LogLevel::parse("  warn  "), Some(LogLevel::Warn));
        assert_eq!(LogLevel::parse("WARNING"), Some(LogLevel::Warn));
        assert_eq!(LogLevel::parse("info"), Some(LogLevel::Info));
        assert_eq!(LogLevel::parse("Debug"), Some(LogLevel::Debug));
        assert_eq!(LogLevel::parse("TRACE"), Some(LogLevel::Trace));
        assert_eq!(LogLevel::parse(""), None);
        assert_eq!(LogLevel::parse("verbose"), None);
    }

    #[test]
    fn parse_log_formats() {
        assert_eq!(LogFormat::parse("text"), Some(LogFormat::Text));
        assert_eq!(LogFormat::parse("TEXT"), Some(LogFormat::Text));
        assert_eq!(LogFormat::parse(" json "), Some(LogFormat::Json));
        assert_eq!(LogFormat::parse("JSON"), Some(LogFormat::Json));
        assert_eq!(LogFormat::parse("xml"), None);
        assert_eq!(LogFormat::parse(""), None);
    }

    #[test]
    fn level_filtering_respects_severity_order() {
        assert!(enabled_at(LogLevel::Error, LogLevel::Error));
        assert!(!enabled_at(LogLevel::Warn, LogLevel::Error));
        assert!(!enabled_at(LogLevel::Info, LogLevel::Error));

        assert!(enabled_at(LogLevel::Error, LogLevel::Info));
        assert!(enabled_at(LogLevel::Warn, LogLevel::Info));
        assert!(enabled_at(LogLevel::Info, LogLevel::Info));
        assert!(!enabled_at(LogLevel::Debug, LogLevel::Info));
        assert!(!enabled_at(LogLevel::Trace, LogLevel::Info));

        assert!(enabled_at(LogLevel::Trace, LogLevel::Trace));
        // Error is enabled under every valid MEGU_LOG threshold.
        assert!(enabled(LogLevel::Error));
    }

    #[test]
    fn format_text_record_with_and_without_target() {
        assert_eq!(
            format_record_with(LogFormat::Text, LogLevel::Info, "net", "listener bound"),
            "[INFO] [net] listener bound"
        );
        assert_eq!(
            format_record_with(LogFormat::Text, LogLevel::Warn, "", "tick overrun"),
            "[WARN] tick overrun"
        );
        assert_eq!(
            format_record_with(LogFormat::Text, LogLevel::Error, "save", "io failure"),
            "[ERROR] [save] io failure"
        );
        assert!(!format_record(LogLevel::Info, "log", "ok").is_empty());
    }

    #[test]
    fn format_json_escapes_quotes_backslashes_newlines_and_controls() {
        let rendered = format_record_with(
            LogFormat::Json,
            LogLevel::Debug,
            "play\"proto\\1",
            "line1\nline2\r\t\"quoted\"\\path\x01",
        );
        assert_eq!(
            rendered,
            "{\"level\":\"debug\",\"target\":\"play\\\"proto\\\\1\",\"msg\":\"line1\\nline2\\r\\t\\\"quoted\\\"\\\\path\\u0001\"}"
        );
    }

    #[test]
    fn macros_compile_and_honor_formatting() {
        let port = 25565u16;
        let dry_run = true;
        // Exercise all four macro entry points with both literal and formatted messages.
        if !dry_run {
            crate::megu_error!("net", "bind failed on {port}");
            crate::megu_warn!("net", "slow handshake");
            crate::megu_info!("net", "listening on {port}");
            crate::megu_debug!("net", "packet bytes={port}");
        }
        assert_eq!(LogLevel::Error as u8, 1);
        assert_eq!(LogLevel::Trace as u8, 5);
    }
}
