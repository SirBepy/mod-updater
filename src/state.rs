use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct State {
    #[serde(default)]
    pub installed_name: Option<String>,
    #[serde(default)]
    pub installed_version: Option<String>,
    /// Unix seconds of the last successful install that changed something.
    #[serde(default)]
    pub last_updated: Option<u64>,
    #[serde(default)]
    pub last_check: Option<u64>,
    /// Set when an install could not finish because a file was locked; holds the target version.
    #[serde(default)]
    pub pending_version: Option<String>,
    /// The folder the last check worked on, and how to name it in the menu (so the menu can
    /// show and open it before, or without, a new check).
    #[serde(default)]
    pub target_dir: Option<String>,
    #[serde(default)]
    pub target_label: Option<String>,
}

/// Unreadable or missing state is treated as a fresh install: every file is re-verified
/// against its hash anyway, so nothing is lost by starting over.
pub fn load(path: &Path) -> State {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save(path: &Path, st: &State) -> Result<(), String> {
    let json = serde_json::to_string_pretty(st).map_err(|e| e.to_string())?;
    write_atomic(path, json.as_bytes())
}

/// Write to a sibling temp file, then rename over the target.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("cannot replace {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_corrupt_fallback() {
        let d = std::env::temp_dir().join(format!("mu-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let p = d.join("state.json");
        assert_eq!(load(&p), State::default());
        let st = State {
            installed_name: Some("P".into()),
            installed_version: Some("1.2.3".into()),
            last_updated: Some(42),
            ..State::default()
        };
        save(&p, &st).unwrap();
        assert_eq!(load(&p), st);
        std::fs::write(&p, b"garbage").unwrap();
        assert_eq!(load(&p), State::default());
        std::fs::remove_dir_all(&d).ok();
    }
}
