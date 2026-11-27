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

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Config {
    #[serde(default)]
    pub naming: NamingMode,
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
        assert_eq!(load_checked(d.path()), (Config { naming: Latest }, None));
    }

    #[test]
    fn save_then_load_round_trips() {
        let d = tempdir().unwrap();
        save(d.path(), &Config { naming: Latest }).unwrap();
        assert_eq!(load(d.path()).naming, Latest);
    }
}
