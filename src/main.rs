//! Tray front-end. The process sits blocked in `GetMessageW` until the user clicks the
//! icon (or the single startup check finishes); there is no timer and no polling. A
//! worker thread exists only while a check is running.

#![windows_subsystem = "windows"]

use mod_updater::config::{self, AppPaths, Config};
use mod_updater::detect;
use mod_updater::install::{self, Outcome};
use mod_updater::state;
use mod_updater::timefmt;
use mod_updater::win::{fill_wide, wide};
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::path::PathBuf;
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
const ID_GAME_EDIT: usize = 1008;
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
static TIP: AtomicU8 = AtomicU8::new(Tip::Updating as u8);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static RESULT: Mutex<Option<Result<Outcome, String>>> = Mutex::new(None);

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

fn tip_text(t: Tip) -> &'static str {
    match t {
        Tip::UpToDate => "Mod Updater: up to date",
        Tip::Available => "Mod Updater: update available",
        Tip::Updating => "Mod Updater: updating",
        Tip::Failed => "Mod Updater: last check failed (see log)",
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
    fill_wide(&mut n.szTip, tip_text(t));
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
    let (tip, message): (Tip, Option<String>) = match &res {
        Ok(Outcome::Updated { name, version, rollback, .. }) => {
            log(&format!("updated {name} to {version}"));
            let verb = if *rollback { "Rolled back" } else { "Updated" };
            (Tip::UpToDate, Some(format!("{verb} {name} to {version}, restart the game to use it")))
        }
        Ok(Outcome::UpToDate { name, version }) => {
            log(&format!("up to date: {name} {version}"));
            (Tip::UpToDate, manual.then(|| format!("Already up to date ({name} {version})")))
        }
        Ok(Outcome::Pending { name, version, reason }) => {
            log(&format!("pending {name} {version}: {reason}"));
            (
                Tip::Available,
                Some(format!("{name} {version} is ready but a file is in use. Close the game, then click the icon again.")),
            )
        }
        Err(e) => {
            log(&format!("check failed: {e}"));
            (Tip::Failed, manual.then(|| format!("Update failed: {e}")))
        }
    };
    TIP.store(tip as u8, Ordering::SeqCst);
    put_icon(hwnd, false);
    if QUIT_AFTER.load(Ordering::SeqCst) {
        DestroyWindow(hwnd);
        return;
    }
    if let Some(m) = message {
        toast(hwnd, &m);
    }
    trim_memory();
}

// ---------- menu ----------

fn current_game_dir(cfg: &Config) -> Option<PathBuf> {
    install::resolve_game_dir(cfg, &install::appdata_dir(), None).ok()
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
    add_item(menu, if busy { MF_GRAYED } else { 0 }, ID_CHECK, if busy { "Checking..." } else { "Check for updates now" });
    add_item(menu, MF_GRAYED, ID_LAST, &last_updated_line());
    if let Some(p) = &st.pending_version {
        add_item(menu, MF_GRAYED, ID_PENDING, &format!("Pending {p}: close the game, then check again"));
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    add_item(menu, 0, ID_SETTINGS, "Settings...");

    let sub = CreatePopupMenu();
    let cands = detect::candidates(&install::appdata_dir());
    let current = current_game_dir(&cfg);
    for (i, c) in cands.iter().take(30).enumerate() {
        let checked = current.as_ref().is_some_and(|d| d == &c.dir);
        add_item(sub, if checked { MF_CHECKED } else { 0 }, ID_GAME_BASE + i, &c.label());
    }
    if cands.is_empty() {
        add_item(sub, MF_GRAYED, 0, "(no launcher instances found)");
    }
    AppendMenuW(sub, MF_SEPARATOR, 0, null());
    add_item(sub, 0, ID_GAME_EDIT, "Other folder: edit config.json...");
    let sub_title = wide("Game folder");
    AppendMenuW(menu, MF_POPUP | MF_STRING, sub as usize, sub_title.as_ptr());

    add_item(menu, if autostart_enabled() { MF_CHECKED } else { 0 }, ID_AUTOSTART, "Start with Windows");
    add_item(menu, 0, ID_OPEN, "Open mods folder");
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    add_item(menu, 0, ID_QUIT, "Quit");

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd); // required so the menu closes when the user clicks elsewhere
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, null());
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);
    if cmd > 0 {
        handle_command(hwnd, cmd as usize, &cands);
    }
    trim_memory();
}

unsafe fn handle_command(hwnd: HWND, cmd: usize, cands: &[detect::Candidate]) {
    match cmd {
        ID_CHECK => start_check(hwnd, true),
        ID_SETTINGS | ID_GAME_EDIT => open_settings(hwnd),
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
                match load_config() {
                    Ok(mut cfg) => {
                        cfg.game_dir = c.dir.to_string_lossy().into_owned();
                        match config::save(&paths().config, &cfg) {
                            Ok(()) => {
                                log(&format!("game folder set to {}", cfg.game_dir));
                                toast(hwnd, &format!("Game folder set to {}", c.label()));
                            }
                            Err(e) => toast(hwnd, &format!("Could not save settings: {e}")),
                        }
                    }
                    Err(e) => toast(hwnd, &e),
                }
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
    let p = paths().config.to_string_lossy().into_owned();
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
            shell_open(&target.to_string_lossy());
        }
        None => toast(hwnd, "No game folder set. Open Settings or pick one under Game folder."),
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
            match (lp as u32) & 0xFFFF {
                WM_LBUTTONUP => start_check(hwnd, true),
                WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                _ => {}
            }
            0
        }
        WM_DONE => {
            on_done(hwnd);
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
        // Single instance: a second launch just exits.
        let name = wide("Local\\ModUpdaterSingleton");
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
        log("started");
        start_check(hwnd, false);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
