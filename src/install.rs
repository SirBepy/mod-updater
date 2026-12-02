//! The update itself: fetch manifest, decide what differs, download + verify into a staging
//! folder, then swap into place as one transaction (all or nothing).

use crate::config::{AppPaths, Config, DEFAULT_HINT, DEFAULT_LOADER, DEFAULT_MINECRAFT};
use crate::detect::{self, Candidate, Roots};
use crate::manifest::{self, FileEntry, Manifest};
use crate::state::{self, State};
use crate::{glob, http, log, paths, sha, timefmt, version, Policy, MAX_MANIFEST_BYTES};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    UpToDate { name: String, version: String },
    Updated { name: String, version: String, rollback: bool, changed: usize },
    /// A file was in use (game running). Nothing was changed; the next check retries.
    Pending { name: String, version: String, reason: String },
    /// The user has to choose the game folder. Nothing was changed.
    NeedGameDir(NoGameDir),
}

#[derive(Debug, Clone, PartialEq)]
pub struct NoGameDir {
    pub reason: String,
    /// Every launcher folder found.
    pub found: Vec<Candidate>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GameDir {
    pub dir: PathBuf,
    /// For the menu, e.g. `Modrinth: Claude-SMP-26.3 (auto)`.
    pub label: String,
}

pub fn policy_of(cfg: &Config) -> Policy {
    Policy { allow_loopback_http: cfg.allow_insecure_loopback }
}

/// What the pack runs on: as the manifest says, or the known values for the default pack.
fn target_of(m: &Manifest) -> Option<detect::Target<'_>> {
    let default = m.name.eq_ignore_ascii_case(DEFAULT_HINT);
    Some(detect::Target {
        loader: m.loader.as_deref().or(default.then_some(DEFAULT_LOADER))?,
        minecraft: m.minecraft.as_deref().or(default.then_some(DEFAULT_MINECRAFT))?,
    })
}

/// The folder set in the config, else (config `game_dir` empty) the most recently played
/// instance that can take the pack. Nothing is written back to the config, so the choice
/// keeps following what the player uses.
pub fn resolve_game_dir(cfg: &Config, roots: &Roots, m: &Manifest) -> Result<GameDir, NoGameDir> {
    let configured = cfg.game_dir.trim();
    if !configured.is_empty() {
        let dir = PathBuf::from(configured);
        if dir.is_dir() {
            let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            return Ok(GameDir { dir, label: format!("{name} (chosen by you)") });
        }
        return Err(NoGameDir {
            reason: format!("game folder not found: {configured}. Choose the folder again."),
            found: detect::candidates(roots),
        });
    }
    let found = detect::candidates(roots);
    let hint = match cfg.instance_hint.trim() {
        "" => m.name.as_str(),
        h => h,
    };
    let files: Vec<&str> = m.files.iter().map(|f| f.path.as_str()).collect();
    let target = target_of(m);
    if let Some(c) = detect::pick(&found, hint, target, |c| detect::has_pack_mods(&c.dir, &files, &m.remove)) {
        return Ok(GameDir { dir: c.dir.clone(), label: format!("{} (auto)", c.label()) });
    }
    let needs = target.map(|t| format!(" (it needs {} {})", t.loader, t.minecraft)).unwrap_or_default();
    let reason = if found.is_empty() {
        "No Minecraft folder found (looked for Modrinth App, Prism, CurseForge and .minecraft). \
         Choose the folder that contains mods."
            .to_string()
    } else {
        format!("None of the {} Minecraft folders found fits the {} mods{needs}. Choose the folder you play.", found.len(), m.name)
    };
    Err(NoGameDir { reason, found })
}

/// One full check: download manifest, install what is missing or outdated, persist state.
pub fn run_check(cfg: &Config, app: &AppPaths) -> Result<Outcome, String> {
    run_check_in(cfg, app, &Roots::from_env())
}

/// `run_check` with the user folders given explicitly (tests use throwaway ones).
pub fn run_check_in(cfg: &Config, app: &AppPaths, roots: &Roots) -> Result<Outcome, String> {
    let policy = policy_of(cfg);
    let bytes = http::get_bytes(&cfg.manifest_url, &policy, MAX_MANIFEST_BYTES)
        .map_err(|e| format!("could not download manifest: {e} [{}]", cfg.manifest_url))?;
    let m = manifest::parse(&bytes, &policy).map_err(|e| {
        if bytes.trim_ascii_start().starts_with(b"<") {
            format!("got a web page instead of the manifest: a Wi-Fi login page, proxy or antivirus block page does this ({e})")
        } else {
            e
        }
    })?;
    let game = match resolve_game_dir(cfg, roots, &m) {
        Ok(g) => g,
        Err(need) => {
            for c in &need.found {
                log::write(&app.log, &format!("seen: {}", c.describe()));
            }
            return Ok(Outcome::NeedGameDir(need));
        }
    };
    log::write(&app.log, &format!("game folder: {} = {}", game.label, game.dir.display()));
    let mut st = state::load(&app.state);
    let target = game.dir.to_string_lossy().into_owned();
    if st.target_dir.as_ref().is_some_and(|old| old != &target) {
        // Versions are per folder: what another folder had says nothing about this one.
        st.installed_version = None;
        st.pending_version = None;
    }
    st.target_dir = Some(target);
    st.target_label = Some(game.label);
    let result = apply(&m, &game.dir, &mut st, &policy);
    st.last_check = Some(timefmt::now_unix());
    if let Err(e) = state::save(&app.state, &st) {
        log::write(&app.log, &format!("could not save state: {e}"));
    }
    result
}

fn is_locked(e: &std::io::Error) -> bool {
    // ERROR_ACCESS_DENIED (5) / ERROR_SHARING_VIOLATION (32) / ERROR_LOCK_VIOLATION (33)
    matches!(e.raw_os_error(), Some(5) | Some(32) | Some(33))
}

/// What a player can do about a file error, put ahead of the raw OS text.
fn io_hint(e: &std::io::Error) -> &'static str {
    match e.raw_os_error() {
        Some(2) => "the downloaded file disappeared, usually antivirus removing it",
        Some(5) => "Windows refused access: allow mod-updater.exe in antivirus or Controlled folder access",
        Some(112) => "the disk is full",
        _ => "file error",
    }
}

/// A file sitting where a folder is needed (e.g. a file called `mods`).
fn blocking_file(game_dir: &Path, dest: &Path) -> Option<PathBuf> {
    dest.ancestors().skip(1).take_while(|a| *a != game_dir).find(|a| a.is_file()).map(Path::to_path_buf)
}

fn file_matches(dest: &Path, f: &FileEntry) -> bool {
    match std::fs::metadata(dest) {
        Ok(md) if md.is_file() && md.len() == f.size => {
            sha::hash_file(dest).map(|h| sha::same(&h, &f.sha256)).unwrap_or(false)
        }
        _ => false,
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

fn download_verified(f: &FileEntry, dest: &Path, policy: &Policy) -> Result<(), String> {
    use std::io::Write;
    let mut out = std::fs::File::create(dest).map_err(|e| format!("cannot create temp file: {e}"))?;
    let mut hasher = sha::Hasher::new();
    let mut got: u64 = 0;
    // The manifest's declared size is the hard cap: a server cannot make us read more.
    let res = http::fetch(&f.url, policy, f.size, &mut |chunk| {
        got += chunk.len() as u64;
        hasher.update(chunk);
        out.write_all(chunk).map_err(|e| format!("cannot write temp file: {}: {e}", io_hint(&e)))
    });
    drop(out);
    const RETRY: &str = "Try again in 10 minutes; if it repeats, antivirus or a proxy is changing downloads.";
    let verdict = res.map_err(|e| format!("could not download {}: {e}", f.path)).and_then(|_| {
        if got != f.size {
            Err(format!("size mismatch for {}: expected {} bytes, got {got}. {RETRY}", f.path, f.size))
        } else if !sha::same(&hasher.finish(), &f.sha256) {
            Err(format!("sha256 mismatch for {}: refusing to install. {RETRY}", f.path))
        } else {
            Ok(())
        }
    });
    if verdict.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    verdict
}

fn restore(moved: &[(PathBuf, PathBuf)]) {
    for (orig, backup) in moved.iter().rev() {
        let _ = std::fs::rename(backup, orig);
    }
}

/// Brings `game_dir` in line with the manifest. State is only advanced on success.
pub fn apply(m: &Manifest, game_dir: &Path, st: &mut State, policy: &Policy) -> Result<Outcome, String> {
    if !game_dir.is_dir() {
        return Err(format!("game folder not found: {}", game_dir.display()));
    }
    let work = game_dir.join(".modupdater");
    let _ = std::fs::remove_dir_all(&work); // leftovers from an interrupted run

    let mut to_install: Vec<(&FileEntry, PathBuf)> = Vec::new();
    let mut wanted: Vec<PathBuf> = Vec::new();
    for f in &m.files {
        let dest = paths::join_inside(game_dir, &f.path)?;
        if let Some(file) = blocking_file(game_dir, &dest) {
            return Err(format!("{} is a file, but a folder is needed there. Rename or delete it.", file.display()));
        }
        wanted.push(dest.clone());
        if !file_matches(&dest, f) {
            to_install.push((f, dest));
        }
    }
    // A remove glob must never delete a file the manifest itself installs.
    let removals: Vec<PathBuf> = glob::expand(game_dir, &m.remove)?
        .into_iter()
        .filter(|p| !wanted.iter().any(|w| same_path(w, p)))
        .collect();

    let prev_version = st.installed_version.clone();
    if to_install.is_empty() && removals.is_empty() {
        st.installed_name = Some(m.name.clone());
        st.installed_version = Some(m.version.clone());
        st.pending_version = None;
        return Ok(Outcome::UpToDate { name: m.name.clone(), version: m.version.clone() });
    }

    let cleanup = || {
        let _ = std::fs::remove_dir_all(&work);
    };
    let pending = |st: &mut State, path: &Path, e: &std::io::Error| -> Outcome {
        st.pending_version = Some(m.version.clone());
        let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Outcome::Pending {
            name: m.name.clone(),
            version: m.version.clone(),
            reason: format!(
                "{file} is in use: close the game and check again. If the game is already closed, \
                 antivirus or folder permissions are blocking it ({e})"
            ),
        }
    };

    // 1. Download and verify everything into staging. Nothing live is touched yet.
    let stage = work.join("stage");
    std::fs::create_dir_all(&stage)
        .map_err(|e| format!("cannot write in {}: {} ({e})", game_dir.display(), io_hint(&e)))?;
    for (i, (f, _)) in to_install.iter().enumerate() {
        if let Err(e) = download_verified(f, &stage.join(format!("{i}.part")), policy) {
            cleanup();
            return Err(e);
        }
    }

    // 2. Move everything that goes away (removals + files being replaced) into a backup
    //    folder. A locked file fails here, before anything new is placed, so we never end
    //    up with the old and new version of a mod side by side.
    let backup = work.join("backup");
    std::fs::create_dir_all(&backup).map_err(|e| format!("cannot create backup folder: {e}"))?;
    let victims: Vec<PathBuf> = removals
        .iter()
        .cloned()
        .chain(to_install.iter().filter(|(_, d)| d.exists()).map(|(_, d)| d.clone()))
        .collect();
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (n, victim) in victims.into_iter().enumerate() {
        let b = backup.join(format!("{n}.bak"));
        match std::fs::rename(&victim, &b) {
            Ok(()) => moved.push((victim, b)),
            Err(e) => {
                restore(&moved);
                cleanup();
                return if is_locked(&e) {
                    Ok(pending(st, &victim, &e))
                } else {
                    Err(format!("cannot replace {}: {} ({e})", victim.display(), io_hint(&e)))
                };
            }
        }
    }

    // 3. Place the verified files.
    let mut placed: Vec<PathBuf> = Vec::new();
    for (i, (_, dest)) in to_install.iter().enumerate() {
        let step = (|| -> Result<(), std::io::Error> {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::rename(stage.join(format!("{i}.part")), dest)
        })();
        if let Err(e) = step {
            for p in &placed {
                let _ = std::fs::remove_file(p);
            }
            restore(&moved);
            cleanup();
            return if is_locked(&e) {
                Ok(pending(st, dest, &e))
            } else {
                Err(format!("cannot install {}: {} ({e})", dest.display(), io_hint(&e)))
            };
        }
        placed.push(dest.clone());
    }

    cleanup();
    let rollback = prev_version
        .as_deref()
        .map(|p| version::compare(&m.version, p) == std::cmp::Ordering::Less)
        .unwrap_or(false);
    st.installed_name = Some(m.name.clone());
    st.installed_version = Some(m.version.clone());
    st.last_updated = Some(timefmt::now_unix());
    st.pending_version = None;
    Ok(Outcome::Updated {
        name: m.name.clone(),
        version: m.version.clone(),
        rollback,
        changed: to_install.len() + removals.len(),
    })
}
