//! Runs the real install pipeline (WinHTTP client, staging, atomic swap) against an HTTP
//! server on 127.0.0.1 serving generated manifests, into throwaway game folders.

use mod_updater::config::{self, AppPaths, Config};
use mod_updater::detect::Roots;
use mod_updater::install::{apply, run_check, run_check_in, Outcome};
use mod_updater::manifest;
use mod_updater::sha::hash_bytes;
use mod_updater::state::{self, State};
use mod_updater::Policy;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

enum Route {
    Body(Vec<u8>),
    Redirect(String),
}

struct Server {
    base: String,
    routes: Arc<Mutex<HashMap<String, Route>>>,
}

impl Server {
    fn start() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let routes: Arc<Mutex<HashMap<String, Route>>> = Arc::new(Mutex::new(HashMap::new()));
        let r2 = routes.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let routes = r2.clone();
                std::thread::spawn(move || serve(conn, routes));
            }
        });
        Server { base, routes }
    }
    fn put(&self, path: &str, body: &[u8]) {
        self.routes.lock().unwrap().insert(path.into(), Route::Body(body.to_vec()));
    }
    fn redirect(&self, path: &str, to: &str) {
        self.routes.lock().unwrap().insert(path.into(), Route::Redirect(to.into()));
    }
    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }
}

fn serve(mut conn: TcpStream, routes: Arc<Mutex<HashMap<String, Route>>>) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        match conn.read(&mut tmp) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
    }
    let line = String::from_utf8_lossy(&buf);
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
    let reply: Vec<u8> = match routes.lock().unwrap().get(&path) {
        Some(Route::Body(b)) => {
            let mut r = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                b.len()
            )
            .into_bytes();
            r.extend_from_slice(b);
            r
        }
        Some(Route::Redirect(to)) => {
            format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .into_bytes()
        }
        None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
    };
    let _ = conn.write_all(&reply);
}

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let d = std::env::temp_dir().join(format!("mu-it-{}-{tag}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn loose() -> Policy {
    Policy { allow_loopback_http: true }
}

/// Publishes `files` (path, bytes) on the server and returns the manifest JSON text.
fn publish(srv: &Server, version: &str, files: &[(&str, &[u8])], remove: &[&str]) -> String {
    let mut entries = Vec::new();
    for (path, bytes) in files {
        let url_path = format!("/dl/{version}/{}", path.replace('/', "_"));
        srv.put(&url_path, bytes);
        entries.push(format!(
            r#"{{"path":"{path}","url":"{}","sha256":"{}","size":{}}}"#,
            srv.url(&url_path),
            hash_bytes(bytes),
            bytes.len()
        ));
    }
    let remove: Vec<String> = remove.iter().map(|r| format!("\"{r}\"")).collect();
    format!(
        r#"{{"schema":1,"name":"Test Pack","version":"{version}","files":[{}],"remove":[{}]}}"#,
        entries.join(","),
        remove.join(",")
    )
}

fn run(manifest_json: &str, game: &Path, st: &mut State) -> Result<Outcome, String> {
    let m = manifest::parse(manifest_json.as_bytes(), &loose())?;
    apply(&m, game, st, &loose())
}

fn read(game: &Path, rel: &str) -> Vec<u8> {
    std::fs::read(game.join(rel)).unwrap()
}

fn leftovers(game: &Path) -> bool {
    game.join(".modupdater").exists()
}

#[test]
fn fresh_install_then_up_to_date_then_restores_deleted_mod() {
    let srv = Server::start();
    let game = temp_dir("fresh");
    let mut st = State::default();
    let man = publish(
        &srv,
        "1.0.0",
        &[("mods/a-1.0.jar", b"AAAA jar bytes"), ("config/a.json", b"{\"x\":1}")],
        &[],
    );

    let out = run(&man, &game, &mut st).unwrap();
    assert!(matches!(&out, Outcome::Updated { version, changed: 2, rollback: false, .. } if version == "1.0.0"), "{out:?}");
    assert_eq!(read(&game, "mods/a-1.0.jar"), b"AAAA jar bytes");
    assert_eq!(read(&game, "config/a.json"), b"{\"x\":1}");
    assert_eq!(st.installed_version.as_deref(), Some("1.0.0"));
    assert!(st.last_updated.is_some());
    assert!(!leftovers(&game));

    let out = run(&man, &game, &mut st).unwrap();
    assert!(matches!(out, Outcome::UpToDate { .. }), "{out:?}");

    std::fs::remove_file(game.join("mods/a-1.0.jar")).unwrap();
    let out = run(&man, &game, &mut st).unwrap();
    assert!(matches!(out, Outcome::Updated { changed: 1, .. }), "{out:?}");
    assert_eq!(read(&game, "mods/a-1.0.jar"), b"AAAA jar bytes");

    // A corrupted file (same size, different bytes) is detected by hash and replaced.
    std::fs::write(game.join("mods/a-1.0.jar"), b"XXXX jar bytes").unwrap();
    let out = run(&man, &game, &mut st).unwrap();
    assert!(matches!(out, Outcome::Updated { changed: 1, .. }), "{out:?}");
    assert_eq!(read(&game, "mods/a-1.0.jar"), b"AAAA jar bytes");
}

#[test]
fn upgrade_removes_old_jar_and_keeps_unrelated_files() {
    let srv = Server::start();
    let game = temp_dir("upgrade");
    let mut st = State::default();
    std::fs::create_dir_all(game.join("mods")).unwrap();
    std::fs::write(game.join("mods/classes-tree-1.0.0.jar"), b"old").unwrap();
    std::fs::write(game.join("mods/classes-tree-0.9.jar"), b"older").unwrap();
    std::fs::write(game.join("mods/fabric-api.jar"), b"user's own mod").unwrap();
    std::fs::write(game.join("mods/readme.txt"), b"not a jar").unwrap();

    let man = publish(
        &srv,
        "1.9.8",
        &[("mods/classes-tree-1.1.0.jar", b"new jar")],
        &["mods/classes-tree-*.jar"],
    );
    let out = run(&man, &game, &mut st).unwrap();
    assert!(matches!(out, Outcome::Updated { changed: 3, .. }), "{out:?}");
    assert!(!game.join("mods/classes-tree-1.0.0.jar").exists());
    assert!(!game.join("mods/classes-tree-0.9.jar").exists());
    assert_eq!(read(&game, "mods/classes-tree-1.1.0.jar"), b"new jar", "the glob must not delete the file being installed");
    assert_eq!(read(&game, "mods/fabric-api.jar"), b"user's own mod");
    assert_eq!(read(&game, "mods/readme.txt"), b"not a jar");
    assert!(!leftovers(&game));

    // Idempotent: the same manifest again changes nothing.
    assert!(matches!(run(&man, &game, &mut st).unwrap(), Outcome::UpToDate { .. }));
}

#[test]
fn replacing_a_changed_file_in_place() {
    let srv = Server::start();
    let game = temp_dir("replace");
    let mut st = State::default();
    let v1 = publish(&srv, "1.0.0", &[("mods/x.jar", b"version one")], &[]);
    run(&v1, &game, &mut st).unwrap();
    let v2 = publish(&srv, "1.0.1", &[("mods/x.jar", b"version two!")], &[]);
    let out = run(&v2, &game, &mut st).unwrap();
    assert!(matches!(out, Outcome::Updated { changed: 1, rollback: false, .. }), "{out:?}");
    assert_eq!(read(&game, "mods/x.jar"), b"version two!");
    // Going back to an older manifest is allowed and flagged as a rollback.
    let out = run(&v1, &game, &mut st).unwrap();
    assert!(matches!(out, Outcome::Updated { rollback: true, .. }), "{out:?}");
    assert_eq!(read(&game, "mods/x.jar"), b"version one");
}

#[test]
fn tampered_download_is_rejected_and_old_file_survives() {
    let srv = Server::start();
    let game = temp_dir("tamper");
    let mut st = State::default();
    std::fs::create_dir_all(game.join("mods")).unwrap();
    std::fs::write(game.join("mods/old-1.0.jar"), b"old content").unwrap();

    let good = b"expected content";
    let man = publish(&srv, "2.0.0", &[("mods/new-2.0.jar", good)], &["mods/old-*.jar"]);
    // Server now serves different bytes of the SAME length under the declared URL.
    let url_path = "/dl/2.0.0/mods_new-2.0.jar";
    srv.put(url_path, b"EVIL!!! content!");
    let err = run(&man, &game, &mut st).unwrap_err();
    assert!(err.contains("mismatch"), "{err}");
    assert!(!game.join("mods/new-2.0.jar").exists());
    assert_eq!(read(&game, "mods/old-1.0.jar"), b"old content", "old jar must stay when the new one is rejected");
    assert!(!leftovers(&game));
    assert!(st.installed_version.is_none());
}

#[test]
fn wrong_size_and_oversized_downloads_are_rejected() {
    let srv = Server::start();
    let game = temp_dir("size");
    let mut st = State::default();
    let man = publish(&srv, "1.0.0", &[("mods/a.jar", b"0123456789")], &[]);

    srv.put("/dl/1.0.0/mods_a.jar", b"0123"); // shorter than declared
    let err = run(&man, &game, &mut st).unwrap_err();
    assert!(err.contains("size mismatch"), "{err}");

    srv.put("/dl/1.0.0/mods_a.jar", &vec![b'z'; 5000]); // far larger than declared
    let err = run(&man, &game, &mut st).unwrap_err();
    assert!(err.contains("limit") || err.contains("exceeded"), "{err}");
    assert!(!game.join("mods/a.jar").exists());
    assert!(!leftovers(&game));
}

#[test]
fn locked_jar_keeps_old_version_reports_pending_then_succeeds_after_unlock() {
    let srv = Server::start();
    let game = temp_dir("locked");
    let mut st = State::default();
    std::fs::create_dir_all(game.join("mods")).unwrap();
    std::fs::write(game.join("mods/pack-1.0.jar"), b"running version").unwrap();
    std::fs::write(game.join("mods/other-1.0.jar"), b"other old").unwrap();

    let man = publish(
        &srv,
        "1.1.0",
        &[("mods/pack-1.1.jar", b"new version"), ("mods/other-1.1.jar", b"other new")],
        &["mods/pack-*.jar", "mods/other-1.0.jar"],
    );

    // share_mode(0) = exclusive, like a process that has the jar open without delete sharing.
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(game.join("mods/pack-1.0.jar"))
        .unwrap();
    let out = run(&man, &game, &mut st).unwrap();
    assert!(matches!(out, Outcome::Pending { .. }), "{out:?}");
    assert_eq!(st.pending_version.as_deref(), Some("1.1.0"));
    assert!(st.installed_version.is_none(), "version must not advance while pending");
    // Nothing half-applied: old files intact, no new files, no duplicates.
    assert!(game.join("mods/pack-1.0.jar").exists());
    assert_eq!(read(&game, "mods/other-1.0.jar"), b"other old");
    assert!(!game.join("mods/pack-1.1.jar").exists());
    assert!(!game.join("mods/other-1.1.jar").exists());
    assert!(!leftovers(&game));

    drop(lock);
    let out = run(&man, &game, &mut st).unwrap();
    assert!(matches!(out, Outcome::Updated { .. }), "{out:?}");
    assert!(st.pending_version.is_none());
    assert!(!game.join("mods/pack-1.0.jar").exists());
    assert!(!game.join("mods/other-1.0.jar").exists());
    assert_eq!(read(&game, "mods/pack-1.1.jar"), b"new version");
}

#[test]
fn redirects_are_followed_but_capped() {
    let srv = Server::start();
    srv.put("/final", b"{}");
    srv.redirect("/hop", &srv.url("/final"));
    let got = mod_updater::http::get_bytes(&srv.url("/hop"), &loose(), 1024).unwrap();
    assert_eq!(got, b"{}");

    srv.redirect("/loop", &srv.url("/loop"));
    let err = mod_updater::http::get_bytes(&srv.url("/loop"), &loose(), 1024).unwrap_err();
    assert!(err.contains("WinHTTP error"), "{err}");

    let err = mod_updater::http::get_bytes(&srv.url("/missing"), &loose(), 1024).unwrap_err();
    assert!(err.contains("404"), "{err}");
}

#[test]
fn plain_http_refused_without_opt_in_and_never_touches_network() {
    let srv = Server::start();
    srv.put("/m.json", b"{}");
    let err = mod_updater::http::get_bytes(&srv.url("/m.json"), &Policy::default(), 1024).unwrap_err();
    assert!(err.contains("https"), "{err}");
}

#[test]
fn run_check_end_to_end_with_config_and_state_files() {
    let srv = Server::start();
    let appdir = temp_dir("app");
    let game = temp_dir("e2e-game");
    let app = AppPaths::in_dir(&appdir);
    let man = publish(&srv, "3.0.0", &[("mods/e2e.jar", b"e2e jar")], &[]);
    srv.put("/manifest.json", man.as_bytes());

    let cfg = Config {
        manifest_url: srv.url("/manifest.json"),
        game_dir: game.to_string_lossy().into_owned(),
        allow_insecure_loopback: true,
        ..Config::default()
    };
    let out = run_check(&cfg, &app).unwrap();
    assert!(matches!(&out, Outcome::Updated { name, version, .. } if name == "Test Pack" && version == "3.0.0"), "{out:?}");
    assert_eq!(read(&game, "mods/e2e.jar"), b"e2e jar");
    let st = state::load(&app.state);
    assert_eq!(st.installed_version.as_deref(), Some("3.0.0"));
    assert!(st.last_updated.is_some() && st.last_check.is_some());

    assert!(matches!(run_check(&cfg, &app).unwrap(), Outcome::UpToDate { .. }));

    // Opt-in flag off: the same loopback URL is refused.
    let strict = Config { allow_insecure_loopback: false, ..cfg.clone() };
    assert!(run_check(&strict, &app).is_err());

    // Missing game folder asks the user for one, and does not create it.
    let nowhere = Config { game_dir: game.join("nope").to_string_lossy().into_owned(), ..cfg };
    let out = run_check(&nowhere, &app).unwrap();
    assert!(matches!(&out, Outcome::NeedGameDir(n) if n.reason.contains("game folder not found")), "{out:?}");
    assert!(!game.join("nope").exists());
}

/// A friend's first run: the exact config v0.1.0 writes (empty `game_dir`), a profile
/// whose name says nothing about the pack, and only the manifest to go on.
#[test]
fn empty_game_dir_updates_the_instance_that_holds_the_mod() {
    let srv = Server::start();
    let appdir = temp_dir("friend-app");
    let user = temp_dir("friend user č");
    let roots = Roots { appdata: user.join("Roaming"), home: user.clone() };
    let mods = roots.appdata.join("ModrinthApp/profiles/Fabric 26.3/mods");
    std::fs::create_dir_all(&mods).unwrap();
    std::fs::create_dir_all(roots.appdata.join("ModrinthApp/profiles/Another/mods")).unwrap();
    std::fs::write(mods.join("classes-tree-1.0.0.jar"), b"old").unwrap();
    let man = publish(&srv, "1.9.7", &[("mods/classes-tree-1.1.0.jar", b"new")], &["mods/classes-tree-*.jar"]);
    srv.put("/manifest.json", man.replace("Test Pack", "Claude SMP").as_bytes());

    let app = AppPaths::in_dir(&appdir);
    std::fs::write(
        &app.config,
        format!(
            r#"{{"manifest_url":"{}","game_dir":"","instance_hint":"Claude SMP","allow_insecure_loopback":true}}"#,
            srv.url("/manifest.json")
        ),
    )
    .unwrap();
    let before = std::fs::read(&app.config).unwrap();
    let out = run_check_in(&config::load(&app.config).unwrap(), &app, &roots).unwrap();
    assert!(matches!(out, Outcome::Updated { .. }), "{out:?}");
    assert_eq!(std::fs::read(mods.join("classes-tree-1.1.0.jar")).unwrap(), b"new");
    assert!(!mods.join("classes-tree-1.0.0.jar").exists());
    assert_eq!(std::fs::read(&app.config).unwrap(), before, "the automatic choice is not pinned into the config");
    let st = state::load(&app.state);
    assert_eq!(st.target_label.as_deref(), Some("Modrinth: Fabric 26.3 (auto)"));

    // Nothing that could take the pack: ask, naming what was looked for.
    let empty = Roots { appdata: temp_dir("nobody"), home: temp_dir("nobody-home") };
    let out = run_check_in(&config::load(&app.config).unwrap(), &app, &empty).unwrap();
    assert!(matches!(&out, Outcome::NeedGameDir(n) if n.reason.contains("No Minecraft folder found")), "{out:?}");
}

#[test]
fn failures_say_what_is_wrong() {
    let srv = Server::start();
    let game = temp_dir("why");
    let appdir = temp_dir("why-app");
    srv.put("/portal", b"<!DOCTYPE html><html>log in to this Wi-Fi</html>");
    let cfg = Config {
        manifest_url: srv.url("/portal"),
        game_dir: game.to_string_lossy().into_owned(),
        allow_insecure_loopback: true,
        ..Config::default()
    };
    let err = run_check(&cfg, &AppPaths::in_dir(&appdir)).unwrap_err();
    assert!(err.contains("web page instead of the manifest"), "{err}");

    let err = run_check(&Config { manifest_url: srv.url("/gone"), ..cfg }, &AppPaths::in_dir(&appdir)).unwrap_err();
    assert!(err.contains("HTTP 404") && err.contains("/gone"), "{err}");

    // A file where the mods folder should be.
    std::fs::write(game.join("mods"), b"x").unwrap();
    let man = publish(&srv, "1.0.0", &[("mods/a.jar", b"jar")], &[]);
    let err = run(&man, &game, &mut State::default()).unwrap_err();
    assert!(err.contains("is a file, but a folder is needed"), "{err}");
}

/// Real TLS through WinHTTP, including a cross-host https redirect (github.com ->
/// raw.githubusercontent.com). Needs internet, so it only runs with `--ignored`.
#[test]
#[ignore]
fn live_https_download_with_redirect() {
    let url = "https://github.com/BurntSushi/ripgrep/raw/master/LICENSE-MIT";
    let body = mod_updater::http::get_bytes(url, &Policy::default(), 1024 * 1024).unwrap();
    assert!(String::from_utf8_lossy(&body).contains("Permission is hereby granted"));
    let err =
        mod_updater::http::get_bytes("https://mc.sirbepy.dev/does-not-exist", &Policy::default(), 1024).unwrap_err();
    assert!(err.contains("404"), "{err}");
}

#[test]
fn hostile_manifest_cannot_write_or_delete_outside_the_game_folder() {
    let srv = Server::start();
    let base = temp_dir("hostile");
    let game = base.join("game");
    std::fs::create_dir_all(game.join("mods")).unwrap();
    std::fs::write(base.join("precious.jar"), b"outside").unwrap();
    let man = publish(&srv, "1.0.0", &[("mods/ok.jar", b"fine")], &[]);
    // Backslashes are doubled so the JSON stays valid and the path check is what rejects it.
    for evil in ["../precious.jar", "mods/../../precious.jar", "..\\\\precious.jar", "C:/precious.jar", "versions/x/x.jar"] {
        let bad = man.replace("mods/ok.jar", evil);
        assert!(manifest::parse(bad.as_bytes(), &loose()).is_err(), "install path {evil}");
        let bad = man.replace("\"remove\":[]", &format!("\"remove\":[\"{evil}\"]"));
        assert!(manifest::parse(bad.as_bytes(), &loose()).is_err(), "remove {evil}");
    }
    assert_eq!(std::fs::read(base.join("precious.jar")).unwrap(), b"outside");
}
