//! Manifest path sanitising. Every path a manifest hands us is relative to the game
//! folder, uses `/` separators and must stay inside it. Rules are deliberately stricter
//! than the OS: anything that could be read as absolute, a drive, a stream, a device
//! name or a parent reference is rejected rather than normalised.

use std::path::{Path, PathBuf};

const RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

const CONFIG_EXTS: [&str; 10] = [
    "json", "json5", "toml", "properties", "cfg", "conf", "yml", "yaml", "txt", "ini",
];

/// Splits and validates a relative path (or, with `allow_wildcards`, a glob whose `*`/`?`
/// may appear only in the last segment). Returns the segments.
fn segments(path: &str, allow_wildcards: bool) -> Result<Vec<&str>, String> {
    if path.is_empty() {
        return Err("empty path".into());
    }
    if path.len() > 240 {
        return Err(format!("path too long: {path}"));
    }
    let segs: Vec<&str> = path.split('/').collect();
    let last = segs.len() - 1;
    for (i, s) in segs.iter().enumerate() {
        if s.is_empty() {
            return Err(format!("empty path segment (absolute path or `//`): {path}"));
        }
        if *s == "." || *s == ".." {
            return Err(format!("`.` or `..` segment not allowed: {path}"));
        }
        if s.ends_with('.') || s.ends_with(' ') {
            return Err(format!("segment ends with dot or space: {path}"));
        }
        for c in s.chars() {
            let wildcard = c == '*' || c == '?';
            if wildcard && allow_wildcards && i == last {
                continue;
            }
            if (c as u32) < 0x20 || "<>:\"\\|?*".contains(c) {
                return Err(format!("illegal character {c:?} in path: {path}"));
            }
        }
        let stem = s.split('.').next().unwrap_or("").to_ascii_lowercase();
        if RESERVED.contains(&stem.as_str()) {
            return Err(format!("reserved device name in path: {path}"));
        }
    }
    Ok(segs)
}

fn extension_allowed(top: &str, file_name: &str) -> Result<(), String> {
    // Only these folders may be touched: launcher and game jars (versions/, libraries/) and
    // the updater's own `.modupdater` work area stay out of reach of a manifest.
    if !["mods", "config", "resourcepacks"].contains(&top.to_ascii_lowercase().as_str()) {
        return Err(format!("only mods/, config/ and resourcepacks/ can be managed, not {top}/"));
    }
    let ext = match file_name.rsplit_once('.') {
        Some((_, e)) => e.to_ascii_lowercase(),
        None => return Err(format!("file has no extension: {file_name}")),
    };
    let ok = match top.to_ascii_lowercase().as_str() {
        "config" => CONFIG_EXTS.contains(&ext.as_str()),
        "resourcepacks" => ext == "zip",
        _ => ext == "jar",
    };
    if ok {
        Ok(())
    } else {
        Err(format!("extension .{ext} not allowed here: {file_name}"))
    }
}

/// A file the manifest wants installed. Must be a plain relative path with an allowed
/// extension: `.jar` anywhere, plus data files under `config/` and `.zip` under
/// `resourcepacks/`.
pub fn validate_install_path(path: &str) -> Result<(), String> {
    let segs = segments(path, false)?;
    if segs.len() < 2 {
        return Err(format!("install path must be inside a folder (e.g. mods/x.jar): {path}"));
    }
    extension_allowed(segs[0], segs[segs.len() - 1])
}

/// A `remove` glob. Same rules, but `*` and `?` are allowed in the file name, and the
/// extension must be literal so a pattern like `mods/*` cannot wipe a folder.
pub fn validate_remove_pattern(pattern: &str) -> Result<(), String> {
    let segs = segments(pattern, true)?;
    if segs.len() < 2 {
        return Err(format!("remove pattern must be inside a folder: {pattern}"));
    }
    let name = segs[segs.len() - 1];
    // `mods/*.jar` would delete every mod the player added themselves.
    let literal_prefix = name.chars().take_while(|c| *c != '*' && *c != '?').count();
    if name.contains(['*', '?']) && literal_prefix < 3 {
        return Err(format!("remove pattern needs at least 3 literal characters before the wildcard: {pattern}"));
    }
    if let Some((_, ext)) = name.rsplit_once('.') {
        if ext.contains('*') || ext.contains('?') {
            return Err(format!("wildcard in extension not allowed: {pattern}"));
        }
    }
    extension_allowed(segs[0], name)
}

/// Joins a validated relative path onto the game folder.
pub fn join_inside(game_dir: &Path, rel: &str) -> Result<PathBuf, String> {
    let segs = segments(rel, true)?;
    let mut p = game_dir.to_path_buf();
    for s in segs {
        p.push(s);
    }
    debug_assert!(p.starts_with(game_dir));
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_normal_paths() {
        assert!(validate_install_path("mods/classes-tree-1.1.0.jar").is_ok());
        assert!(validate_install_path("mods/sub/x.JAR").is_ok());
        assert!(validate_install_path("config/classes.json").is_ok());
        assert!(validate_install_path("config/a/b.toml").is_ok());
        assert!(validate_install_path("resourcepacks/pack.zip").is_ok());
    }

    #[test]
    fn rejects_escapes() {
        for bad in [
            "../mods/x.jar",
            "mods/../../x.jar",
            "mods/./x.jar",
            "/mods/x.jar",
            "C:/mods/x.jar",
            "C:\\mods\\x.jar",
            "mods\\x.jar",
            "//server/share/x.jar",
            "mods//x.jar",
            "mods/x.jar:stream",
            "mods/x.jar.",
            "mods/x.jar ",
            "mods/CON.jar",
            "mods/nul.txt.jar",
            "",
            "x.jar",
        ] {
            assert!(validate_install_path(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn extension_policy() {
        assert!(validate_install_path("mods/x.exe").is_err());
        assert!(validate_install_path("mods/x.dll").is_err());
        assert!(validate_install_path("mods/x.bat").is_err());
        assert!(validate_install_path("mods/x.json").is_err());
        assert!(validate_install_path("mods/noext").is_err());
        assert!(validate_install_path("config/x.jar").is_err());
        assert!(validate_install_path("config/x.exe").is_err());
        assert!(validate_install_path("config/x.ps1").is_err());
        assert!(validate_install_path("resourcepacks/x.jar").is_err());
        assert!(validate_install_path("shaderpacks/x.zip").is_err());
    }

    #[test]
    fn only_managed_folders() {
        for bad in ["versions/1.21/1.21.jar", "libraries/x.jar", ".modupdater/stage/0.jar", "saves/w/x.json"] {
            assert!(validate_install_path(bad).is_err(), "should reject {bad:?}");
        }
        assert!(validate_remove_pattern("versions/old-*.jar").is_err());
        assert!(validate_remove_pattern(".modupdater/old-*.jar").is_err());
        assert!(validate_remove_pattern("MODS/old-*.jar").is_ok());
    }

    #[test]
    fn remove_pattern_needs_literal_prefix() {
        assert!(validate_remove_pattern("mods/*.jar").is_err());
        assert!(validate_remove_pattern("mods/a*.jar").is_err());
        assert!(validate_remove_pattern("mods/??.jar").is_err());
        assert!(validate_remove_pattern("mods/abc*.jar").is_ok());
        assert!(validate_remove_pattern("mods/exact-name.jar").is_ok());
    }

    #[test]
    fn remove_patterns() {
        assert!(validate_remove_pattern("mods/classes-tree-*.jar").is_ok());
        assert!(validate_remove_pattern("mods/old-?.jar").is_ok());
        assert!(validate_remove_pattern("mods/*").is_err());
        assert!(validate_remove_pattern("mods/*.*").is_err());
        assert!(validate_remove_pattern("mods/x.j*").is_err());
        assert!(validate_remove_pattern("*/x.jar").is_err());
        assert!(validate_remove_pattern("mods/../*.jar").is_err());
        assert!(validate_remove_pattern("/mods/*.jar").is_err());
        assert!(validate_remove_pattern("mods/*.exe").is_err());
        assert!(validate_remove_pattern("*.jar").is_err());
    }

    #[test]
    fn join_stays_inside() {
        let root = Path::new("C:/games/pack");
        let p = join_inside(root, "mods/a.jar").unwrap();
        assert!(p.starts_with(root));
        assert!(join_inside(root, "../a.jar").is_err());
    }
}
