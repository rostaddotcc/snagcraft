//! Event log for the shipped build — the trail a crash leaves behind.
//!
//! A panic hook can only record our own panics. When the *webview* dies (a dead
//! WebKitUI/Web process, a renderer abort) the app disappears with no stack and
//! no dialog either, and the only way back to the cause is knowing what the UI
//! was doing in its last second. `note()` writes one timestamped line to
//! `<cache>/snagcraft/app.log`; `recording_diagnostics` includes the tail.
//!
//! Capped at `crash::MAX_BYTES` by the shared appender — a crash loop must
//! never fill the disk.

use crate::crash;

/// How much of the log the diagnostics report carries.
const TAIL_CHARS: usize = 4000;

/// `<cache>/snagcraft/app.log`.
pub(crate) fn log_path() -> Option<std::path::PathBuf> {
    crash::cache_file("app.log")
}

/// Append one line. `line` must not contain newlines (the UI sends a summary).
pub(crate) fn note(line: &str) {
    let Some(path) = log_path() else {
        return;
    };
    crash::append(&path, &record_for(line, now_secs()));
}

/// One log line: `2026-11-22 20:42:17Z <line>` plus a newline.
fn record_for(line: &str, epoch_secs: u64) -> String {
    format!(
        "{} {}\n",
        crash::stamp(epoch_secs),
        line.replace(['\r', '\n'], " ")
    )
}

/// Frontend breadcrumb: the UI writes one line here immediately before doing
/// something that has been known to take a webview down, so a report can say
/// where the app was when it vanished.
#[tauri::command]
pub fn log_event(line: String) {
    let summary: String = line.chars().take(400).collect();
    note(&summary);
}

/// The tail of the event log, for the diagnostics report.
pub(crate) fn tail() -> String {
    let Some(path) = log_path() else {
        return "(no cache directory — event log unavailable)".to_string();
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => crash::tail_of(&text, TAIL_CHARS),
        Err(_) => "(no event log yet)".to_string(),
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_is_one_timestamped_line() {
        assert_eq!(
            record_for("player: open clip.mp4\nsecond line", 1_795_380_137),
            "2026-11-22 20:42:17Z player: open clip.mp4 second line\n"
        );
        assert_eq!(record_for("", 0), "1970-01-01 00:00:00Z \n");
    }
}
