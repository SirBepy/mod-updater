//! The two windows this tray app ever opens: the system folder picker (`IFileOpenDialog`,
//! called through its COM vtable because `windows-sys` has no interface wrappers) and a
//! plain message box. Both block while running their own message loop, so the tray stays
//! alive; `is_open` / `focus` keep a second one from stacking on top.

use mod_updater::win::{from_wide, wide};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::core::{BOOL, GUID, HRESULT, PCWSTR, PWSTR};
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Shell::SHCreateItemFromParsingName;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLSID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xdc1c5a9c_e88a_4dde_a5a1_60f82a20aef7);
const IID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xd57c7288_d4ad_4768_be02_9d969532d960);
const IID_SHELL_ITEM: GUID = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);
const IID_FILE_DIALOG_CUSTOMIZE: GUID = GUID::from_u128(0xe6fdd21a_163f_4975_9c8c_a69f1ba37034);

const FOS_PICKFOLDERS: u32 = 0x20;
const FOS_FORCEFILESYSTEM: u32 = 0x40;
const FOS_FORCESHOWHIDDEN: u32 = 0x1000_0000; // AppData is hidden by default
const SIGDN_FILESYSPATH: i32 = 0x8005_8000u32 as i32;

static OPEN: AtomicBool = AtomicBool::new(false);

pub fn is_open() -> bool {
    OPEN.load(Ordering::SeqCst)
}

struct Opened;

impl Opened {
    fn new() -> Opened {
        OPEN.store(true, Ordering::SeqCst);
        Opened
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        OPEN.store(false, Ordering::SeqCst);
    }
}

/// Brings the open dialog forward (it can end up behind the game or a browser).
pub unsafe fn focus() {
    unsafe extern "system" fn raise(h: HWND, _: LPARAM) -> BOOL {
        let mut class = [0u16; 16];
        GetClassNameW(h, class.as_mut_ptr(), class.len() as i32);
        if IsWindowVisible(h) != 0 && from_wide(&class) == "#32770" {
            SetForegroundWindow(h);
            return 0;
        }
        1
    }
    EnumThreadWindows(GetCurrentThreadId(), Some(raise), 0);
}

unsafe fn method(obj: *mut c_void, index: usize) -> *const c_void {
    *(*(obj as *const *const *const c_void)).add(index)
}

macro_rules! call {
    ($obj:expr, $index:expr, fn($($t:ty),*) $(, $a:expr)*) => {{
        let f: unsafe extern "system" fn(*mut c_void $(, $t)*) -> HRESULT =
            std::mem::transmute(method($obj, $index));
        f($obj $(, $a)*)
    }};
}

unsafe fn release(obj: *mut c_void) {
    let f: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(method(obj, 2));
    f(obj);
}

/// `HRESULT_FROM_WIN32(ERROR_CANCELLED)`.
const CANCELLED: HRESULT = 0x8007_04C7u32 as i32;

/// Asks for a folder. `message` is shown inside the dialog. `Ok(None)` = cancelled,
/// `Err` = the dialog could not be shown.
pub unsafe fn pick_folder(title: &str, message: &str, start: &Path) -> Result<Option<PathBuf>, HRESULT> {
    let _open = Opened::new();
    // Initialised on first use, so a tray that never opens the picker never loads COM.
    // Repeat calls on this thread are harmless.
    CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
    let mut dlg: *mut c_void = null_mut();
    let made =
        CoCreateInstance(&CLSID_FILE_OPEN_DIALOG, null_mut(), CLSCTX_INPROC_SERVER, &IID_FILE_OPEN_DIALOG, &mut dlg);
    if made < 0 {
        return Err(made);
    }
    let mut options = 0u32;
    call!(dlg, 10, fn(*mut u32), &mut options);
    call!(dlg, 9, fn(u32), options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_FORCESHOWHIDDEN);
    let title = wide(title);
    call!(dlg, 17, fn(PCWSTR), title.as_ptr());
    let ok = wide("Use this folder");
    call!(dlg, 18, fn(PCWSTR), ok.as_ptr());

    let mut custom: *mut c_void = null_mut();
    if call!(dlg, 0, fn(*const GUID, *mut *mut c_void), &IID_FILE_DIALOG_CUSTOMIZE, &mut custom) >= 0 {
        let text = wide(message);
        call!(custom, 11, fn(u32, PCWSTR), 1, text.as_ptr());
        release(custom);
    }

    let start = wide(&start.to_string_lossy().replace('/', "\\"));
    let mut item: *mut c_void = null_mut();
    if SHCreateItemFromParsingName(start.as_ptr(), null_mut(), &IID_SHELL_ITEM, &mut item) >= 0 {
        call!(dlg, 12, fn(*mut c_void), item);
        release(item);
    }

    let shown = call!(dlg, 3, fn(HWND), null_mut());
    let picked = match shown {
        CANCELLED => Ok(None),
        e if e < 0 => Err(e),
        _ => chosen_path(dlg).map(Some),
    };
    release(dlg);
    picked
}

unsafe fn chosen_path(dlg: *mut c_void) -> Result<PathBuf, HRESULT> {
    let mut result: *mut c_void = null_mut();
    let got = call!(dlg, 20, fn(*mut *mut c_void), &mut result);
    if got < 0 {
        return Err(got);
    }
    let mut name: PWSTR = null_mut();
    let named = call!(result, 5, fn(i32, *mut PWSTR), SIGDN_FILESYSPATH, &mut name);
    release(result);
    if named < 0 {
        return Err(named);
    }
    let mut len = 0;
    while *name.add(len) != 0 {
        len += 1;
    }
    let path = PathBuf::from(String::from_utf16_lossy(std::slice::from_raw_parts(name, len)));
    CoTaskMemFree(name as *const c_void);
    Ok(path)
}

/// Yes/No box; true when Yes was chosen.
pub unsafe fn ask(text: &str) -> bool {
    let _open = Opened::new();
    let text = wide(text);
    let title = wide("Mod Updater");
    MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), MB_YESNO | MB_ICONWARNING | MB_SETFOREGROUND) == IDYES
}
