//! Crash log for the shipped build.
//!
//! The release profile uses `panic = "abort"`, so a panic ends the process with
//! no dialog — launched from the desktop, with no terminal either, that reads as
//! "SnagCraft just disappeared". The hook installed here writes the message, the
//! location and the thread to `<cache>/crash.log` *before* the abort, and
//! `recording_diagnostics` includes the tail, so the next report arrives with
//! the reason attached instead of a description of the symptom.
//!
//! WebKit's own crashes (a dead web process) never reach this hook — the
//! frontend avoids the known ones; this covers our side of the fence.

use std::io::Write;
use std::path::PathBuf;

/// Keep the file small: a crash loop must not fill the disk.
const MAX_BYTES: u64 = 256 * 1024;

/// `<cache>/snagcraft/<name>` — beside the portal log, in `~/.cache`.
pub(crate) fn cache_file(name: &str) -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))?;
    Some(base.join("snagcraft").join(name))
}

/// The crash log itself.
pub(crate) fn log_path() -> Option<PathBuf> {
    cache_file("crash.log")
}

/// Install the panic hook. Call once, before anything else can panic.
pub(crate) fn install() {
    let path = log_path();
    // Keep the stock hook: a terminal launch should still print the panic.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|text| (*text).to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "(no message)".to_string());
        let location = info
            .location()
            .map(|at| format!("{}:{}:{}", at.file(), at.line(), at.column()))
            .unwrap_or_else(|| "(unknown location)".to_string());
        let thread = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_string();
        let record = format!(
            "--- {} snagcraft {} ---\nthread: {thread}\nat: {location}\npanic: {message}\n\n",
            stamp(now_secs()),
            env!("CARGO_PKG_VERSION")
        );
        if let Some(path) = path.as_ref() {
            append(path, &record);
        }
        previous(info);
    }));
}

/// The tail of the crash log, for the diagnostics report.
pub(crate) fn tail(limit: usize) -> String {
    let Some(path) = log_path() else {
        return "(no cache directory — crash log unavailable)".to_string();
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => tail_of(&text, limit),
        Err(_) => "(no crash log — SnagCraft has not crashed on this machine)".to_string(),
    }
}

/// The last `limit` characters of `text`, trimmed — the newest crashes.
pub(crate) fn tail_of(text: &str, limit: usize) -> String {
    let trimmed = text.trim_end();
    let length = trimmed.chars().count();
    if length <= limit {
        return trimmed.to_string();
    }
    trimmed.chars().skip(length - limit).collect()
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// Append `record` to `path`, dropping an oversized file first. A log that
/// cannot be written must never panic on its own account.
pub(crate) fn append(path: &std::path::Path, record: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let oversized = std::fs::metadata(path)
        .map(|meta| meta.len() > MAX_BYTES)
        .unwrap_or(false);
    if oversized {
        let _ = std::fs::remove_file(path);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = file.write_all(record.as_bytes());
        let _ = file.flush();
    }
}

/// `2026-11-22 20:42:17Z` — UTC, so a report reads the same in any timezone.
pub(crate) fn stamp(epoch_secs: u64) -> String {
    let days = (epoch_secs / 86_400) as i64;
    let seconds = epoch_secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}Z",
        seconds / 3600,
        (seconds % 3600) / 60,
        seconds % 60
    )
}

/// Howard Hinnant's civil-from-days (public-domain algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_are_utc_and_readable() {
        assert_eq!(stamp(0), "1970-01-01 00:00:00Z");
        assert_eq!(stamp(1_795_380_137), "2026-11-22 20:42:17Z");
        assert_eq!(stamp(1_763_911_200), "2025-11-23 15:20:00Z");
        // A leap day, to prove the calendar maths, not just an epoch offset.
        assert_eq!(stamp(1_709_164_800), "2024-02-29 00:00:00Z");
    }

    #[test]
    fn tail_keeps_the_newest_characters_on_a_char_boundary() {
        let text = "äldre rad\nsenaste raden\n";
        assert_eq!(tail_of(text, 13), "senaste raden");
        assert_eq!(tail_of(text, 1_000), "äldre rad\nsenaste raden");
        // A cut that lands next to the multi-byte 'ä' must not split it.
        assert_eq!(tail_of(text, 5), "raden");
        assert_eq!(tail_of(text, 23), "äldre rad\nsenaste raden");
        assert_eq!(tail_of(text, 0), "");
    }
}
