//! The update itself: fetch manifest, decide what differs, download + verify into a staging
//! folder, then swap into place as one transaction (all or nothing).

use crate::config::{AppPaths, Config};
use crate::manifest::{self, FileEntry, Manifest};
use crate::state::{self, State};
use crate::{detect, glob, http, log, paths, sha, timefmt, version, Policy, MAX_MANIFEST_BYTES};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    UpToDate { name: String, version: String },
    Updated { name: String, version: String, rollback: bool, changed: usize },
    /// A file was in use (game running). Nothing was changed; the next check retries.
    Pending { name: String, version: String, reason: String },
}

pub fn policy_of(cfg: &Config) -> Policy {
    Policy { allow_loopback_http: cfg.allow_insecure_loopback }
}

/// Game folder from config, else autodetected from the instance hint (or manifest name).
pub fn resolve_game_dir(cfg: &Config, appdata: &Path, manifest_name: Option<&str>) -> Result<PathBuf, String> {
    if !cfg.game_dir.trim().is_empty() {
        return Ok(PathBuf::from(cfg.game_dir.trim()));
    }
    let cands = detect::candidates(appdata);
    let hint = if cfg.instance_hint.trim().is_empty() {
        manifest_name.unwrap_or("")
    } else {
        cfg.instance_hint.trim()
    };
    detect::pick(&cands, hint).map(|c| c.dir.clone()).ok_or_else(|| {
        format!(
            "No game folder found for \"{hint}\". Open Settings and set game_dir (or pick one under Game folder)."
        )
    })
}

pub fn appdata_dir() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default()
}

/// One full check: download manifest, install what is missing or outdated, persist state.
pub fn run_check(cfg: &Config, app: &AppPaths) -> Result<Outcome, String> {
    let policy = policy_of(cfg);
    let bytes = http::get_bytes(&cfg.manifest_url, &policy, MAX_MANIFEST_BYTES)
        .map_err(|e| format!("could not download manifest: {e}"))?;
    let m = manifest::parse(&bytes, &policy)?;
    let game_dir = resolve_game_dir(cfg, &appdata_dir(), Some(&m.name))?;
    let mut st = state::load(&app.state);
    let result = apply(&m, &game_dir, &mut st, &policy);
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
        out.write_all(chunk).map_err(|e| format!("cannot write temp file: {e}"))
    });
    drop(out);
    let verdict = res.and_then(|_| {
        if got != f.size {
            Err(format!("size mismatch for {}: expected {} bytes, got {got}", f.path, f.size))
        } else if !sha::same(&hasher.finish(), &f.sha256) {
            Err(format!("sha256 mismatch for {}: refusing to install", f.path))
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
    let pending = |st: &mut State, e: &std::io::Error| -> Outcome {
        st.pending_version = Some(m.version.clone());
        Outcome::Pending {
            name: m.name.clone(),
            version: m.version.clone(),
            reason: format!("a file is in use, close the game and check again ({e})"),
        }
    };

    // 1. Download and verify everything into staging. Nothing live is touched yet.
    let stage = work.join("stage");
    std::fs::create_dir_all(&stage).map_err(|e| format!("cannot create staging folder: {e}"))?;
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
                    Ok(pending(st, &e))
                } else {
                    Err(format!("cannot replace {}: {e}", victim.display()))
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
                Ok(pending(st, &e))
            } else {
                Err(format!("cannot install {}: {e}", dest.display()))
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
