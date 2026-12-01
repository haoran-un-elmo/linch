//! Persistent workspace state (`state.json`); the daemon is its single writer.
use std::path::Path;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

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
    /// The desktop the worker last saw the user on.
    #[serde(default)]
    pub seen_desktop: Option<String>,
    /// The desktop the user was on before `seen_desktop`; the palette preselects it.
    #[serde(default)]
    pub previous_desktop: Option<String>,
}

impl State {
    /// Records that the user is on desktop `guid`; a change makes the last one `previous_desktop`.
    pub fn see_desktop(&mut self, guid: &str) {
        if self.seen_desktop.as_deref() != Some(guid) {
            self.previous_desktop = self.seen_desktop.take();
            self.seen_desktop = Some(guid.to_string());
        }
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
            seen_desktop: None,
            previous_desktop: None,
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
    #[serde(default)]
    pub color: Option<String>,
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
    fn see_desktop_moves_last_seen_to_previous() {
        let mut s = State::default();
        s.see_desktop("a");
        assert_eq!((s.seen_desktop.as_deref(), s.previous_desktop.as_deref()), (Some("a"), None));
        s.see_desktop("b");
        assert_eq!((s.seen_desktop.as_deref(), s.previous_desktop.as_deref()), (Some("b"), Some("a")));
        s.see_desktop("b");
        assert_eq!((s.seen_desktop.as_deref(), s.previous_desktop.as_deref()), (Some("b"), Some("a")));
    }

    #[test]
    fn old_state_without_desktop_fields_loads() {
        let s: State = serde_json::from_str(r#"{"version":1,"workspaces":[]}"#).unwrap();
        assert_eq!((s.seen_desktop, s.previous_desktop), (None, None));
    }

    #[test]
    fn workspace_without_name_source_is_hook() {
        let json = r#"{"id":"i","name":"n","project":"p","status":"live","distro":"D","cwd":"/c","last_active":"2026-01-01T00:00:00Z"}"#;
        let w: Workspace = serde_json::from_str(json).unwrap();
        assert_eq!(w.name_source, NameSource::Hook);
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
            color: Some("teal".into()),
        }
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
            seen_desktop: Some("g2".into()),
            previous_desktop: Some("g1".into()),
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
