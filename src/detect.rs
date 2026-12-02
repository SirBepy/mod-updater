//! Finds launcher instances and decides which one the player is using, so nobody has to
//! type a path.

use crate::meta::{self, Meta};
use crate::{glob, modrinth, paths};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub launcher: &'static str,
    pub name: String,
    pub dir: PathBuf,
    pub meta: Meta,
}

impl Candidate {
    pub fn label(&self) -> String {
        format!("{}: {}", self.launcher, self.name)
    }

    /// One log line describing what is known about this folder.
    pub fn describe(&self) -> String {
        let or = |v: &Option<String>| v.clone().unwrap_or_else(|| "?".into());
        format!(
            "{} [{} {}, last played {}] {}",
            self.label(),
            or(&self.meta.loader),
            or(&self.meta.minecraft),
            self.meta.last_played.map(crate::timefmt::local_string).unwrap_or_else(|| "?".into()),
            self.dir.display()
        )
    }
}

/// The two user folders launchers install under.
#[derive(Debug, Clone)]
pub struct Roots {
    /// Normally `%APPDATA%`.
    pub appdata: PathBuf,
    /// Normally `%USERPROFILE%` (CurseForge lives here).
    pub home: PathBuf,
}

impl Roots {
    pub fn from_env() -> Roots {
        let var = |n: &str| std::env::var_os(n).map(PathBuf::from).unwrap_or_default();
        Roots { appdata: var("APPDATA"), home: var("USERPROFILE") }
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

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    norm(a) == norm(b)
}

/// Prism keeps game data in `minecraft` (older: `.minecraft`) inside the instance.
fn prism_game_dir(instance: &Path) -> Option<PathBuf> {
    [instance.join("minecraft"), instance.join(".minecraft")].into_iter().find(|p| p.is_dir())
}

/// Where Prism keeps instances: `InstanceDir` in its settings, relative to its own folder.
fn prism_instances(prism: &Path) -> PathBuf {
    let cfg = std::fs::read_to_string(prism.join("prismlauncher.cfg")).unwrap_or_default();
    cfg.lines()
        .find_map(|l| l.trim().strip_prefix("InstanceDir="))
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(|v| prism.join(v))
        .unwrap_or_else(|| prism.join("instances"))
}

fn add(out: &mut Vec<Candidate>, launcher: &'static str, name: String, dir: PathBuf, mut meta: Meta) {
    if out.iter().any(|c| same_path(&c.dir, &dir)) {
        return;
    }
    meta.last_played = meta.last_played.or_else(|| meta::log_time(&dir));
    out.push(Candidate { launcher, name, dir, meta });
}

/// Lists Modrinth App profiles (including a moved app directory), Prism Launcher and
/// CurseForge instances, and the official launcher's game folders.
pub fn candidates(roots: &Roots) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();

    let modrinth_home = roots.appdata.join("ModrinthApp");
    let db = modrinth_home.join("app.db");
    // After a move, anything left in the default folder is a dead copy: updating it would
    // look like success while the game never sees it.
    let moved = modrinth::custom_dir(&db).filter(|d| !same_path(d, &modrinth_home));
    let mut profiles = subdirs(&moved.as_deref().unwrap_or(&modrinth_home).join("profiles"));
    let mut known = modrinth::instances(&db);
    if profiles.is_empty() && moved.is_none() {
        // The folder name used by Modrinth App before it was renamed.
        let old = roots.appdata.join("com.modrinth.theseus");
        profiles = subdirs(&old.join("profiles"));
        known = modrinth::instances(&old.join("app.db"));
    }
    for p in profiles {
        let folder = name_of(&p);
        let meta = known
            .iter()
            .find(|i| i.folder.eq_ignore_ascii_case(&folder))
            .map(|i| Meta { minecraft: i.minecraft.clone(), loader: i.loader.clone(), last_played: i.last_played })
            .unwrap_or_default();
        add(&mut out, "Modrinth", folder, p, meta);
    }

    for inst in subdirs(&prism_instances(&roots.appdata.join("PrismLauncher"))) {
        if let Some(game) = prism_game_dir(&inst) {
            add(&mut out, "Prism", name_of(&inst), game, meta::prism(&inst));
        }
    }
    for p in subdirs(&roots.home.join("curseforge").join("minecraft").join("Instances")) {
        add(&mut out, "CurseForge", name_of(&p), p.clone(), meta::curseforge(&p));
    }

    let mc = roots.appdata.join(".minecraft");
    if mc.is_dir() {
        let profiles = meta::vanilla(&mc);
        for (dir, meta) in &profiles {
            if let Some(dir) = dir.as_ref().filter(|d| d.is_dir()) {
                add(&mut out, "Minecraft", name_of(dir), dir.clone(), meta.clone());
            }
        }
        let main = profiles.into_iter().find(|(d, _)| d.is_none()).map(|(_, m)| m).unwrap_or_default();
        add(&mut out, "Minecraft", ".minecraft".into(), mc, main);
    }
    out
}

/// Lowercase, with `-` and `_` read as spaces: Modrinth names folders like
/// `Claude-SMP-26.3` for a pack called "Claude SMP".
fn normalize(s: &str) -> String {
    s.trim().to_lowercase().replace(['-', '_'], " ")
}

/// Whether `dir` already holds the pack's mods: the exact jars the manifest installs, or
/// older ones its `remove` globs name. At least half of the pack has to be there, so one
/// shared library mod does not make an unrelated instance look like this pack.
pub fn has_pack_mods(dir: &Path, files: &[&str], remove: &[String]) -> bool {
    let is_mod = |p: &str| p.to_ascii_lowercase().starts_with("mods/");
    let jars: Vec<PathBuf> = files.iter().filter(|f| is_mod(f)).filter_map(|f| paths::join_inside(dir, f).ok()).collect();
    if jars.is_empty() {
        return false;
    }
    let present = jars.iter().filter(|p| p.is_file()).count();
    // Only a glob that also names one of the pack's own jars means "an older version of
    // it". Others ban conflicting mods, and finding one of those says nothing.
    let names_a_pack_jar = |r: &str| {
        r.rsplit_once('/').is_some_and(|(folder, pattern)| {
            files.iter().any(|f| {
                f.rsplit_once('/')
                    .is_some_and(|(dir, name)| dir.eq_ignore_ascii_case(folder) && glob::matches(pattern, name))
            })
        })
    };
    let old = remove
        .iter()
        .filter(|r| is_mod(r) && names_a_pack_jar(r))
        .filter(|r| {
            let hits = glob::expand(dir, std::slice::from_ref(*r)).unwrap_or_default();
            hits.iter().any(|h| !jars.iter().any(|j| same_path(j, h)))
        })
        .count();
    let score = present + old;
    score > 0 && score * 2 >= jars.len()
}

/// What the pack runs on.
#[derive(Debug, Clone, Copy)]
pub struct Target<'a> {
    pub loader: &'a str,
    pub minecraft: &'a str,
}

/// The instance to update: of those that can take the pack, the most recently played.
///
/// An instance can take it if it runs `target`, or already holds the pack's mods and nothing
/// the launcher records contradicts `target`: installing into another loader or Minecraft
/// version would swap its jar for one it cannot load. The name containing `hint` only counts
/// where the launcher says nothing about what the instance runs (or the pack does not say what
/// it needs). Instances already holding the mods are preferred over ones that merely could.
pub fn pick<'a>(
    cands: &'a [Candidate],
    hint: &str,
    target: Option<Target>,
    holds_pack: impl Fn(&Candidate) -> bool,
) -> Option<&'a Candidate> {
    let hint = normalize(hint);
    let named = |c: &Candidate| !hint.is_empty() && normalize(&c.name).contains(&hint);
    let runs = |c: &Candidate| match target {
        Some(t) => {
            c.meta.loader.as_deref().is_some_and(|l| l.eq_ignore_ascii_case(t.loader))
                && c.meta.minecraft.as_deref() == Some(t.minecraft)
        }
        None => false,
    };
    let contradicts = |c: &Candidate| {
        target.is_some_and(|t| {
            c.meta.loader.as_deref().is_some_and(|l| !l.eq_ignore_ascii_case(t.loader))
                || c.meta.minecraft.as_deref().is_some_and(|v| v != t.minecraft)
        })
    };
    let silent = |c: &Candidate| target.is_none() || (c.meta.loader.is_none() && c.meta.minecraft.is_none());
    cands
        .iter()
        .map(|c| (holds_pack(c), c))
        .filter(|(holds, c)| runs(c) || (*holds && !contradicts(c)) || (silent(c) && named(c)))
        .max_by_key(|(holds, c)| (*holds, c.meta.last_played, named(c), std::cmp::Reverse(c.name.len())))
        .map(|(_, c)| c)
}

/// The folder that lists instances next to this one, where a folder picker should open.
/// Prism's game folder sits one level inside the instance, and opening inside an instance
/// would make "use this folder" silently choose it.
pub fn instances_folder(c: &Candidate) -> Option<&Path> {
    let parent = c.dir.parent()?;
    if c.launcher == "Prism" {
        parent.parent()
    } else {
        Some(parent)
    }
}

/// Turns what a person is likely to select in a folder picker into the game folder: the
/// `mods` folder itself, or a Prism instance folder.
pub fn normalize_picked(dir: &Path) -> PathBuf {
    if name_of(dir).eq_ignore_ascii_case("mods") {
        if let Some(parent) = dir.parent() {
            return parent.to_path_buf();
        }
    }
    if dir.join("instance.cfg").is_file() {
        if let Some(game) = prism_game_dir(dir) {
            return game;
        }
    }
    dir.to_path_buf()
}

pub fn looks_like_game_dir(dir: &Path) -> bool {
    ["mods", "saves", "config", "resourcepacks", "logs"].iter().any(|d| dir.join(d).is_dir())
        || dir.join("options.txt").is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(tag: &str) -> Roots {
        let root = std::env::temp_dir().join(format!("mu-detect-{}-{tag} š", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let roots = Roots { appdata: root.join("AppData"), home: root.join("home") };
        std::fs::create_dir_all(&roots.appdata).unwrap();
        std::fs::create_dir_all(&roots.home).unwrap();
        roots
    }

    fn mk(base: &Path, rel: &str) {
        std::fs::create_dir_all(base.join(rel)).unwrap();
    }

    fn cleanup(r: &Roots) {
        std::fs::remove_dir_all(r.appdata.parent().unwrap()).ok();
    }

    const JAR: &str = "mods/classes-tree-1.1.0.jar";
    const TARGET: Target = Target { loader: "fabric", minecraft: "26.3" };

    fn holds(c: &Candidate) -> bool {
        has_pack_mods(&c.dir, &[JAR], &["mods/classes-tree-*.jar".to_string()])
    }

    fn picked(r: &Roots) -> Option<String> {
        pick(&candidates(r), "Claude SMP", Some(TARGET), holds).map(|c| c.name.clone())
    }

    /// A Modrinth database listing `(folder, minecraft, loader, last_played)`.
    fn modrinth_db(r: &Roots, rows: &[(&str, &str, &str, u64)]) {
        mk(&r.appdata, "ModrinthApp");
        let db = r.appdata.join("ModrinthApp/app.db");
        modrinth::exec_for_test(&db, "CREATE TABLE instances (path TEXT, name TEXT, applied_content_set_id TEXT, last_played INTEGER)");
        modrinth::exec_for_test(&db, "CREATE TABLE instance_content_sets (id TEXT, game_version TEXT, loader TEXT)");
        for (folder, mc, loader, last) in rows {
            mk(&r.appdata, &format!("ModrinthApp/profiles/{folder}/mods"));
            modrinth::exec_for_test(&db, &format!("INSERT INTO instances VALUES ('{folder}', '{folder}', '{folder}', {last})"));
            modrinth::exec_for_test(&db, &format!("INSERT INTO instance_content_sets VALUES ('{folder}', '{mc}', '{loader}')"));
        }
    }

    fn put_jar(r: &Roots, folder: &str, name: &str) {
        std::fs::write(r.appdata.join("ModrinthApp/profiles").join(folder).join("mods").join(name), b"x").unwrap();
    }

    #[test]
    fn finds_all_launchers() {
        let r = tree("all");
        mk(&r.appdata, "ModrinthApp/profiles/Claude SMP/mods");
        mk(&r.appdata, "PrismLauncher/instances/My Prism Pack/minecraft/mods");
        mk(&r.home, "curseforge/minecraft/Instances/Curse Pack/mods");
        mk(&r.appdata, ".minecraft");
        let c = candidates(&r);
        let labels: Vec<String> = c.iter().map(|x| x.label()).collect();
        assert_eq!(
            labels,
            ["Modrinth: Claude SMP", "Prism: My Prism Pack", "CurseForge: Curse Pack", "Minecraft: .minecraft"]
        );
        assert!(c[1].dir.ends_with("minecraft"));
        cleanup(&r);
    }

    #[test]
    fn follows_moved_launcher_folders() {
        let r = tree("moved");
        let moved = r.home.join("D drive/Modrinth");
        mk(&moved, "profiles/Moved Profile");
        mk(&r.appdata, "ModrinthApp/profiles/Dead copy");
        mk(&r.appdata, "com.modrinth.theseus/profiles/Ancient");
        let db = r.appdata.join("ModrinthApp/app.db");
        modrinth::exec_for_test(&db, "CREATE TABLE settings (custom_dir TEXT)");
        modrinth::exec_for_test(&db, &format!("INSERT INTO settings VALUES ('{}')", moved.to_string_lossy()));
        let prism = r.home.join("prism-instances");
        mk(&prism, "Elsewhere/.minecraft");
        mk(&r.appdata, "PrismLauncher");
        std::fs::write(
            r.appdata.join("PrismLauncher/prismlauncher.cfg"),
            format!("[General]\nInstanceDir={}\n", prism.to_string_lossy().replace('\\', "/")),
        )
        .unwrap();
        let found = candidates(&r);
        let labels: Vec<String> = found.iter().map(|x| x.label()).collect();
        assert_eq!(labels, ["Modrinth: Moved Profile", "Prism: Elsewhere"]);
        assert_eq!(instances_folder(&found[0]), Some(moved.join("profiles").as_path()));
        assert_eq!(instances_folder(&found[1]), found[1].dir.parent().unwrap().parent());
        // The moved drive is unplugged: no falling back to the leftovers.
        std::fs::remove_dir_all(&moved).unwrap();
        assert_eq!(candidates(&r).len(), 1);
        cleanup(&r);
    }

    #[test]
    fn most_recently_played_fabric_instance_wins_whatever_its_name() {
        let r = tree("recent");
        modrinth_db(
            &r,
            &[
                ("Old Fabric", "26.3", "fabric", 100),
                ("Friends Pack", "26.3", "fabric", 300),
                ("Newest but old MC", "1.21", "fabric", 900),
                ("Newest but forge", "26.3", "forge", 900),
                ("Claude SMP 1.21", "1.21", "fabric", 950),
            ],
        );
        assert_eq!(picked(&r), Some("Friends Pack".into()));
        cleanup(&r);
    }

    #[test]
    fn an_instance_already_holding_the_mod_is_preferred() {
        let r = tree("holds");
        modrinth_db(&r, &[("Has it", "26.3", "fabric", 100), ("Played last", "26.3", "fabric", 300)]);
        put_jar(&r, "Has it", "classes-tree-1.0.0.jar");
        assert_eq!(picked(&r), Some("Has it".into()));
        put_jar(&r, "Played last", "classes-tree-1.1.0.jar");
        assert_eq!(picked(&r), Some("Played last".into()), "two hold it: the one played last");
        cleanup(&r);
    }

    #[test]
    fn holding_the_mod_does_not_override_another_version_or_loader() {
        let r = tree("stale");
        modrinth_db(
            &r,
            &[("Old version", "1.21", "fabric", 900), ("Forge", "26.3", "forge", 950), ("Playing", "26.3", "fabric", 300)],
        );
        put_jar(&r, "Old version", "classes-tree-1.0.0.jar");
        put_jar(&r, "Forge", "classes-tree-1.1.0.jar");
        assert_eq!(picked(&r), Some("Playing".into()));
        std::fs::remove_dir_all(r.appdata.join("ModrinthApp/profiles/Playing")).unwrap();
        assert_eq!(picked(&r), None, "only mismatched instances hold it: ask, do not guess");
        cleanup(&r);
    }

    #[test]
    fn nothing_fitting_means_no_guess() {
        let r = tree("none");
        modrinth_db(&r, &[("Claude SMP old", "1.21", "fabric", 100), ("Vanilla", "26.3", "vanilla", 200)]);
        assert_eq!(picked(&r), None);
        cleanup(&r);
    }

    #[test]
    fn without_launcher_data_name_and_latest_log_decide() {
        let r = tree("log");
        mk(&r.appdata, "ModrinthApp/profiles/Claude SMP a/logs");
        mk(&r.appdata, "ModrinthApp/profiles/Claude SMP b/logs");
        mk(&r.appdata, "ModrinthApp/profiles/Unrelated/logs");
        let log = |p: &str, secs: u64| {
            let f = std::fs::File::create(r.appdata.join("ModrinthApp/profiles").join(p).join("logs/latest.log")).unwrap();
            f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)).unwrap();
        };
        log("Claude SMP a", 5_000);
        log("Claude SMP b", 9_000);
        log("Unrelated", 99_000);
        assert_eq!(picked(&r), Some("Claude SMP b".into()));
        log("Claude SMP a", 10_000);
        assert_eq!(picked(&r), Some("Claude SMP a".into()));
        cleanup(&r);
    }

    #[test]
    fn official_launcher_folder_counts_when_it_runs_fabric() {
        let r = tree("official");
        mk(&r.appdata, ".minecraft/mods");
        assert_eq!(picked(&r), None, "plain .minecraft is not guessed");
        std::fs::write(
            r.appdata.join(".minecraft/launcher_profiles.json"),
            r#"{"profiles":{"a":{"lastVersionId":"fabric-loader-0.19.5-26.3","lastUsed":"2026-11-01T00:00:00Z"}}}"#,
        )
        .unwrap();
        assert_eq!(picked(&r), Some(".minecraft".into()));
        cleanup(&r);
    }

    #[test]
    fn one_shared_mod_is_not_the_pack() {
        let r = tree("half");
        let dir = r.appdata.join("x");
        mk(&dir, "mods");
        std::fs::write(dir.join("mods/sodium.jar"), b"x").unwrap();
        assert!(!has_pack_mods(&dir, &["mods/sodium.jar", "mods/a.jar", "mods/b.jar"], &[]));
        std::fs::write(dir.join("mods/a.jar"), b"x").unwrap();
        assert!(has_pack_mods(&dir, &["mods/sodium.jar", "mods/a.jar", "mods/b.jar"], &[]));
        assert!(!has_pack_mods(&dir, &["config/a.json"], &[]));
        // A glob that only bans a conflicting mod is no sign of the pack.
        std::fs::write(dir.join("mods/optifine-1.8.jar"), b"x").unwrap();
        assert!(!has_pack_mods(&dir, &["mods/c-2.jar", "mods/d.jar"], &["mods/optifine*.jar".to_string()]));
        cleanup(&r);
    }

    #[test]
    fn picked_folders_are_corrected() {
        let r = tree("picked");
        mk(&r.appdata, "pack/mods");
        mk(&r.appdata, "inst/.minecraft");
        std::fs::write(r.appdata.join("inst/instance.cfg"), b"").unwrap();
        mk(&r.appdata, "random/photos");
        assert_eq!(normalize_picked(&r.appdata.join("pack/mods")), r.appdata.join("pack"));
        assert_eq!(normalize_picked(&r.appdata.join("pack")), r.appdata.join("pack"));
        assert_eq!(normalize_picked(&r.appdata.join("inst")), r.appdata.join("inst").join(".minecraft"));
        assert!(looks_like_game_dir(&r.appdata.join("pack")));
        assert!(!looks_like_game_dir(&r.appdata.join("random")));
        cleanup(&r);
    }

    #[test]
    fn empty_roots_have_no_candidates() {
        let r = tree("empty");
        assert!(candidates(&r).is_empty());
        cleanup(&r);
    }
}
