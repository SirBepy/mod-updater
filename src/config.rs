use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const DEFAULT_MANIFEST_URL: &str = "https://mc.sirbepy.dev/updater/manifest.json";
pub const DEFAULT_HINT: &str = "Claude SMP";
/// What the "Claude SMP" pack runs on, for as long as its manifest does not say.
pub const DEFAULT_MINECRAFT: &str = "26.3";
pub const DEFAULT_LOADER: &str = "fabric";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Config {
    /// Where the manifest JSON lives (HTTPS).
    #[serde(default = "default_url")]
    pub manifest_url: String,
    /// Game folder (the one that contains `mods/`). Empty = autodetect on every check.
    #[serde(default)]
    pub game_dir: String,
    /// Substring of the launcher instance name, for autodetect where a launcher does not say
    /// what an instance runs. Empty = use the manifest's `name`.
    #[serde(default = "default_hint")]
    pub instance_hint: String,
    /// Testing only: allow plain http to 127.0.0.1/localhost.
    #[serde(default)]
    pub allow_insecure_loopback: bool,
}

fn default_url() -> String {
    DEFAULT_MANIFEST_URL.to_string()
}

fn default_hint() -> String {
    DEFAULT_HINT.to_string()
}

impl Default for Config {
    fn default() -> Self {
        Config {
            manifest_url: default_url(),
            game_dir: String::new(),
            instance_hint: default_hint(),
            allow_insecure_loopback: false,
        }
    }
}

/// Where config, state and log live.
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub dir: PathBuf,
    pub config: PathBuf,
    pub state: PathBuf,
    pub log: PathBuf,
}

impl AppPaths {
    pub fn in_dir(dir: &Path) -> Self {
        AppPaths {
            dir: dir.to_path_buf(),
            config: dir.join("config.json"),
            state: dir.join("state.json"),
            log: dir.join("updater.log"),
        }
    }

    /// `%APPDATA%\ModUpdater`
    pub fn default_location() -> Self {
        // MOD_UPDATER_HOME lets tests and portable setups keep everything elsewhere.
        if let Some(home) = std::env::var_os("MOD_UPDATER_HOME") {
            return Self::in_dir(Path::new(&home));
        }
        let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        Self::in_dir(&base.join("ModUpdater"))
    }
}

/// Missing file = defaults. A file that exists but does not parse is an error, so a typo
/// in a hand-edited config is reported instead of silently overwritten.
pub fn load(path: &Path) -> Result<Config, String> {
    match std::fs::read(path) {
        Ok(b) => parse(&b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(format!("cannot read config.json: {e}")),
    }
}

fn parse(bytes: &[u8]) -> Result<Config, String> {
    // Some Windows editors save UTF-8 with a byte order mark, which JSON does not allow.
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let mut cfg: Config = serde_json::from_slice(bytes).map_err(|e| {
        let e = e.to_string();
        if e.contains("escape") {
            format!("config.json is not valid: write folder paths with / instead of a single \\ ({e})")
        } else {
            format!("config.json is not valid JSON, fix it in Settings or delete it ({e})")
        }
    })?;
    cfg.manifest_url = cfg.manifest_url.trim().to_string();
    Ok(cfg)
}

pub fn save(path: &Path, cfg: &Config) -> Result<(), String> {
    let json = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    crate::state::write_atomic(path, json.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mu-cfg-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn missing_file_gives_defaults() {
        let d = tmp("missing");
        let c = load(&d.join("config.json")).unwrap();
        assert_eq!(c.manifest_url, DEFAULT_MANIFEST_URL);
        assert_eq!(c.instance_hint, "Claude SMP");
        assert!(!c.allow_insecure_loopback);
    }

    #[test]
    fn roundtrip_and_partial_files() {
        let d = tmp("rt");
        let p = d.join("config.json");
        let c = Config { game_dir: "C:\\a\\b".into(), ..Config::default() };
        save(&p, &c).unwrap();
        assert_eq!(load(&p).unwrap(), c);
        std::fs::write(&p, br#"{"game_dir":"X"}"#).unwrap();
        let c2 = load(&p).unwrap();
        assert_eq!(c2.game_dir, "X");
        assert_eq!(c2.manifest_url, DEFAULT_MANIFEST_URL);
    }

    #[test]
    fn tolerates_bom_and_stray_spaces_and_explains_backslashes() {
        let d = tmp("bom");
        let p = d.join("config.json");
        std::fs::write(&p, b"\xef\xbb\xbf{\"manifest_url\":\" https://x.dev/m.json \"}").unwrap();
        assert_eq!(load(&p).unwrap().manifest_url, "https://x.dev/m.json");
        std::fs::write(&p, br#"{"game_dir":"C:\Users\x"}"#).unwrap();
        let err = load(&p).unwrap_err();
        assert!(err.contains("instead of a single"), "{err}");
    }

    #[test]
    fn broken_file_is_an_error_not_defaults() {
        let d = tmp("bad");
        let p = d.join("config.json");
        std::fs::write(&p, b"{ nope").unwrap();
        assert!(load(&p).is_err());
    }
}
