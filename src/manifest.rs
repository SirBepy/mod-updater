//! Manifest schema v1.
//!
//! ```json
//! {"schema":1,"name":"Claude SMP","version":"1.9.8",
//!  "files":[{"path":"mods/x-1.0.jar","url":"https://.../x-1.0.jar","sha256":"<hex>","size":123}],
//!  "remove":["mods/x-*.jar"]}
//! ```

use crate::{http, paths, Policy, MAX_FILES, MAX_FILE_BYTES, MAX_MANIFEST_BYTES, MAX_TOTAL_BYTES};
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct FileEntry {
    pub path: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Manifest {
    pub schema: u32,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub files: Vec<FileEntry>,
    #[serde(default)]
    pub remove: Vec<String>,
    /// Optional: what the pack runs on (`26.3`, `fabric`), used to find the instance.
    #[serde(default)]
    pub minecraft: Option<String>,
    #[serde(default)]
    pub loader: Option<String>,
}

/// Parses and fully validates a manifest. Unknown fields are ignored so a newer generator
/// can add data without breaking older updaters; a different `schema` number is refused.
pub fn parse(bytes: &[u8], policy: &Policy) -> Result<Manifest, String> {
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err("manifest too large".into());
    }
    let mut m: Manifest =
        serde_json::from_slice(bytes).map_err(|e| format!("manifest is not valid: {e}"))?;
    if m.schema != 1 {
        return Err(format!("unsupported manifest schema {} (this updater reads 1)", m.schema));
    }
    m.name = m.name.trim().to_string();
    m.version = m.version.trim().to_string();
    if m.name.is_empty() || m.name.chars().count() > 100 {
        return Err("manifest name missing or too long".into());
    }
    if m.version.is_empty() || m.version.len() > 64 {
        return Err("manifest version missing or too long".into());
    }
    if m.files.len() > MAX_FILES || m.remove.len() > MAX_FILES {
        return Err("manifest lists too many entries".into());
    }
    let mut total: u64 = 0;
    let mut seen: Vec<String> = Vec::new();
    for f in &mut m.files {
        paths::validate_install_path(&f.path)?;
        let key = f.path.to_ascii_lowercase();
        if seen.contains(&key) {
            return Err(format!("duplicate path in manifest: {}", f.path));
        }
        seen.push(key);
        http::validate_url(&f.url, policy)?;
        if f.sha256.len() != 64 || !f.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!("sha256 must be 64 hex characters: {}", f.path));
        }
        f.sha256 = f.sha256.to_ascii_lowercase();
        if f.size == 0 || f.size > MAX_FILE_BYTES {
            return Err(format!("file size out of range: {}", f.path));
        }
        total += f.size;
    }
    if total > MAX_TOTAL_BYTES {
        return Err("manifest total size too large".into());
    }
    for r in &m.remove {
        paths::validate_remove_pattern(r)?;
    }
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn good() -> String {
        format!(
            r#"{{"schema":1,"name":"Claude SMP","version":"1.9.8","files":[{{"path":"mods/classes-tree-1.1.0.jar","url":"https://mc.sirbepy.dev/downloads/classes-tree-1.1.0.jar","sha256":"{SHA}","size":152938}}],"remove":["mods/classes-tree-*.jar"]}}"#
        )
    }

    #[test]
    fn parses_the_documented_example() {
        let m = parse(good().as_bytes(), &Policy::default()).unwrap();
        assert_eq!(m.name, "Claude SMP");
        assert_eq!(m.version, "1.9.8");
        assert_eq!(m.files.len(), 1);
        assert_eq!(m.files[0].size, 152938);
        assert_eq!(m.remove, vec!["mods/classes-tree-*.jar"]);
    }

    #[test]
    fn files_and_remove_are_optional_and_unknown_fields_ignored() {
        let m = parse(br#"{"schema":1,"name":"P","version":"1","extra":true}"#, &Policy::default())
            .unwrap();
        assert!(m.files.is_empty() && m.remove.is_empty());
    }

    #[test]
    fn rejects_wrong_schema_and_garbage() {
        assert!(parse(br#"{"schema":2,"name":"P","version":"1"}"#, &Policy::default()).is_err());
        assert!(parse(b"not json", &Policy::default()).is_err());
        assert!(parse(br#"{"schema":1,"name":"","version":"1"}"#, &Policy::default()).is_err());
        assert!(parse(br#"{"schema":1,"name":"P"}"#, &Policy::default()).is_err());
    }

    #[test]
    fn rejects_bad_entries() {
        let p = Policy::default();
        let http_url = good().replace("https://", "http://");
        assert!(parse(http_url.as_bytes(), &p).is_err());
        let bad_hash = good().replace(SHA, "zz");
        assert!(parse(bad_hash.as_bytes(), &p).is_err());
        let traversal = good().replace("mods/classes-tree-1.1.0.jar", "../evil.jar");
        assert!(parse(traversal.as_bytes(), &p).is_err());
        let exe = good().replace("mods/classes-tree-1.1.0.jar", "mods/evil.exe");
        assert!(parse(exe.as_bytes(), &p).is_err());
        let zero = good().replace("152938", "0");
        assert!(parse(zero.as_bytes(), &p).is_err());
        let wipe = good().replace("mods/classes-tree-*.jar", "mods/*");
        assert!(parse(wipe.as_bytes(), &p).is_err());
        let dup = good().replace(
            "}],\"remove\"",
            &format!(
                "}},{{\"path\":\"MODS/classes-tree-1.1.0.jar\",\"url\":\"https://x.dev/a.jar\",\"sha256\":\"{SHA}\",\"size\":1}}],\"remove\""
            ),
        );
        assert!(parse(dup.as_bytes(), &p).is_err());
    }

    #[test]
    fn loopback_http_only_when_opted_in() {
        let local = good().replace("https://mc.sirbepy.dev", "http://127.0.0.1:8080");
        assert!(parse(local.as_bytes(), &Policy::default()).is_err());
        assert!(parse(local.as_bytes(), &Policy { allow_loopback_http: true }).is_ok());
        let remote_http = good().replace("https://mc.sirbepy.dev", "http://example.com");
        assert!(parse(remote_http.as_bytes(), &Policy { allow_loopback_http: true }).is_err());
    }
}
