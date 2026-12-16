//! Persistent workspace state (`state.json`); the daemon is its single writer.
use std::path::Path;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::winsys::DesktopInfo;

fn default_version() -> u32 {
    1
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct State {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub workspaces: Vec<Workspace>,
    /// Terminals left behind by `linch close`; hooks ignore them (see `AttachRequest::from_hook`).
    #[serde(default)]
    pub detached_hwnds: Vec<i64>,
    /// The user's own accent, restored off workspace desktops (see `accent`).
    #[serde(default)]
    pub own_accent: Option<Accent>,
    /// The accent linch last set, as read back after setting.
    #[serde(default)]
    pub set_accent: Option<Accent>,
    /// Desktop guids the user has been on, most recent first (index 0 is the current one),
    /// at most `DESKTOP_HISTORY`.
    #[serde(default)]
    pub desktop_history: Vec<String>,
}

/// How many desktops `State.desktop_history` remembers.
pub const DESKTOP_HISTORY: usize = 10;

impl State {
    /// Records that the user is on desktop `guid`: moves or inserts it at the front of the history.
    pub fn see_desktop(&mut self, guid: &str) {
        if self.desktop_history.first().map(String::as_str) == Some(guid) {
            return;
        }
        self.desktop_history.retain(|g| g != guid);
        self.desktop_history.insert(0, guid.to_string());
        self.desktop_history.truncate(DESKTOP_HISTORY);
    }

    /// The desktop the palette preselects: the most recent one before the current that still
    /// exists in `desktops` and is not a closed workspace's desktop.
    pub fn previous_desktop(&self, desktops: &[DesktopInfo]) -> Option<&str> {
        self.desktop_history.iter().skip(1).map(String::as_str).find(|g| {
            desktops.iter().any(|d| d.guid == *g)
                && !self.workspaces.iter().any(|w| {
                    w.status == Status::Closed && w.desktop_guid.as_deref() == Some(*g)
                })
        })
    }
}

impl Default for State {
    fn default() -> Self {
        State {
            version: 1,
            workspaces: Vec::new(),
            detached_hwnds: Vec::new(),
            own_accent: None,
            set_accent: None,
            desktop_history: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Live,
    Closed,
}

/// Where a workspace's name came from; see `config::hook_may_rename`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum NameSource {
    /// Derived from the Claude hook's project and session name.
    #[default]
    Hook,
    /// Taken from the window's own title.
    Detected,
    /// Typed in by the user.
    Manual,
}

/// The Windows accent colour pair, each `0xRRGGBB`: `start` is the Start/taskbar
/// shade, `accent` the main accent.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Accent {
    pub start: u32,
    pub accent: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct GitInfo {
    #[serde(default)]
    pub remote: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub pr_number: Option<u32>,
    #[serde(default)]
    pub pr_url: Option<String>,
}

/// What runs in a workspace's terminal: WSL (`Workspace.distro`) or a Windows
/// Terminal profile (Claude Code running natively on Windows).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Shell {
    #[default]
    Wsl,
    Profile { guid: String },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Workspace {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub name_source: NameSource,
    pub project: String,
    #[serde(default)]
    pub session_name: Option<String>,
    pub status: Status,
    #[serde(default)]
    pub desktop_guid: Option<String>,
    pub distro: String,
    #[serde(default)]
    pub shell: Shell,
    pub cwd: String,
    #[serde(default)]
    pub git: Option<GitInfo>,
    #[serde(default)]
    pub claude_session_id: Option<String>,
    #[serde(default)]
    pub wt_session: Option<String>,
    #[serde(default)]
    pub terminal_hwnd: Option<i64>,
    #[serde(default)]
    pub chrome_hwnd: Option<i64>,
    #[serde(default)]
    pub urls: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub last_active: DateTime<Utc>,
    /// When the workspace last became `Closed`; `None` while live or on old records.
    #[serde(default)]
    pub closed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub color: Option<String>,
}

impl Workspace {
    /// Marks the workspace closed and stamps when.
    pub fn set_closed(&mut self) {
        self.status = Status::Closed;
        self.closed_at = Some(Utc::now());
    }
}

/// Removes closed workspaces closed (else last active) more than `ttl_days`
/// before `now` and returns their names. `ttl_days == 0` keeps everything, and
/// a record still owning a desktop stays until reconcile removes the desktop.
pub fn expire_closed(state: &mut State, now: DateTime<Utc>, ttl_days: u32) -> Vec<String> {
    if ttl_days == 0 {
        return Vec::new();
    }
    let ttl = chrono::Duration::days(i64::from(ttl_days));
    let mut names = Vec::new();
    state.workspaces.retain(|w| {
        let expired = w.status == Status::Closed
            && w.desktop_guid.is_none()
            && now - w.closed_at.unwrap_or(w.last_active) > ttl;
        if expired {
            names.push(w.name.clone());
        }
        !expired
    });
    names
}

/// Loads state; a missing file yields the default. A corrupt file is moved
/// to `<path>.bad` and the default is returned.
pub fn load(path: &Path) -> Result<State> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(State::default()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    match serde_json::from_slice(&bytes) {
        Ok(state) => Ok(state),
        Err(_) => {
            let mut bad = path.as_os_str().to_owned();
            bad.push(".bad");
            std::fs::rename(path, &bad)
                .with_context(|| format!("moving corrupt {} aside", path.display()))?;
            Ok(State::default())
        }
    }
}

/// Writes `<path>.tmp` then renames over `path`, so readers never see a partial file.
pub fn save(path: &Path, state: &State) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    std::fs::write(&tmp, serde_json::to_vec_pretty(state)?)
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn see_desktop_keeps_a_deduped_capped_history() {
        let mut s = State::default();
        for g in ["a", "b", "a"] {
            s.see_desktop(g);
        }
        assert_eq!(s.desktop_history, ["a", "b"]);
        for i in 0..12 {
            s.see_desktop(&format!("g{i}"));
        }
        assert_eq!(s.desktop_history.len(), DESKTOP_HISTORY);
        assert_eq!(s.desktop_history[0], "g11");
        assert_eq!(s.desktop_history[9], "g2");
    }

    fn desktops(guids: &[&str]) -> Vec<DesktopInfo> {
        guids.iter().map(|g| DesktopInfo { guid: g.to_string(), name: g.to_string() }).collect()
    }

    #[test]
    fn previous_desktop_skips_gone_and_closed_desktops() {
        let mut s = State::default();
        for g in ["a", "b", "c"] {
            s.see_desktop(g);
        }
        assert_eq!(s.desktop_history, ["c", "b", "a"]);
        assert_eq!(s.previous_desktop(&desktops(&["a", "b", "c"])), Some("b"));
        assert_eq!(s.previous_desktop(&desktops(&["a", "c"])), Some("a"), "b is gone");
        let mut w = full_workspace();
        w.status = Status::Closed;
        w.desktop_guid = Some("b".into());
        s.workspaces.push(w);
        assert_eq!(s.previous_desktop(&desktops(&["a", "b", "c"])), Some("a"), "b is closed");
        assert_eq!(s.previous_desktop(&desktops(&["b", "c"])), None, "only the current one is left");
    }

    #[test]
    fn old_state_with_seen_and_previous_fields_loads() {
        let s: State = serde_json::from_str(
            r#"{"version":1,"workspaces":[],"seen_desktop":"g2","previous_desktop":"g1"}"#,
        )
        .unwrap();
        assert!(s.desktop_history.is_empty());
    }

    #[test]
    fn workspace_without_name_source_is_hook() {
        let json = r#"{"id":"i","name":"n","project":"p","status":"live","distro":"D","cwd":"/c","last_active":"2026-01-01T00:00:00Z"}"#;
        let w: Workspace = serde_json::from_str(json).unwrap();
        assert_eq!(w.name_source, NameSource::Hook);
    }

    #[test]
    fn old_state_reads_as_wsl() {
        let json = r#"{"id":"i","name":"n","project":"p","status":"live","distro":"D","cwd":"/c","last_active":"2026-01-01T00:00:00Z"}"#;
        let w: Workspace = serde_json::from_str(json).unwrap();
        assert_eq!(w.shell, Shell::Wsl);
        let p = Shell::Profile { guid: "{61c5}".into() };
        let back: Shell = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back, p);
    }

    #[test]
    fn shell_on_disk_shape() {
        assert_eq!(serde_json::to_string(&Shell::Wsl).unwrap(), r#"{"kind":"wsl"}"#);
        let p = Shell::Profile { guid: "{g}".into() };
        assert_eq!(serde_json::to_string(&p).unwrap(), r#"{"kind":"profile","guid":"{g}"}"#);
    }

    #[test]
    fn old_state_without_colours_loads() {
        let json = r#"{"id":"i","name":"n","project":"p","status":"live","distro":"D","cwd":"/c","last_active":"2026-01-01T00:00:00Z"}"#;
        let w: Workspace = serde_json::from_str(json).unwrap();
        assert_eq!(w.color, None);
    }

    fn full_workspace() -> Workspace {
        Workspace {
            id: "id1".into(),
            name: "alpha".into(),
            name_source: Default::default(),
            project: "proj".into(),
            session_name: Some("s".into()),
            status: Status::Live,
            desktop_guid: Some("guid".into()),
            distro: "Debian".into(),
            shell: Default::default(),
            cwd: "/home/x".into(),
            git: Some(GitInfo {
                remote: Some("git@x:y".into()),
                branch: Some("main".into()),
                pr_number: Some(7),
                pr_url: Some("http://pr".into()),
            }),
            claude_session_id: Some("cs".into()),
            wt_session: Some("wt".into()),
            terminal_hwnd: Some(42),
            chrome_hwnd: Some(43),
            urls: vec!["http://a".into()],
            tags: vec!["t".into()],
            last_active: Utc::now(),
            closed_at: None,
            color: Some("teal".into()),
        }
    }

    fn closed_ws(name: &str, status: Status, closed_at: Option<DateTime<Utc>>, active: DateTime<Utc>) -> Workspace {
        Workspace {
            name: name.into(),
            status,
            closed_at,
            last_active: active,
            desktop_guid: None,
            ..full_workspace()
        }
    }

    #[test]
    fn expire_closed_drops_only_closed_past_the_ttl() {
        let now = Utc::now();
        let d = |n| now - chrono::Duration::days(n);
        let mut s = State {
            workspaces: vec![
                closed_ws("old", Status::Closed, Some(d(8)), d(8)),
                closed_ws("recent", Status::Closed, Some(d(6)), d(6)),
                closed_ws("live", Status::Live, None, d(30)),
            ],
            ..State::default()
        };
        assert_eq!(expire_closed(&mut s, now, 7), ["old"]);
        let names: Vec<_> = s.workspaces.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(names, ["recent", "live"]);
    }

    #[test]
    fn expire_closed_prefers_closed_at_over_last_active() {
        let now = Utc::now();
        let d = |n| now - chrono::Duration::days(n);
        let mut s = State {
            workspaces: vec![
                closed_ws("stamped", Status::Closed, Some(d(1)), d(30)),
                closed_ws("legacy", Status::Closed, None, d(8)),
            ],
            ..State::default()
        };
        assert_eq!(expire_closed(&mut s, now, 7), ["legacy"]);
        assert_eq!(s.workspaces[0].name, "stamped");
    }

    #[test]
    fn expire_closed_keeps_record_that_still_owns_a_desktop() {
        let now = Utc::now();
        let old = now - chrono::Duration::days(8);
        let mut w = closed_ws("owner", Status::Closed, Some(old), old);
        w.desktop_guid = Some("g".into());
        let mut s = State { workspaces: vec![w], ..State::default() };
        assert!(expire_closed(&mut s, now, 7).is_empty());
        assert_eq!(s.workspaces.len(), 1);
    }

    #[test]
    fn expire_closed_zero_ttl_keeps_everything() {
        let now = Utc::now();
        let old = now - chrono::Duration::days(400);
        let mut s = State {
            workspaces: vec![closed_ws("a", Status::Closed, Some(old), old)],
            ..State::default()
        };
        assert!(expire_closed(&mut s, now, 0).is_empty());
        assert_eq!(s.workspaces.len(), 1);
    }

    #[test]
    fn set_closed_stamps_closed_at() {
        let mut w = full_workspace();
        w.set_closed();
        assert_eq!(w.status, Status::Closed);
        let first = w.closed_at.unwrap();
        assert!((Utc::now() - first).num_seconds().abs() <= 1);
        w.closed_at = Some(first - chrono::Duration::days(3));
        w.set_closed();
        assert!(w.closed_at.unwrap() > first - chrono::Duration::days(1));
    }

    #[test]
    fn load_missing_file_returns_empty_state() {
        let dir = tempdir().unwrap();
        let s = load(&dir.path().join("none.json")).unwrap();
        assert_eq!(s, State::default());
        assert_eq!(s.version, 1);
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("state.json");
        let s = State {
            version: 1,
            workspaces: vec![full_workspace()],
            detached_hwnds: vec![42],
            own_accent: Some(Accent { start: 1, accent: 2 }),
            set_accent: Some(Accent { start: 3, accent: 4 }),
            desktop_history: vec!["g2".into(), "g1".into()],
        };
        save(&p, &s).unwrap();
        assert_eq!(load(&p).unwrap(), s);
    }

    #[test]
    fn save_is_atomic_and_creates_parent_dir() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("a/b/state.json");
        save(&p, &State::default()).unwrap();
        assert!(p.exists());
        assert!(!p.with_extension("json.tmp").exists());
    }

    #[test]
    fn load_moves_corrupt_file_aside() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("state.json");
        std::fs::write(&p, br#"{"workspaces": ["#).unwrap();
        assert_eq!(load(&p).unwrap(), State::default());
        let bad = dir.path().join("state.json.bad");
        assert_eq!(std::fs::read(&bad).unwrap(), br#"{"workspaces": ["#);
        assert!(!p.exists());
    }

    #[test]
    fn status_serialises_lowercase() {
        assert_eq!(serde_json::to_string(&Status::Live).unwrap(), "\"live\"");
    }
}
