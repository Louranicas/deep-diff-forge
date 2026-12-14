// DDF integration: daemon log lines as text or JSON (plan 2026-10-30, M1 monitoring).
// Design/status: docs/OPERATIONS_AND_DAEMON.md#observability
// Module index: docs/ARCHITECTURE.md#crates-as-built-030
//! The daemon's log lines, written to stderr: the text the daemon has always written, or with
//! `daemon start --log-format json` one JSON object per line, so a supervisor can parse them.
//! Every log line goes through [`line()`], so the two formats cannot drift apart.

use serde_json::json;

/// How the daemon writes its log lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogFormat {
    /// `deep-diff-forge daemon: <message>`.
    #[default]
    Text,
    /// `{"ts_ms", "level", "event", "message"}`.
    Json,
}

/// The wall-clock door for log timestamps.
#[expect(
    clippy::disallowed_methods,
    reason = "the log clock door: a timestamp on each structured log line"
)]
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The events that record normal operation (`info`); every other event is a refusal, an error or
/// a limit reached (`warn`).
pub const INFO_EVENTS: &[&str] = &["shutdown_drained"];

/// The level of `event`'s JSON line.
#[must_use]
pub fn level(event: &str) -> &'static str {
    if INFO_EVENTS.contains(&event) {
        "info"
    } else {
        "warn"
    }
}

/// One log line for `event` (a stable snake-case name) and its `message`.
#[must_use]
pub fn line(format: LogFormat, event: &str, message: &str) -> String {
    match format {
        LogFormat::Text => format!("deep-diff-forge daemon: {message}"),
        LogFormat::Json => json!({
            "ts_ms": now_ms(),
            "level": level(event),
            "event": event,
            "message": message,
        })
        .to_string(),
    }
}

/// Write one log line to stderr.
pub fn write(format: LogFormat, event: &str, message: &str) {
    eprintln!("{}", line(format, event, message));
}

/// With `--log-format json`, a panic is written as one JSON log line (event `panic`, level
/// `warn`) instead of Rust's text, so a supervisor that parses the daemon's lines can read it; with
/// text lines Rust's own message stays. A request's panic is still caught and answered
/// `INTERNAL_ERROR`; this is only how it is logged. Installed once per process (lane DS, DS-7:
/// before, a JSON log carried Rust's text for a panic).
pub fn install_panic_hook(format: LogFormat) {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    if format == LogFormat::Json {
        INSTALLED.call_once(|| {
            std::panic::set_hook(Box::new(|info| {
                write(LogFormat::Json, "panic", &panic_message(info));
            }));
        });
    }
}

/// The text of a panic: where, in which thread, and its message cut to 4 KiB, as Rust's own hook
/// gives them.
fn panic_message(info: &std::panic::PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    let text = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("a panic whose payload is not text");
    let thread = std::thread::current();
    let at = info
        .location()
        .map(|l| format!(" at {}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_default();
    format!(
        "thread '{}' panicked{at}: {}",
        thread.name().unwrap_or("<unnamed>"),
        crate::protocol::bounded_message(text)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_the_daemons_own_line_and_json_is_one_object() {
        assert_eq!(
            line(
                LogFormat::Text,
                "connection_refused",
                "refused a connection: x"
            ),
            "deep-diff-forge daemon: refused a connection: x"
        );
        let json: serde_json::Value =
            serde_json::from_str(&line(LogFormat::Json, "connection_refused", "a \"b\"\nc"))
                .unwrap();
        assert_eq!(json["event"], "connection_refused");
        assert_eq!(json["level"], "warn");
        assert_eq!(json["message"], "a \"b\"\nc");
        assert!(json["ts_ms"].as_u64().unwrap() > 1_700_000_000_000);
        assert!(!line(LogFormat::Json, "e", "m").contains('\n'));
        assert_eq!(LogFormat::default(), LogFormat::Text);
    }

    #[test]
    fn a_drained_stop_is_info_and_everything_else_warns() {
        assert_eq!(level("shutdown_drained"), "info");
        for event in [
            "shutdown_drain_timeout",
            "connection_error",
            "connection_refused",
            "worker_spawn_failed",
        ] {
            assert_eq!(level(event), "warn", "{event}");
        }
        let json: serde_json::Value =
            serde_json::from_str(&line(LogFormat::Json, "shutdown_drained", "m")).unwrap();
        assert_eq!(json["level"], "info");
    }
}
