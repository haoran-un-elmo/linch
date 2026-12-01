//! User settings (`config.json`, next to `state.json`).
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::paths::config_path_in;
use crate::state::NameSource;

/// How a Claude hook's session name competes with names chosen another way.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum NamingMode {
    /// The hook never overwrites a name set by hand.
    #[default]
    Manual,
    /// The hook names a workspace only until it is named some other way.
    Set,
    /// The hook always renames.
    Latest,
}

impl NamingMode {
    pub fn as_str(self) -> &'static str {
        match self {
            NamingMode::Manual => "manual",
            NamingMode::Set => "set",
            NamingMode::Latest => "latest",
        }
    }
}

/// How a workspace's colour is shown on its desktop.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Marking {
    /// Tint the window accent colour.
    #[default]
    Accent,
    /// Tint the desktop wallpaper.
    Wallpaper,
    /// No colour marking.
    None,
}

impl Marking {
    pub fn as_str(self) -> &'static str {
        match self {
            Marking::Accent => "accent",
            Marking::Wallpaper => "wallpaper",
            Marking::None => "none",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Config {
    #[serde(default)]
    pub naming: NamingMode,
    #[serde(default)]
    pub marking: Marking,
    /// Days after which a closed workspace is forgotten; 0 keeps them forever.
    #[serde(default = "default_closed_ttl_days")]
    pub closed_ttl_days: u32,
}

fn default_closed_ttl_days() -> u32 {
    7
}

impl Default for Config {
    fn default() -> Self {
        Config {
            naming: NamingMode::default(),
            marking: Marking::default(),
            closed_ttl_days: default_closed_ttl_days(),
        }
    }
}

/// Whether a hook rename may replace a name whose origin is `source`.
pub fn hook_may_rename(mode: NamingMode, source: NameSource) -> bool {
    match mode {
        NamingMode::Latest => true,
        NamingMode::Set => source == NameSource::Hook,
        NamingMode::Manual => source != NameSource::Manual,
    }
}

/// Reads `config.json` under `home`; a missing or unparsable file yields the defaults.
pub fn load(home: &Path) -> Config {
    load_checked(home).0
}

/// Like `load`, plus a warning when the file exists but cannot be used (bad
/// JSON or an unknown value); a missing file is not a problem.
pub fn load_checked(home: &Path) -> (Config, Option<String>) {
    let Ok(bytes) = std::fs::read(config_path_in(home)) else {
        return (Config::default(), None);
    };
    match serde_json::from_slice(&bytes) {
        Ok(c) => (c, None),
        Err(e) => (Config::default(), Some(format!("config.json ignored, using defaults: {e}"))),
    }
}

/// Writes `<path>.tmp` then renames over `config.json`, so readers never see a partial file.
pub fn save(home: &Path, c: &Config) -> Result<()> {
    let path = config_path_in(home);
    std::fs::create_dir_all(home).with_context(|| format!("creating {}", home.display()))?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    std::fs::write(&tmp, serde_json::to_vec_pretty(c)?)
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use NameSource::{Detected, Hook};
    use NamingMode::{Latest, Set};
    use tempfile::tempdir;

    #[test]
    fn hook_may_rename_table() {
        let cases = [
            (NamingMode::Manual, Hook, true),
            (NamingMode::Manual, Detected, true),
            (NamingMode::Manual, NameSource::Manual, false),
            (Set, Hook, true),
            (Set, Detected, false),
            (Set, NameSource::Manual, false),
            (Latest, Hook, true),
            (Latest, Detected, true),
            (Latest, NameSource::Manual, true),
        ];
        for (mode, source, want) in cases {
            assert_eq!(hook_may_rename(mode, source), want, "{mode:?} {source:?}");
        }
    }

    #[test]
    fn closed_ttl_days_defaults_to_seven() {
        assert_eq!(Config::default().closed_ttl_days, 7);
        let d = tempdir().unwrap();
        std::fs::write(config_path_in(d.path()), r#"{"naming":"set"}"#).unwrap();
        assert_eq!(load(d.path()).closed_ttl_days, 7);
        std::fs::write(config_path_in(d.path()), r#"{"closed_ttl_days":0}"#).unwrap();
        assert_eq!(load(d.path()).closed_ttl_days, 0);
    }

    #[test]
    fn load_missing_is_manual() {
        let d = tempdir().unwrap();
        assert_eq!(load(d.path()).naming, NamingMode::Manual);
    }

    #[test]
    fn load_garbage_is_manual() {
        let d = tempdir().unwrap();
        std::fs::write(config_path_in(d.path()), "{nope").unwrap();
        assert_eq!(load(d.path()).naming, NamingMode::Manual);
    }

    #[test]
    fn load_checked_warns_on_bad_value_not_on_missing_file() {
        let d = tempdir().unwrap();
        assert_eq!(load_checked(d.path()), (Config::default(), None));
        std::fs::write(config_path_in(d.path()), r#"{"naming": "Latest"}"#).unwrap();
        let (c, warning) = load_checked(d.path());
        assert_eq!(c.naming, NamingMode::Manual);
        assert!(warning.unwrap().contains("config.json ignored"));
        std::fs::write(config_path_in(d.path()), r#"{"naming": "latest"}"#).unwrap();
        assert_eq!(load_checked(d.path()), (Config { naming: Latest, ..Config::default() }, None));
    }

    #[test]
    fn save_then_load_round_trips() {
        let d = tempdir().unwrap();
        save(d.path(), &Config { naming: Latest, ..Config::default() }).unwrap();
        assert_eq!(load(d.path()).naming, Latest);
    }

    fn write_cfg(d: &Path, json: &str) {
        std::fs::write(config_path_in(d), json).unwrap();
    }

    #[test]
    fn reads_each_marking() {
        let d = tempdir().unwrap();
        for (json, want) in [
            (r#"{"marking":"accent"}"#, Marking::Accent),
            (r#"{"marking":"wallpaper"}"#, Marking::Wallpaper),
            (r#"{"marking":"none"}"#, Marking::None),
        ] {
            write_cfg(d.path(), json);
            assert_eq!(load_checked(d.path()), (Config { marking: want, ..Config::default() }, None));
        }
    }

    #[test]
    fn file_without_marking_keeps_naming() {
        let d = tempdir().unwrap();
        write_cfg(d.path(), r#"{"naming":"latest"}"#);
        assert_eq!(
            load_checked(d.path()),
            (Config { naming: Latest, ..Config::default() }, None)
        );
    }

    #[test]
    fn bad_marking_value_falls_back_with_warning() {
        let d = tempdir().unwrap();
        write_cfg(d.path(), r#"{"marking":"Accent"}"#);
        let (c, warning) = load_checked(d.path());
        assert_eq!(c, Config::default());
        assert!(warning.is_some());
    }

    #[test]
    fn save_then_load_round_trips_marking() {
        let d = tempdir().unwrap();
        let c = Config { naming: Set, marking: Marking::Wallpaper, closed_ttl_days: 3 };
        save(d.path(), &c).unwrap();
        assert_eq!(load(d.path()), c);
    }
}
