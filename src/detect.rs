//! Finds launcher instances so the game folder can be chosen without typing a path.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub launcher: &'static str,
    pub name: String,
    pub dir: PathBuf,
}

impl Candidate {
    pub fn label(&self) -> String {
        format!("{}: {}", self.launcher, self.name)
    }
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.flatten().filter(|e| e.path().is_dir()).map(|e| e.path()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Lists Modrinth App profiles, Prism Launcher instances and the plain `.minecraft`
/// folder found under `appdata` (normally `%APPDATA%`).
pub fn candidates(appdata: &Path) -> Vec<Candidate> {
    let mut out = Vec::new();
    for p in subdirs(&appdata.join("ModrinthApp").join("profiles")) {
        out.push(Candidate { launcher: "Modrinth", name: name_of(&p), dir: p });
    }
    for inst in subdirs(&appdata.join("PrismLauncher").join("instances")) {
        // Prism keeps game data in `minecraft` (older: `.minecraft`) inside the instance.
        let game = [inst.join("minecraft"), inst.join(".minecraft")].into_iter().find(|p| p.is_dir());
        if let Some(game) = game {
            out.push(Candidate { launcher: "Prism", name: name_of(&inst), dir: game });
        }
    }
    let mc = appdata.join(".minecraft");
    if mc.is_dir() {
        out.push(Candidate { launcher: "Minecraft", name: ".minecraft".into(), dir: mc });
    }
    out
}

/// Lowercase, with `-` and `_` read as spaces: Modrinth names folders like
/// `Claude-SMP-26.3` for a pack called "Claude SMP".
fn normalize(s: &str) -> String {
    s.trim().to_lowercase().replace(['-', '_'], " ")
}

/// Candidate whose instance name contains `hint` (case-insensitive, `-`/`_` = space). Of
/// several matches the shortest name wins, so the original `Pack` beats `Pack (1)`. With
/// an empty hint, a lone candidate is accepted; otherwise nothing is guessed.
pub fn pick<'a>(cands: &'a [Candidate], hint: &str) -> Option<&'a Candidate> {
    let hint = normalize(hint);
    if hint.is_empty() {
        return if cands.len() == 1 { cands.first() } else { None };
    }
    cands
        .iter()
        .filter(|c| normalize(&c.name).contains(&hint))
        .min_by_key(|c| c.name.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("mu-detect-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("ModrinthApp/profiles/Claude SMP/mods")).unwrap();
        std::fs::create_dir_all(root.join("ModrinthApp/profiles/Other Pack")).unwrap();
        std::fs::create_dir_all(root.join("PrismLauncher/instances/My Prism Pack/minecraft/mods")).unwrap();
        std::fs::create_dir_all(root.join(".minecraft")).unwrap();
        root
    }

    #[test]
    fn finds_all_launchers() {
        let root = tree("all");
        let c = candidates(&root);
        let labels: Vec<String> = c.iter().map(|x| x.label()).collect();
        assert!(labels.contains(&"Modrinth: Claude SMP".to_string()));
        assert!(labels.contains(&"Modrinth: Other Pack".to_string()));
        assert!(labels.contains(&"Prism: My Prism Pack".to_string()));
        assert!(labels.contains(&"Minecraft: .minecraft".to_string()));
        let prism = c.iter().find(|x| x.launcher == "Prism").unwrap();
        assert!(prism.dir.ends_with("minecraft"));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn picks_by_hint_without_guessing() {
        let root = tree("pick");
        let c = candidates(&root);
        assert_eq!(pick(&c, "claude smp").unwrap().name, "Claude SMP");
        assert_eq!(pick(&c, "prism").unwrap().launcher, "Prism");
        assert!(pick(&c, "no such pack").is_none());
        assert!(pick(&c, "").is_none(), "several candidates and no hint must not guess");
        assert_eq!(pick(&c[..1], "").unwrap().name, c[0].name);

        // Modrinth-style folder names and duplicate profiles.
        std::fs::create_dir_all(root.join("ModrinthApp/profiles/Claude-SMP-26.3 (1)")).unwrap();
        std::fs::create_dir_all(root.join("ModrinthApp/profiles/Claude-SMP-26.3")).unwrap();
        let c = candidates(&root);
        assert_eq!(pick(&c, "Claude SMP").unwrap().name, "Claude SMP", "exact name is shortest");
        std::fs::remove_dir_all(root.join("ModrinthApp/profiles/Claude SMP")).unwrap();
        let c = candidates(&root);
        assert_eq!(pick(&c, "Claude SMP").unwrap().name, "Claude-SMP-26.3");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn empty_appdata_has_no_candidates() {
        let root = std::env::temp_dir().join(format!("mu-detect-empty-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        assert!(candidates(&root).is_empty());
        std::fs::remove_dir_all(&root).ok();
    }
}
