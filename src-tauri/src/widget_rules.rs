//! KWin window rules for the floating widget (KDE Plasma on Wayland).
//!
//! Why this module exists: tao cannot do `set_always_on_top` or
//! `set_outer_position` under Wayland (documented as unsupported), so the
//! widget's two desktop behaviours — *stay above other windows* and *come
//! back where the user left it* — have to come from the compositor itself.
//! KWin's own window rules are the documented KDE mechanism for exactly
//! this (System Settings → Window Management → Window Rules). This module
//! writes ONE rule through the same config tools the KCM uses
//! (`kreadconfig6` / `kwriteconfig6` + `org.kde.KWin.reconfigure`), with the
//! same consent / backup / restore contract as `default_tool.rs`.
//!
//! The rule (group `SnagCraftWidget` in `kwinrulesrc`), matched by the
//! widget's exact window title:
//!
//! | key                        | value | meaning (KWin `Rules::…`)          |
//! |----------------------------|-------|------------------------------------|
//! | `above=true aboverule=2`   | Force | keep above other windows, always   |
//! | `position=x,y positionrule=4` | Remember | apply the stored position on map, and store the window's position whenever it moves — KWin itself persists it back to `kwinrulesrc`, so the spot survives restarts |
//! | `skiptaskbar/skippager/skipswitcher=true …rule=2` | Force | a widget, not a taskbar entry |
//!
//! Rule-type numbers come from KWin's `rules.h` enum: Unused=0, DontAffect=1,
//! Force=2, Apply=3, Remember=4, ApplyNow=5, ForceTemporarily=6. String match
//! types: Unimportant=0, Exact=1, Substring=2, RegExp=3.
//!
//! Book format (KWin 6.x, `rulebooksettings.cpp`): rule groups are listed in
//! `General/order` (new) or `General/rules` (legacy). Both are maintained
//! append-only — whichever keys exist get our group added; a file with
//! neither gets `order`. KWin ≥ 6.8 also adopts stray groups on its own, but
//! listing explicitly keeps older 6.x working. NEVER rewrite a list without
//! its previous entries: the legacy migration purges unlisted groups.
//!
//! Other platforms need none of this: X11/Windows/macOS honour
//! `set_always_on_top` natively and `windows.rs` persists the position itself.
//! GNOME Wayland has no window-rule mechanism — the card says so honestly.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// KConfig group name of our rule. Stable, no spaces/commas (it travels
/// through comma-separated StringLists). The human label is `Description`.
pub const RULE_GROUP: &str = "SnagCraftWidget";
const RULE_DESCRIPTION: &str = "SnagCraft widget";

/// Keys we write into the rule group — restore deletes exactly these.
const RULE_KEYS: &[&str] = &[
    "Description",
    "title",
    "titlematch",
    "above",
    "aboverule",
    "position",
    "positionrule",
    "skiptaskbar",
    "skiptaskbarrule",
    "skippager",
    "skippagerrule",
    "skipswitcher",
    "skipswitcherrule",
];

/// Sentinel for "key absent" — kreadconfig6 prints the --default value when
/// the key does not exist, so absence and empty string stay distinguishable.
const MISSING: &str = "__snagcraft_missing__";

/* ------------------------------------------------------------------ runner */

/// The three KDE config tools, behind a trait so tests can fake them.
pub trait KwinRunner {
    /// Read one key; `Ok(None)` when the key does not exist.
    fn read(&self, group: &str, key: &str) -> Result<Option<String>, String>;
    fn write(&self, group: &str, key: &str, value: &str) -> Result<(), String>;
    fn delete(&self, group: &str, key: &str) -> Result<(), String>;
    /// Tell KWin to re-read its configuration (rules included).
    fn reconfigure(&self) -> Result<(), String>;
    /// False when the KDE tools are not installed.
    fn available(&self) -> bool;
}

/// Real runner: kreadconfig6 / kwriteconfig6 / qdbus6, exactly the tools the
/// KCM's own config stack uses. `--file kwinrulesrc` resolves to
/// ~/.config/kwinrulesrc per KConfig's standard search path.
pub struct KdeTools;

impl KdeTools {
    fn run(program: &str, args: &[&str]) -> Result<String, String> {
        let out = std::process::Command::new(program)
            .args(args)
            .output()
            .map_err(|err| format!("{program}: {err}"))?;
        if !out.status.success() {
            return Err(format!(
                "{program} failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

impl KwinRunner for KdeTools {
    fn read(&self, group: &str, key: &str) -> Result<Option<String>, String> {
        let value = Self::run(
            "kreadconfig6",
            &[
                "--file",
                "kwinrulesrc",
                "--group",
                group,
                "--key",
                key,
                "--default",
                MISSING,
            ],
        )?;
        Ok(if value == MISSING { None } else { Some(value) })
    }

    fn write(&self, group: &str, key: &str, value: &str) -> Result<(), String> {
        // kwriteconfig6 takes the value as a POSITIONAL argument (there is
        // no --value flag — it exits 1 on unknown options).
        Self::run(
            "kwriteconfig6",
            &[
                "--file",
                "kwinrulesrc",
                "--group",
                group,
                "--key",
                key,
                value,
            ],
        )
        .map(|_| ())
    }

    fn delete(&self, group: &str, key: &str) -> Result<(), String> {
        Self::run(
            "kwriteconfig6",
            &[
                "--file",
                "kwinrulesrc",
                "--group",
                group,
                "--key",
                key,
                "--delete",
            ],
        )
        .map(|_| ())
    }

    fn reconfigure(&self) -> Result<(), String> {
        Self::run("qdbus6", &["org.kde.KWin", "/KWin", "reconfigure"]).map(|_| ())
    }

    fn available(&self) -> bool {
        // --help exits 0 on all three tools; --version is NOT a known option
        // for kreadconfig6/kwriteconfig6 (QCommandLineParser rejects it).
        Self::run("kreadconfig6", &["--help"]).is_ok()
            && Self::run("kwriteconfig6", &["--help"]).is_ok()
            && Self::run("qdbus6", &["--help"]).is_ok()
    }
}

/* ------------------------------------------------------------------ status */

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WidgetRulesStatus {
    /// False outside KDE Plasma on Wayland (or without the KDE tools).
    pub supported: bool,
    /// "KDE Plasma (Wayland)" when supported.
    pub desktop: String,
    /// Our rule is present, forces keep-above and remembers the position.
    pub installed: bool,
    /// A backup exists — the rule can be removed again.
    pub can_restore: bool,
    /// Honest reason when unsupported; empty otherwise.
    pub detail: String,
}

const UNSUPPORTED_DETAIL: &str = "Keeping the widget above other windows and remembering its \
position needs KDE Plasma on Wayland (KWin window rules). On X11, Windows and macOS SnagCraft \
does both natively; on other Wayland desktops the compositor decides stacking and placement.";

/// Desktop session values are explicit so unit tests never inherit the host's
/// Wayland/X11 environment. Production commands build this from the process env.
#[derive(Clone, Debug, Default)]
struct DesktopSession {
    desktop: String,
    session_type: String,
    wayland_display: Option<OsString>,
}

impl DesktopSession {
    fn from_env() -> Self {
        Self {
            desktop: std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
            session_type: std::env::var("XDG_SESSION_TYPE").unwrap_or_default(),
            wayland_display: std::env::var_os("WAYLAND_DISPLAY").filter(|value| !value.is_empty()),
        }
    }

    /// KDE + Wayland session? (X11 KDE needs no rule — native calls work there.)
    fn is_kde_wayland(&self) -> bool {
        if !self
            .desktop
            .split(':')
            .any(|part| part.eq_ignore_ascii_case("KDE"))
        {
            return false;
        }
        self.session_type.eq_ignore_ascii_case("wayland")
            || self
                .wayland_display
                .as_ref()
                .is_some_and(|value| !value.is_empty())
    }
}

/// The rule group exists AND does what we promise (force above + remember
/// position). A half-written or user-edited rule reads as not installed.
fn rule_installed(runner: &dyn KwinRunner) -> bool {
    let Ok(Some(description)) = runner.read(RULE_GROUP, "Description") else {
        return false;
    };
    if description.is_empty() {
        return false;
    }
    let get = |key: &str| {
        runner
            .read(RULE_GROUP, key)
            .ok()
            .flatten()
            .unwrap_or_default()
    };
    get("above") == "true"
        && get("aboverule") == "2"
        && get("positionrule") == "4"
        && get("title") == crate::windows::WIDGET_TITLE
        && get("titlematch") == "1"
        && listed(runner)
}

/// Our group appears in at least one book list. KWin's kcfg keys are
/// case-sensitive on disk: `Order` (current) and `rules` (legacy).
fn listed(runner: &dyn KwinRunner) -> bool {
    for key in ["Order", "rules"] {
        if let Ok(Some(list)) = runner.read("General", key) {
            if list.split(',').any(|entry| entry.trim() == RULE_GROUP) {
                return true;
            }
        }
    }
    false
}

fn compute_status(
    runner: &dyn KwinRunner,
    session: &DesktopSession,
    backup: &Path,
) -> WidgetRulesStatus {
    let unsupported = |detail: &str| WidgetRulesStatus {
        supported: false,
        detail: detail.to_string(),
        ..Default::default()
    };
    if !session.is_kde_wayland() {
        return unsupported(UNSUPPORTED_DETAIL);
    }
    if !runner.available() {
        return unsupported(
            "The KDE config tools (kreadconfig6/kwriteconfig6/qdbus6) are not installed here.",
        );
    }
    WidgetRulesStatus {
        supported: true,
        desktop: "KDE Plasma (Wayland)".to_string(),
        installed: rule_installed(runner),
        can_restore: read_backup(backup).is_some(),
        detail: String::new(),
    }
}

/* ------------------------------------------------------------------ backup */

/// Everything needed to put kwinrulesrc back exactly as it was: the previous
/// book lists (raw values, absence included) and any prior content of our
/// group (normally none — the group name is ours).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
struct Backup {
    order: Option<String>,
    rules: Option<String>,
    group: Option<Vec<(String, String)>>,
}

fn backup_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            home.join(".config")
        });
    base.join("snagcraft").join("widget-rules-backup.json")
}

fn read_backup(path: &Path) -> Option<Backup> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

/* ------------------------------------------------------------- apply/restore */

/// Append our group to a comma-separated book list, preserving every entry.
fn with_group(list: &str) -> String {
    let mut entries: Vec<&str> = list
        .split(',')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .collect();
    if !entries.contains(&RULE_GROUP) {
        entries.push(RULE_GROUP);
    }
    entries.join(",")
}

fn ensure_listed(runner: &dyn KwinRunner) -> Result<(), String> {
    let order = runner.read("General", "Order")?;
    let rules = runner.read("General", "rules")?;
    let mut wrote = false;
    if let Some(list) = order {
        runner.write("General", "Order", &with_group(&list))?;
        wrote = true;
    }
    if let Some(list) = rules {
        runner.write("General", "rules", &with_group(&list))?;
        wrote = true;
    }
    if !wrote {
        // Fresh file with no book keys: start the modern list.
        runner.write("General", "Order", RULE_GROUP)?;
    }
    Ok(())
}

fn apply(
    runner: &dyn KwinRunner,
    session: &DesktopSession,
    backup: &Path,
    seed: (i32, i32),
) -> Result<WidgetRulesStatus, String> {
    if !session.is_kde_wayland() {
        return Err(UNSUPPORTED_DETAIL.to_string());
    }
    if !runner.available() {
        return Err("The KDE config tools (kreadconfig6/kwriteconfig6/qdbus6) are missing.".into());
    }

    // Backup FIRST — if any write below fails, restore still works. Never
    // overwrite an existing backup: a re-apply must preserve the PRISTINE
    // pre-SnagCraft state, not the lists of the first run.
    if read_backup(backup).is_none() {
        let group = if runner.read(RULE_GROUP, "Description")?.is_some() {
            let mut keys = Vec::new();
            for key in RULE_KEYS {
                if let Some(value) = runner.read(RULE_GROUP, key)? {
                    keys.push((key.to_string(), value));
                }
            }
            Some(keys)
        } else {
            None
        };
        let data = Backup {
            order: runner.read("General", "Order")?,
            rules: runner.read("General", "rules")?,
            group,
        };
        if let Some(parent) = backup.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("could not create the backup folder: {err}"))?;
        }
        let json = serde_json::to_string_pretty(&data)
            .map_err(|err| format!("could not serialise the backup: {err}"))?;
        std::fs::write(backup, json).map_err(|err| format!("could not write the backup: {err}"))?;
    }

    // The rule itself. Title match is exact and unique to the widget window
    // (the editor's title is "SnagCraft" / a document name), so no wmclass
    // guesswork is needed — app_id spelling varies between GTK versions.
    let (x, y) = seed;
    let entries: &[(&str, String)] = &[
        ("Description", RULE_DESCRIPTION.to_string()),
        ("title", crate::windows::WIDGET_TITLE.to_string()),
        ("titlematch", "1".to_string()),
        ("above", "true".to_string()),
        ("aboverule", "2".to_string()),
        ("position", format!("{x},{y}")),
        ("positionrule", "4".to_string()),
        ("skiptaskbar", "true".to_string()),
        ("skiptaskbarrule", "2".to_string()),
        ("skippager", "true".to_string()),
        ("skippagerrule", "2".to_string()),
        ("skipswitcher", "true".to_string()),
        ("skipswitcherrule", "2".to_string()),
    ];
    for (key, value) in entries {
        runner.write(RULE_GROUP, key, value)?;
    }
    ensure_listed(runner)?;
    runner.reconfigure()?;

    Ok(compute_status(runner, session, backup))
}

fn restore(
    runner: &dyn KwinRunner,
    session: &DesktopSession,
    backup: &Path,
) -> Result<WidgetRulesStatus, String> {
    let data =
        read_backup(backup).ok_or_else(|| "no backup found — nothing to restore".to_string())?;

    // Book lists back to their exact previous state (absent stays absent).
    for (key, value) in [("Order", &data.order), ("rules", &data.rules)] {
        match value {
            Some(raw) => runner.write("General", key, raw)?,
            None => runner.delete("General", key)?,
        }
    }
    // Our group's keys back to what they were (normally: gone entirely).
    match &data.group {
        Some(keys) => {
            for key in RULE_KEYS {
                runner.delete(RULE_GROUP, key)?;
            }
            for (key, value) in keys {
                runner.write(RULE_GROUP, key, value)?;
            }
        }
        None => {
            for key in RULE_KEYS {
                runner.delete(RULE_GROUP, key)?;
            }
        }
    }
    runner.reconfigure()?;
    // Best effort: a leftover file only means "restore" stays offered.
    let _ = std::fs::remove_file(backup);

    Ok(compute_status(runner, session, backup))
}

/* ---------------------------------------------------------------- commands */

/// What the settings card renders: support, live state, restore availability.
#[tauri::command]
pub fn widget_rules_status() -> WidgetRulesStatus {
    #[cfg(target_os = "linux")]
    {
        compute_status(&KdeTools, &DesktopSession::from_env(), &backup_path())
    }
    #[cfg(not(target_os = "linux"))]
    {
        WidgetRulesStatus {
            supported: false,
            detail: UNSUPPORTED_DETAIL.to_string(),
            ..Default::default()
        }
    }
}

/// Install the keep-above + remember-position rule (explicit user
/// confirmation in the UI). Seeds the position at the widget's usual
/// top-right spot; KWin remembers every later move itself.
#[tauri::command]
pub fn set_widget_rules(app: tauri::AppHandle) -> Result<WidgetRulesStatus, String> {
    #[cfg(target_os = "linux")]
    {
        let session = DesktopSession::from_env();
        let seed = crate::windows::widget_seed_position(&app).unwrap_or((16, 32));
        apply(&KdeTools, &session, &backup_path(), seed)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app;
        Err(UNSUPPORTED_DETAIL.to_string())
    }
}

/// Remove the rule and put kwinrulesrc back exactly as it was.
#[tauri::command]
pub fn restore_widget_rules() -> Result<WidgetRulesStatus, String> {
    #[cfg(target_os = "linux")]
    {
        restore(&KdeTools, &DesktopSession::from_env(), &backup_path())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(UNSUPPORTED_DETAIL.to_string())
    }
}

/* ------------------------------------------------------------------- tests */

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    /// Fake kwinrulesrc: (group, key) → value, plus a reconfigure counter.
    #[derive(Default)]
    struct FakeKwin {
        values: RefCell<HashMap<(String, String), String>>,
        reconfigures: RefCell<u32>,
        tools_missing: bool,
    }

    impl FakeKwin {
        fn seed(&self, group: &str, key: &str, value: &str) {
            self.values
                .borrow_mut()
                .insert((group.to_string(), key.to_string()), value.to_string());
        }
        fn get(&self, group: &str, key: &str) -> Option<String> {
            self.values
                .borrow()
                .get(&(group.to_string(), key.to_string()))
                .cloned()
        }
    }

    impl KwinRunner for FakeKwin {
        fn read(&self, group: &str, key: &str) -> Result<Option<String>, String> {
            Ok(self.get(group, key))
        }
        fn write(&self, group: &str, key: &str, value: &str) -> Result<(), String> {
            self.seed(group, key, value);
            Ok(())
        }
        fn delete(&self, group: &str, key: &str) -> Result<(), String> {
            self.values
                .borrow_mut()
                .remove(&(group.to_string(), key.to_string()));
            Ok(())
        }
        fn reconfigure(&self) -> Result<(), String> {
            *self.reconfigures.borrow_mut() += 1;
            Ok(())
        }
        fn available(&self) -> bool {
            !self.tools_missing
        }
    }

    fn scratch_backup(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("snagcraft-widget-rules-test-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("backup.json")
    }

    fn session(desktop: &str, session_type: &str, wayland_display: Option<&str>) -> DesktopSession {
        DesktopSession {
            desktop: desktop.to_string(),
            session_type: session_type.to_string(),
            wayland_display: wayland_display.map(OsString::from),
        }
    }

    fn kde_wayland() -> DesktopSession {
        session("KDE", "wayland", None)
    }

    #[test]
    #[cfg(unix)]
    fn non_utf8_wayland_display_is_honored() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt as _;

        const CHILD: &str = "SNAGCRAFT_WIDGET_RULES_NON_UTF8_CHILD";
        if std::env::var_os(CHILD).is_some() {
            assert!(DesktopSession::from_env().is_kde_wayland());
            return;
        }

        // Run in a child process so the non-UTF-8 environment cannot race with
        // other tests. X11 makes the display variable the deciding signal.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("widget_rules::tests::non_utf8_wayland_display_is_honored")
            .arg("--exact")
            .arg("--nocapture")
            .env(CHILD, "1")
            .env("XDG_CURRENT_DESKTOP", "KDE")
            .env("XDG_SESSION_TYPE", "x11")
            .env("WAYLAND_DISPLAY", OsString::from_vec(vec![b'w', 0x80]))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "non-UTF-8 WAYLAND_DISPLAY was not honored\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn apply_writes_force_above_and_remember_position() {
        let fake = FakeKwin::default();
        let session = kde_wayland();
        let backup = scratch_backup("apply");
        let status = apply(&fake, &session, &backup, (1862, 32)).unwrap();
        assert!(status.supported);
        assert!(status.installed);
        assert!(status.can_restore);
        assert_eq!(fake.get(RULE_GROUP, "above").unwrap(), "true");
        assert_eq!(fake.get(RULE_GROUP, "aboverule").unwrap(), "2");
        assert_eq!(fake.get(RULE_GROUP, "positionrule").unwrap(), "4");
        assert_eq!(fake.get(RULE_GROUP, "position").unwrap(), "1862,32");
        assert_eq!(
            fake.get(RULE_GROUP, "title").unwrap(),
            crate::windows::WIDGET_TITLE
        );
        assert_eq!(fake.get(RULE_GROUP, "titlematch").unwrap(), "1");
        assert_eq!(fake.get("General", "Order").unwrap(), RULE_GROUP);
        assert_eq!(*fake.reconfigures.borrow(), 1);
        let _ = std::fs::remove_dir_all(backup.parent().unwrap());
    }

    #[test]
    fn apply_preserves_existing_rules_and_lists() {
        let fake = FakeKwin::default();
        let session = kde_wayland();
        // The user already has two rules, listed the modern way.
        fake.seed("General", "Order", "uuid-one,uuid-two");
        fake.seed("uuid-one", "Description", "My rule");
        fake.seed("uuid-one", "above", "true");
        let backup = scratch_backup("preserve");
        apply(&fake, &session, &backup, (0, 32)).unwrap();
        assert_eq!(
            fake.get("General", "Order").unwrap(),
            format!("uuid-one,uuid-two,{RULE_GROUP}")
        );
        assert_eq!(fake.get("uuid-one", "Description").unwrap(), "My rule");
        // Idempotent re-apply: no list growth, backup stays pristine.
        apply(&fake, &session, &backup, (0, 32)).unwrap();
        assert_eq!(
            fake.get("General", "Order").unwrap(),
            format!("uuid-one,uuid-two,{RULE_GROUP}")
        );
        let pristine: Backup =
            serde_json::from_str(&std::fs::read_to_string(&backup).unwrap()).unwrap();
        assert_eq!(pristine.order.as_deref(), Some("uuid-one,uuid-two"));
        // Restore: the user's rules and list are exactly back.
        let status = restore(&fake, &session, &backup).unwrap();
        assert!(!status.installed);
        assert!(!status.can_restore);
        assert_eq!(fake.get("General", "Order").unwrap(), "uuid-one,uuid-two");
        assert!(fake.get(RULE_GROUP, "above").is_none());
        assert_eq!(fake.get("uuid-one", "Description").unwrap(), "My rule");
        let _ = std::fs::remove_dir_all(backup.parent().unwrap());
    }

    #[test]
    fn legacy_rules_list_is_maintained_too() {
        let fake = FakeKwin::default();
        let session = kde_wayland();
        fake.seed("General", "rules", "old-rule");
        let backup = scratch_backup("legacy");
        apply(&fake, &session, &backup, (10, 10)).unwrap();
        assert_eq!(
            fake.get("General", "rules").unwrap(),
            format!("old-rule,{RULE_GROUP}")
        );
        assert!(fake.get("General", "Order").is_none());
        restore(&fake, &session, &backup).unwrap();
        assert_eq!(fake.get("General", "rules").unwrap(), "old-rule");
        let _ = std::fs::remove_dir_all(backup.parent().unwrap());
    }

    #[test]
    fn restore_puts_absent_keys_back_to_absent() {
        let fake = FakeKwin::default();
        let session = kde_wayland();
        let backup = scratch_backup("absent");
        apply(&fake, &session, &backup, (10, 10)).unwrap();
        restore(&fake, &session, &backup).unwrap();
        assert!(fake.get("General", "Order").is_none());
        assert!(fake.get("General", "rules").is_none());
        assert!(fake.get(RULE_GROUP, "Description").is_none());
        assert!(!backup.exists());
        let _ = std::fs::remove_dir_all(backup.parent().unwrap());
    }

    #[test]
    fn unsupported_desktops_are_honest() {
        let fake = FakeKwin::default();
        let backup = scratch_backup("unsupported");
        let gnome = session("ubuntu:GNOME", "wayland", Some("wayland-0"));
        let kde_x11 = session("KDE", "x11", None);
        assert!(!gnome.is_kde_wayland());
        assert!(!kde_x11.is_kde_wayland());
        assert!(session("KDE", "", Some("wayland-0")).is_kde_wayland());

        let status = compute_status(&fake, &gnome, &backup);
        assert!(!status.supported);
        assert!(status.detail.contains("KDE Plasma"));
        assert!(apply(&fake, &kde_x11, &backup, (0, 0)).is_err());

        let missing = FakeKwin {
            tools_missing: true,
            ..Default::default()
        };
        let status = compute_status(&missing, &kde_wayland(), &backup);
        assert!(!status.supported);
        assert!(status.detail.contains("kreadconfig6"));
        let _ = std::fs::remove_dir_all(backup.parent().unwrap());
    }

    #[test]
    fn half_written_rule_reads_as_not_installed() {
        let fake = FakeKwin::default();
        let backup = scratch_backup("half");
        fake.seed(RULE_GROUP, "Description", RULE_DESCRIPTION);
        fake.seed(RULE_GROUP, "above", "true");
        fake.seed(RULE_GROUP, "aboverule", "2");
        // positionrule missing → not installed.
        assert!(!rule_installed(&fake));
        fake.seed(RULE_GROUP, "positionrule", "4");
        fake.seed(RULE_GROUP, "title", crate::windows::WIDGET_TITLE);
        fake.seed(RULE_GROUP, "titlematch", "1");
        fake.seed("General", "Order", RULE_GROUP);
        assert!(rule_installed(&fake));
        let _ = std::fs::remove_dir_all(backup.parent().unwrap());
    }

    #[test]
    fn list_append_never_drops_or_duplicates() {
        assert_eq!(with_group(""), RULE_GROUP);
        assert_eq!(with_group("a,b"), format!("a,b,{RULE_GROUP}"));
        assert_eq!(
            with_group(&format!("a,{RULE_GROUP},b")),
            format!("a,{RULE_GROUP},b")
        );
        assert_eq!(with_group(" a , b "), format!("a,b,{RULE_GROUP}"));
    }

    /* ---------------------------------------------------------- live KWin */
    // Integration tests against the RUNNING KWin through the real config
    // tools — the exact code path `set_widget_rules` / `restore_widget_rules`
    // use. Ignored by default (they write the user's kwinrulesrc); run on a
    // KDE Wayland session with:
    //   cargo test --lib live_kwin_apply -- --ignored
    //   cargo test --lib live_kwin_restore -- --ignored

    fn live_kwin_supported() -> bool {
        DesktopSession::from_env().is_kde_wayland() && KdeTools.available()
    }

    #[test]
    #[ignore]
    fn live_kwin_apply() {
        if !live_kwin_supported() {
            eprintln!("live_kwin_apply: not a KDE Wayland session with the KDE tools — skipping");
            return;
        }
        // Seed at the top-right of a 1920-wide monitor; the real command
        // computes this from the live monitor geometry.
        let status = apply(
            &KdeTools,
            &DesktopSession::from_env(),
            &backup_path(),
            (1600, 32),
        )
        .expect("apply against the running KWin must succeed");
        assert!(status.supported);
        assert!(status.installed, "rule must read back as installed");
        assert!(status.can_restore);
        // Read back through the real tool, not the fake.
        assert_eq!(
            KdeTools.read(RULE_GROUP, "aboverule").unwrap().as_deref(),
            Some("2")
        );
        assert_eq!(
            KdeTools
                .read(RULE_GROUP, "positionrule")
                .unwrap()
                .as_deref(),
            Some("4")
        );
    }

    #[test]
    #[ignore]
    fn live_kwin_restore() {
        if !live_kwin_supported() {
            eprintln!("live_kwin_restore: not a KDE Wayland session with the KDE tools — skipping");
            return;
        }
        let status = restore(&KdeTools, &DesktopSession::from_env(), &backup_path())
            .expect("restore against the running KWin must succeed");
        assert!(!status.installed, "rule must be gone after restore");
        assert!(!status.can_restore);
        assert!(KdeTools.read(RULE_GROUP, "above").unwrap().is_none());
    }
}
