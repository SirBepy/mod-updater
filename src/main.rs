//! Tray front-end. The process sits blocked in `GetMessageW` until the user clicks the
//! icon (or the single startup check finishes); there is no timer and no polling. A
//! worker thread exists only while a check is running.

#![windows_subsystem = "windows"]

mod dialogs;

use mod_updater::config::{self, AppPaths, Config};
use mod_updater::detect::{self, Candidate, Roots};
use mod_updater::install::{self, Outcome};
use mod_updater::state;
use mod_updater::text::{menu_escape, wrap};
use mod_updater::timefmt;
use mod_updater::win::{fill_wide, wide};
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcess};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_TRAY: u32 = WM_APP + 1;
const WM_DONE: u32 = WM_APP + 2;

const ID_CHECK: usize = 1001;
const ID_LAST: usize = 1002;
const ID_PENDING: usize = 1003;
const ID_SETTINGS: usize = 1004;
const ID_AUTOSTART: usize = 1005;
const ID_OPEN: usize = 1006;
const ID_QUIT: usize = 1007;
const ID_PICK: usize = 1008;
const ID_LOG: usize = 1009;
const ID_DETAILS: usize = 1010;
const ID_AUTO: usize = 1011;
const ID_GAME_BASE: usize = 2000;

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "ModUpdater";

#[derive(Clone, Copy, PartialEq)]
enum Tip {
    UpToDate = 0,
    Available = 1,
    Updating = 2,
    Failed = 3,
}

static PATHS: OnceLock<AppPaths> = OnceLock::new();
static BUSY: AtomicBool = AtomicBool::new(false);
static MANUAL: AtomicBool = AtomicBool::new(false);
static QUIT_AFTER: AtomicBool = AtomicBool::new(false);
static IN_MENU: AtomicBool = AtomicBool::new(false);
static DONE_WAITING: AtomicBool = AtomicBool::new(false);
static TIP: AtomicU8 = AtomicU8::new(Tip::Updating as u8);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static RESULT: Mutex<Option<Result<Outcome, String>>> = Mutex::new(None);
static PROBLEM: Mutex<Option<Problem>> = Mutex::new(None);

/// Why the last check did not end with the pack up to date.
#[derive(Clone)]
struct Problem {
    reason: String,
    /// False when it is only waiting for a file to be released.
    failed: bool,
}

fn problem() -> Option<Problem> {
    PROBLEM.lock().unwrap().clone()
}

fn paths() -> &'static AppPaths {
    PATHS.get().expect("paths initialised in main")
}

fn log(msg: &str) {
    mod_updater::log::write(&paths().log, msg);
}

fn tip_now() -> Tip {
    match TIP.load(Ordering::SeqCst) {
        0 => Tip::UpToDate,
        1 => Tip::Available,
        3 => Tip::Failed,
        _ => Tip::Updating,
    }
}

fn tip_text(t: Tip) -> String {
    match t {
        Tip::UpToDate => "Mod Updater: up to date".into(),
        Tip::Available => "Mod Updater: update available (right-click for why)".into(),
        Tip::Updating => "Mod Updater: updating".into(),
        // The shell cuts this at 127 characters; the menu has the whole reason.
        Tip::Failed => match problem() {
            Some(p) => format!("Mod Updater failed: {}", p.reason),
            None => "Mod Updater: last check failed (right-click for why)".into(),
        },
    }
}

// ---------- icon ----------

fn tip_color(t: Tip) -> (u8, u8, u8) {
    match t {
        Tip::UpToDate => (46, 160, 67),
        Tip::Available => (230, 145, 30),
        Tip::Updating => (50, 120, 220),
        Tip::Failed => (200, 60, 60),
    }
}

/// Rounded square with a white "download arrow", drawn per pixel (4x4 supersampled) so no
/// image resource has to be embedded. Returns straight-alpha BGRA.
fn icon_pixels(size: i32, bg: (u8, u8, u8)) -> Vec<u8> {
    let in_square = |x: f32, y: f32| {
        let (m, r) = (0.04f32, 0.22f32);
        let (cx, cy) = (x.clamp(m + r, 1.0 - m - r), y.clamp(m + r, 1.0 - m - r));
        (x - cx).powi(2) + (y - cy).powi(2) <= r * r
    };
    let in_arrow = |x: f32, y: f32| {
        let shaft = (0.42..=0.58).contains(&x) && (0.17..=0.52).contains(&y);
        let head = (0.50..=0.76).contains(&y) && (x - 0.5).abs() <= (0.76 - y);
        let bar = (0.24..=0.76).contains(&x) && (0.80..=0.88).contains(&y);
        shaft || head || bar
    };
    let s = size as f32;
    let mut out = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let (mut sq, mut fg) = (0u32, 0u32);
            for sy in 0..4 {
                for sx in 0..4 {
                    let px = (x as f32 + (sx as f32 + 0.5) / 4.0) / s;
                    let py = (y as f32 + (sy as f32 + 0.5) / 4.0) / s;
                    if in_square(px, py) {
                        sq += 1;
                        if in_arrow(px, py) {
                            fg += 1;
                        }
                    }
                }
            }
            if sq == 0 {
                continue;
            }
            let t = fg as f32 / sq as f32;
            let mix = |c: u8| (c as f32 * (1.0 - t) + 255.0 * t) as u8;
            let i = ((y * size + x) * 4) as usize;
            out[i] = mix(bg.2);
            out[i + 1] = mix(bg.1);
            out[i + 2] = mix(bg.0);
            out[i + 3] = (sq * 255 / 16) as u8;
        }
    }
    out
}

unsafe fn make_icon(t: Tip) -> HICON {
    let size = GetSystemMetrics(SM_CXSMICON).max(16);
    let color = icon_pixels(size, tip_color(t));
    let mask = vec![0u8; (size * size / 8).max(1) as usize * 2];
    let hbm_color = CreateBitmap(size, size, 1, 32, color.as_ptr() as *const c_void);
    let hbm_mask = CreateBitmap(size, size, 1, 1, mask.as_ptr() as *const c_void);
    let info = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: hbm_mask, hbmColor: hbm_color };
    let icon = CreateIconIndirect(&info);
    DeleteObject(hbm_color);
    DeleteObject(hbm_mask);
    icon
}

// ---------- tray icon + balloon ----------

unsafe fn nid(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut n: NOTIFYICONDATAW = zeroed();
    n.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = hwnd;
    n.uID = 1;
    n
}

unsafe fn put_icon(hwnd: HWND, add: bool) {
    let t = tip_now();
    let mut n = nid(hwnd);
    n.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE;
    n.uCallbackMessage = WM_TRAY;
    n.hIcon = make_icon(t);
    fill_wide(&mut n.szTip, &tip_text(t));
    Shell_NotifyIconW(if add { NIM_ADD } else { NIM_MODIFY }, &n);
    DestroyIcon(n.hIcon); // the shell keeps its own copy
}

unsafe fn toast(hwnd: HWND, text: &str) {
    let mut n = nid(hwnd);
    n.uFlags = NIF_INFO;
    fill_wide(&mut n.szInfoTitle, "Mod Updater");
    let short: String = text.chars().take(250).collect();
    fill_wide(&mut n.szInfo, &short);
    n.dwInfoFlags = NIIF_INFO;
    let ok = Shell_NotifyIconW(NIM_MODIFY, &n) != 0;
    log(&format!("toast {}: {short}", if ok { "sent" } else { "FAILED" }));
}

fn trim_memory() {
    unsafe { K32EmptyWorkingSet(GetCurrentProcess()) };
}

// ---------- checking ----------

fn load_config() -> Result<Config, String> {
    config::load(&paths().config)
}

fn ensure_config_file() {
    if !paths().config.exists() {
        let _ = config::save(&paths().config, &Config::default());
    }
}

unsafe fn start_check(hwnd: HWND, manual: bool) {
    if BUSY.swap(true, Ordering::SeqCst) {
        // A click during the startup check still gets its toast when that check ends.
        if manual {
            MANUAL.store(true, Ordering::SeqCst);
        }
        return;
    }
    MANUAL.store(manual, Ordering::SeqCst);
    TIP.store(Tip::Updating as u8, Ordering::SeqCst);
    put_icon(hwnd, false);
    let h = hwnd as usize;
    std::thread::spawn(move || {
        let res = load_config().and_then(|cfg| install::run_check(&cfg, paths()));
        *RESULT.lock().unwrap() = Some(res);
        unsafe { PostMessageW(h as HWND, WM_DONE, 0, 0) };
    });
}

unsafe fn on_done(hwnd: HWND) {
    BUSY.store(false, Ordering::SeqCst);
    let manual = MANUAL.load(Ordering::SeqCst);
    let res = RESULT.lock().unwrap().take();
    let Some(res) = res else { return };
    let target = state::load(&paths().state).target_label.unwrap_or_default();
    let mut ask_for_folder = None;
    let (tip, found_problem, message): (Tip, Option<Problem>, Option<String>) = match res {
        Ok(Outcome::Updated { name, version, rollback, .. }) => {
            log(&format!("updated {name} to {version}"));
            let verb = if rollback { "Rolled back" } else { "Updated" };
            (Tip::UpToDate, None, Some(format!("{verb} {name} to {version} in {target}, restart the game to use it")))
        }
        Ok(Outcome::UpToDate { name, version }) => {
            log(&format!("up to date: {name} {version}"));
            (Tip::UpToDate, None, manual.then(|| format!("Already up to date ({name} {version}) in {target}")))
        }
        Ok(Outcome::Pending { name, version, reason }) => {
            log(&format!("pending {name} {version}: {reason}"));
            let m = format!("{name} {version} is not installed yet: {reason}");
            (Tip::Available, Some(Problem { reason, failed: false }), Some(m))
        }
        Ok(Outcome::NeedGameDir(need)) => {
            log(&format!("need game folder: {}", need.reason));
            ask_for_folder = Some((need.reason.clone(), picker_start(&need.found)));
            (Tip::Failed, Some(Problem { reason: need.reason, failed: true }), None)
        }
        // Also after the startup check: a red icon alone tells nobody what to fix.
        Err(e) => {
            log(&format!("check failed: {e}"));
            let m = format!("Update failed: {e}");
            (Tip::Failed, Some(Problem { reason: e, failed: true }), Some(m))
        }
    };
    *PROBLEM.lock().unwrap() = found_problem;
    TIP.store(tip as u8, Ordering::SeqCst);
    put_icon(hwnd, false);
    if QUIT_AFTER.load(Ordering::SeqCst) {
        DestroyWindow(hwnd);
        return;
    }
    if let Some(m) = message {
        toast(hwnd, &m);
    }
    if let Some((reason, start)) = ask_for_folder {
        toast(hwnd, &reason);
        choose_game_dir(hwnd, &reason, &start);
    }
    trim_memory();
}

// ---------- game folder ----------

/// Where the folder picker opens: next to the folders launchers were found to use.
fn picker_start(found: &[Candidate]) -> PathBuf {
    let roots = Roots::from_env();
    let profiles = roots.appdata.join("ModrinthApp").join("profiles");
    match found.first().and_then(detect::instances_folder) {
        Some(p) => p.to_path_buf(),
        None if profiles.is_dir() => profiles,
        None => roots.appdata,
    }
}

unsafe fn choose_game_dir(hwnd: HWND, message: &str, start: &Path) {
    if dialogs::is_open() {
        dialogs::focus();
        return;
    }
    loop {
        let title = "Choose the Minecraft folder to update (the one with mods in it)";
        let picked = match dialogs::pick_folder(title, message, start) {
            Ok(Some(p)) => p,
            Ok(None) => {
                log("folder picker closed without a choice");
                if problem().is_some_and(|p| p.failed) {
                    toast(hwnd, "Nothing was updated. Right-click the icon and choose \"Choose game folder...\".");
                }
                return;
            }
            Err(code) => {
                let m = format!("Could not open the folder picker (error {code:#010x}). Set game_dir under Settings.");
                log(&m);
                toast(hwnd, &m);
                return;
            }
        };
        let dir = detect::normalize_picked(&picked);
        let doubt = format!(
            "{} does not look like a Minecraft folder (no mods, saves or options.txt).\n\nUse it anyway?",
            dir.display()
        );
        if detect::looks_like_game_dir(&dir) || dialogs::ask(&doubt) {
            set_game_dir(hwnd, dir.to_string_lossy().into_owned());
            return;
        }
    }
}

/// Saves the folder (empty = automatic) and checks it right away.
unsafe fn set_game_dir(hwnd: HWND, dir: String) {
    let saved = load_config().and_then(|mut cfg| {
        cfg.game_dir = dir.clone();
        config::save(&paths().config, &cfg)
    });
    match saved {
        Ok(()) => {
            log(&format!("game folder set to {}", if dir.is_empty() { "automatic" } else { &dir }));
            start_check(hwnd, true);
        }
        Err(e) => {
            log(&format!("could not save settings: {e}"));
            toast(hwnd, &format!("Could not save settings: {e}"));
        }
    }
}

// ---------- menu ----------

/// The configured folder, else the one the last check picked by itself.
fn current_game_dir(cfg: &Config) -> Option<PathBuf> {
    let set = cfg.game_dir.trim();
    if !set.is_empty() {
        return Some(PathBuf::from(set));
    }
    state::load(&paths().state).target_dir.map(PathBuf::from)
}

fn last_updated_line() -> String {
    let st = state::load(&paths().state);
    match st.last_updated {
        Some(t) => format!(
            "Last updated: {} ({})",
            timefmt::local_string(t),
            st.installed_version.as_deref().unwrap_or("?")
        ),
        None => "Last updated: never".to_string(),
    }
}

unsafe fn add_item(menu: HMENU, flags: u32, id: usize, text: &str) {
    let w = wide(text);
    AppendMenuW(menu, MF_STRING | flags, id, w.as_ptr());
}

unsafe fn show_menu(hwnd: HWND) {
    let cfg = load_config().unwrap_or_default();
    let st = state::load(&paths().state);
    let menu = CreatePopupMenu();
    let busy = BUSY.load(Ordering::SeqCst);
    let found_problem = problem();
    if let Some(p) = &found_problem {
        // Enabled items: a disabled menu line is drawn too faint to read. Any of them opens
        // the full text.
        add_item(menu, 0, ID_DETAILS, if p.failed { "Last check failed:" } else { "Update is waiting:" });
        for line in wrap(&p.reason, 64, 6) {
            add_item(menu, 0, ID_DETAILS, &format!("    {}", menu_escape(&line)));
        }
        add_item(menu, 0, ID_DETAILS, "Show the full message...");
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
    }
    add_item(menu, if busy { MF_GRAYED } else { 0 }, ID_CHECK, if busy { "Checking..." } else { "Check for updates now" });
    add_item(menu, MF_GRAYED, ID_LAST, &last_updated_line());
    if let Some(label) = &st.target_label {
        add_item(menu, MF_DISABLED, 0, &format!("Updating: {}", menu_escape(label)));
    }
    if let (Some(v), None) = (&st.pending_version, &found_problem) {
        add_item(menu, MF_GRAYED, ID_PENDING, &format!("Pending {v}: close the game, then check again"));
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, null());

    let gray_if_busy = if busy { MF_GRAYED } else { 0 };
    add_item(menu, gray_if_busy, ID_PICK, "Choose game folder...");
    let sub = CreatePopupMenu();
    let cands = detect::candidates(&Roots::from_env());
    let automatic = cfg.game_dir.trim().is_empty();
    add_item(sub, if automatic { MF_CHECKED } else { 0 }, ID_AUTO, "Automatic (the one played last)");
    AppendMenuW(sub, MF_SEPARATOR, 0, null());
    let current = current_game_dir(&cfg);
    for (i, c) in cands.iter().take(30).enumerate() {
        let checked = !automatic && current.as_ref().is_some_and(|d| d == &c.dir);
        add_item(sub, if checked { MF_CHECKED } else { 0 }, ID_GAME_BASE + i, &menu_escape(&c.label()));
    }
    if cands.is_empty() {
        add_item(sub, MF_GRAYED, 0, "(no launcher instances found)");
    }
    let sub_title = wide("Game folder");
    AppendMenuW(menu, MF_POPUP | MF_STRING | gray_if_busy, sub as usize, sub_title.as_ptr());

    add_item(menu, 0, ID_OPEN, "Open mods folder");
    add_item(menu, 0, ID_LOG, "Open log");
    add_item(menu, 0, ID_SETTINGS, "Settings...");
    add_item(menu, if autostart_enabled() { MF_CHECKED } else { 0 }, ID_AUTOSTART, "Start with Windows");
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    add_item(menu, 0, ID_QUIT, "Quit");

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd); // required so the menu closes when the user clicks elsewhere
    IN_MENU.store(true, Ordering::SeqCst);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, null());
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);
    if cmd > 0 {
        handle_command(hwnd, cmd as usize, &cands);
    }
    IN_MENU.store(false, Ordering::SeqCst);
    if DONE_WAITING.swap(false, Ordering::SeqCst) {
        PostMessageW(hwnd, WM_DONE, 0, 0);
    }
    trim_memory();
}

unsafe fn handle_command(hwnd: HWND, cmd: usize, cands: &[Candidate]) {
    match cmd {
        ID_CHECK => start_check(hwnd, true),
        ID_SETTINGS => open_settings(hwnd),
        ID_LOG => open_text(hwnd, &paths().log),
        ID_DETAILS => {
            if let Some(p) = problem() {
                if dialogs::ask(&format!("{}\n\nOpen the log file?", p.reason)) {
                    open_text(hwnd, &paths().log);
                }
            }
        }
        ID_PICK => {
            let message = "Pick the folder of the Minecraft you play. Choosing it here replaces the automatic choice.";
            choose_game_dir(hwnd, message, &picker_start(cands));
        }
        ID_AUTO => set_game_dir(hwnd, String::new()),
        ID_AUTOSTART => {
            let on = !autostart_enabled();
            if !set_autostart(on) {
                toast(hwnd, "Could not change the Start with Windows setting");
            }
        }
        ID_OPEN => open_mods_folder(hwnd),
        ID_QUIT => {
            if BUSY.load(Ordering::SeqCst) {
                // Exiting mid-install could strand backed-up files; quit once the check ends.
                QUIT_AFTER.store(true, Ordering::SeqCst);
                toast(hwnd, "Finishing the current update, then quitting");
            } else {
                DestroyWindow(hwnd);
            }
        }
        id if id >= ID_GAME_BASE => {
            if let Some(c) = cands.get(id - ID_GAME_BASE) {
                set_game_dir(hwnd, c.dir.to_string_lossy().into_owned());
            }
        }
        _ => {}
    }
}

unsafe fn shell_open(target: &str) -> bool {
    let verb = wide("open");
    let t = wide(target);
    ShellExecuteW(null_mut(), verb.as_ptr(), t.as_ptr(), null(), null(), SW_SHOWNORMAL) as usize > 32
}

/// Settings are the JSON config; it opens in whatever the user has for .json, falling
/// back to Notepad.
unsafe fn open_settings(hwnd: HWND) {
    ensure_config_file();
    open_text(hwnd, &paths().config);
}

unsafe fn open_text(hwnd: HWND, path: &Path) {
    let p = path.to_string_lossy().into_owned();
    if !shell_open(&p) {
        let verb = wide("open");
        let exe = wide("notepad.exe");
        let arg = wide(&format!("\"{p}\""));
        let r = ShellExecuteW(null_mut(), verb.as_ptr(), exe.as_ptr(), arg.as_ptr(), null(), SW_SHOWNORMAL) as usize;
        if r <= 32 {
            toast(hwnd, &format!("Could not open {p}"));
        }
    }
}

unsafe fn open_mods_folder(hwnd: HWND) {
    let cfg = load_config().unwrap_or_default();
    match current_game_dir(&cfg) {
        Some(dir) => {
            let mods = dir.join("mods");
            let target = if mods.is_dir() { mods } else { dir };
            if !target.is_dir() || !shell_open(&target.to_string_lossy()) {
                let m = format!("Could not open {}. Use \"Choose game folder...\" in the menu.", target.display());
                toast(hwnd, &m);
            }
        }
        None => toast(hwnd, "No game folder yet. Use \"Choose game folder...\" in the menu."),
    }
}

// ---------- start with Windows ----------

unsafe fn autostart_enabled() -> bool {
    let key = wide(RUN_KEY);
    let mut h: HKEY = null_mut();
    if RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, KEY_QUERY_VALUE, &mut h) != 0 {
        return false;
    }
    let name = wide(RUN_VALUE);
    let found = RegQueryValueExW(h, name.as_ptr(), null(), null_mut(), null_mut(), null_mut()) == 0;
    RegCloseKey(h);
    found
}

unsafe fn set_autostart(on: bool) -> bool {
    let key = wide(RUN_KEY);
    let mut h: HKEY = null_mut();
    if RegCreateKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, null(), 0, KEY_SET_VALUE, null(), &mut h, null_mut()) != 0 {
        return false;
    }
    let name = wide(RUN_VALUE);
    let ok = if on {
        let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let value = wide(&format!("\"{exe}\""));
        RegSetValueExW(h, name.as_ptr(), 0, REG_SZ, value.as_ptr() as *const u8, (value.len() * 2) as u32) == 0
    } else {
        let r = RegDeleteValueW(h, name.as_ptr());
        r == 0 || r == ERROR_FILE_NOT_FOUND
    };
    RegCloseKey(h);
    ok
}

// ---------- window ----------

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            let event = (lp as u32) & 0xFFFF;
            let clicked = matches!(event, WM_LBUTTONUP | WM_RBUTTONUP | WM_CONTEXTMENU | NIN_BALLOONUSERCLICK);
            if clicked && dialogs::is_open() {
                dialogs::focus();
                return 0;
            }
            match event {
                WM_LBUTTONUP => start_check(hwnd, true),
                WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                // Clicking a failure notification opens the menu: reason, log, settings.
                NIN_BALLOONUSERCLICK if problem().is_some() => show_menu(hwnd),
                _ => {}
            }
            0
        }
        WM_DONE => {
            // The menu (and any box opened from it) runs its own message loop. Handling the
            // result inside it could stack the folder picker on top, so it waits.
            if IN_MENU.load(Ordering::SeqCst) {
                DONE_WAITING.store(true, Ordering::SeqCst);
            } else {
                on_done(hwnd);
            }
            0
        }
        WM_DESTROY => {
            Shell_NotifyIconW(NIM_DELETE, &nid(hwnd)); // no ghost icon after quit
            PostQuitMessage(0);
            0
        }
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::SeqCst) => {
            put_icon(hwnd, true); // explorer restarted: the icon must be re-added
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn main() {
    unsafe {
        // Single instance per data folder: a second launch just exits.
        let suffix = match std::env::var_os("MOD_UPDATER_HOME") {
            Some(home) => format!("-{}", mod_updater::sha::hash_bytes(home.to_string_lossy().as_bytes())),
            None => String::new(),
        };
        let name = wide(&format!("Local\\ModUpdaterSingleton{suffix}"));
        let mutex = CreateMutexW(null(), 0, name.as_ptr());
        if mutex.is_null() || GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        SetProcessDPIAware();

        let _ = PATHS.set(AppPaths::default_location());
        ensure_config_file();

        TASKBAR_CREATED.store(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()), Ordering::SeqCst);
        let hinst = GetModuleHandleW(null());
        let class = wide("ModUpdaterWnd");
        let mut wc: WNDCLASSW = zeroed();
        wc.lpfnWndProc = Some(wndproc);
        wc.hInstance = hinst;
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);
        // A hidden top-level (not message-only) window: only those receive "TaskbarCreated".
        let title = wide("Mod Updater");
        let hwnd = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), WS_OVERLAPPED, 0, 0, 0, 0, null_mut(), null_mut(), hinst, null());
        if hwnd.is_null() {
            return;
        }
        put_icon(hwnd, true);
        log(concat!("started v", env!("CARGO_PKG_VERSION")));
        start_check(hwnd, false);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
