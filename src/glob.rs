//! `*` / `?` matching for manifest `remove` entries, and expansion against the game folder.

use crate::paths;
use std::path::{Path, PathBuf};

/// Case-insensitive (Windows file names) wildcard match: `*` = any run, `?` = one char.
pub fn matches(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let (mut pi, mut ni) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut mark = 0usize;
    while ni < n.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ni;
            pi += 1;
        } else if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Files in the game folder matched by the (already validated) remove patterns.
/// Only regular files directly in the pattern's folder are returned: never directories,
/// never symlinks, never anything outside `game_dir`.
pub fn expand(game_dir: &Path, patterns: &[String]) -> Result<Vec<PathBuf>, String> {
    let mut out: Vec<PathBuf> = Vec::new();
    for pat in patterns {
        paths::validate_remove_pattern(pat)?;
        let (dir_rel, file_pat) = pat.rsplit_once('/').ok_or("pattern without folder")?;
        let dir = paths::join_inside(game_dir, dir_rel)?;
        let rd = match std::fs::read_dir(&dir) {
            Ok(r) => r,
            Err(_) => continue,
        };
        for entry in rd.flatten() {
            let is_file = entry.file_type().map(|t| t.is_file()).unwrap_or(false);
            if !is_file {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if matches(file_pat, &name) {
                let p = entry.path();
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
    }
    out.sort();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_basics() {
        assert!(matches("classes-tree-*.jar", "classes-tree-1.0.0.jar"));
        assert!(matches("classes-tree-*.jar", "Classes-Tree-1.1.0.JAR"));
        assert!(!matches("classes-tree-*.jar", "classes-tree-1.0.0.zip"));
        assert!(!matches("classes-tree-*.jar", "other-1.0.jar"));
        assert!(matches("a?c.jar", "abc.jar"));
        assert!(!matches("a?c.jar", "ac.jar"));
        assert!(matches("*", "anything"));
        assert!(matches("a*b*c", "aXXbYYc"));
        assert!(!matches("a*b*c", "aXXbYY"));
    }

    #[test]
    fn expand_only_files_in_folder() {
        let root = std::env::temp_dir().join(format!("mu-glob-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods/sub")).unwrap();
        std::fs::write(root.join("mods/classes-tree-1.0.0.jar"), b"a").unwrap();
        std::fs::write(root.join("mods/classes-tree-1.0.1.jar"), b"b").unwrap();
        std::fs::write(root.join("mods/keep.jar"), b"c").unwrap();
        std::fs::write(root.join("mods/sub/classes-tree-9.jar"), b"d").unwrap();
        std::fs::create_dir_all(root.join("mods/classes-tree-dir.jar")).unwrap();
        let got = expand(&root, &["mods/classes-tree-*.jar".to_string()]).unwrap();
        let names: Vec<String> = got
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["classes-tree-1.0.0.jar", "classes-tree-1.0.1.jar"]);
        assert!(expand(&root, &["../x/*.jar".to_string()]).is_err());
        assert!(expand(&root, &["config/missing-*.json".to_string()]).unwrap().is_empty());
        std::fs::remove_dir_all(&root).ok();
    }
}
