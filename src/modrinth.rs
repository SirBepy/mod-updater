//! Reads what autodetect needs from the Modrinth App database: the app directory the user
//! moved their profiles to, and each instance's loader, Minecraft version and last-played
//! time. Uses the SQLite that ships with Windows (`winsqlite3.dll`), so nothing is added to
//! the EXE, and loads it from System32 only so a planted DLL next to a downloaded EXE is
//! never picked up. Only the instance and settings tables are ever selected: the same
//! database holds account tokens. Every failure means "unknown".

use crate::win::wide;
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::FreeLibrary;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};

const OK: i32 = 0;
const ROW: i32 = 100;
const DONE: i32 = 101;
const OPEN_READONLY: i32 = 0x01;

type Db = *mut c_void;
type Stmt = *mut c_void;

struct Api {
    open: unsafe extern "system" fn(*const c_char, *mut Db, i32, *const c_char) -> i32,
    busy_timeout: unsafe extern "system" fn(Db, i32) -> i32,
    prepare: unsafe extern "system" fn(Db, *const c_char, i32, *mut Stmt, *mut *const c_char) -> i32,
    step: unsafe extern "system" fn(Stmt) -> i32,
    column_count: unsafe extern "system" fn(Stmt) -> i32,
    column_text: unsafe extern "system" fn(Stmt, i32) -> *const c_char,
    finalize: unsafe extern "system" fn(Stmt) -> i32,
    close: unsafe extern "system" fn(Db) -> i32,
}

macro_rules! sym {
    ($lib:expr, $name:literal) => {
        std::mem::transmute::<unsafe extern "system" fn() -> isize, _>(GetProcAddress($lib, concat!($name, "\0").as_ptr())?)
    };
}

// Each symbol's type is the `Api` field it fills; repeating it at every line adds nothing.
#[allow(clippy::missing_transmute_annotations)]
unsafe fn load(lib: *mut c_void) -> Option<Api> {
    Some(Api {
        open: sym!(lib, "sqlite3_open_v2"),
        busy_timeout: sym!(lib, "sqlite3_busy_timeout"),
        prepare: sym!(lib, "sqlite3_prepare_v2"),
        step: sym!(lib, "sqlite3_step"),
        column_count: sym!(lib, "sqlite3_column_count"),
        column_text: sym!(lib, "sqlite3_column_text"),
        finalize: sym!(lib, "sqlite3_finalize"),
        close: sym!(lib, "sqlite3_close"),
    })
}

/// All rows of `sql` as text (NULL = empty), or `None` if the database or query is unusable.
fn query(db_path: &Path, flags: i32, sql: &str) -> Option<Vec<Vec<String>>> {
    let path = CString::new(db_path.to_str()?).ok()?;
    let sql = CString::new(sql).ok()?;
    unsafe {
        let lib = LoadLibraryExW(wide("winsqlite3.dll").as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if lib.is_null() {
            return None;
        }
        let out = load(lib).and_then(|api| {
            let mut db: Db = null_mut();
            let mut rows = None;
            if (api.open)(path.as_ptr(), &mut db, flags, null()) == OK {
                (api.busy_timeout)(db, 500);
                let mut stmt: Stmt = null_mut();
                if (api.prepare)(db, sql.as_ptr(), -1, &mut stmt, null_mut()) == OK {
                    let mut all = Vec::new();
                    let mut last = (api.step)(stmt);
                    while last == ROW {
                        let row = (0..(api.column_count)(stmt))
                            .map(|i| {
                                let t = (api.column_text)(stmt, i);
                                if t.is_null() { String::new() } else { CStr::from_ptr(t).to_string_lossy().into_owned() }
                            })
                            .collect();
                        all.push(row);
                        last = (api.step)(stmt);
                    }
                    // Anything but a clean end (busy, corrupt) must not pass as "that is all".
                    rows = (last == DONE).then_some(all);
                    (api.finalize)(stmt);
                }
            }
            (api.close)(db);
            rows
        });
        FreeLibrary(lib);
        out
    }
}

/// The app directory set in Modrinth App's settings (its profiles live in `profiles/`
/// below it). `app_db` is `%APPDATA%\ModrinthApp\app.db`.
pub fn custom_dir(app_db: &Path) -> Option<PathBuf> {
    if !app_db.is_file() {
        return None;
    }
    let rows = query(app_db, OPEN_READONLY, "SELECT custom_dir FROM settings LIMIT 1")?;
    let dir = rows.into_iter().next()?.into_iter().next()?;
    (!dir.trim().is_empty()).then(|| PathBuf::from(dir))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Instance {
    /// Folder name under `profiles/`.
    pub folder: String,
    pub name: String,
    pub minecraft: Option<String>,
    pub loader: Option<String>,
    /// Unix seconds.
    pub last_played: Option<u64>,
}

/// Instance metadata, from the current table layout or the older `profiles` table.
pub fn instances(app_db: &Path) -> Vec<Instance> {
    if !app_db.is_file() {
        return Vec::new();
    }
    const CURRENT: &str = "SELECT i.path, i.name, c.game_version, c.loader, i.last_played FROM instances i \
                           LEFT JOIN instance_content_sets c ON c.id = i.applied_content_set_id";
    const OLDER: &str = "SELECT path, name, game_version, mod_loader, last_played FROM profiles";
    let rows = query(app_db, OPEN_READONLY, CURRENT)
        .or_else(|| query(app_db, OPEN_READONLY, OLDER))
        .unwrap_or_default();
    rows.into_iter()
        .filter_map(|r| {
            let [folder, name, minecraft, loader, last]: [String; 5] = r.try_into().ok()?;
            let some = |s: String| (!s.is_empty()).then_some(s);
            Some(Instance {
                folder,
                name,
                minecraft: some(minecraft),
                loader: some(loader).map(|l| l.to_ascii_lowercase()),
                last_played: last.parse::<u64>().ok().filter(|t| *t > 0),
            })
        })
        .collect()
}

/// Runs one statement against a writable database, for building test fixtures.
#[cfg(test)]
pub(crate) fn exec_for_test(path: &Path, sql: &str) {
    const OPEN_READWRITE_CREATE: i32 = 0x02 | 0x04;
    query(path, OPEN_READWRITE_CREATE, sql).expect("test sql");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mu-modrinth-{}-{tag} š", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn reads_custom_dir_and_ignores_garbage() {
        let d = dir("custom");
        let db = d.join("app.db");
        assert_eq!(custom_dir(&db), None, "no database");
        exec_for_test(&db, "CREATE TABLE settings (custom_dir TEXT)");
        exec_for_test(&db, "INSERT INTO settings VALUES ('D:\\Games\\Modrinth''s data')");
        assert_eq!(custom_dir(&db), Some(PathBuf::from("D:\\Games\\Modrinth's data")));
        assert!(instances(&db).is_empty(), "no instance tables");
        std::fs::write(&db, b"this is not sqlite at all").unwrap();
        assert_eq!(custom_dir(&db), None);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn reads_both_instance_layouts() {
        let d = dir("inst");
        let db = d.join("new.db");
        exec_for_test(&db, "CREATE TABLE instances (path TEXT, name TEXT, applied_content_set_id TEXT, last_played INTEGER)");
        exec_for_test(&db, "CREATE TABLE instance_content_sets (id TEXT, game_version TEXT, loader TEXT)");
        exec_for_test(&db, "INSERT INTO instances VALUES ('P', 'The Pack', 'c1', 1796243715), ('Q', 'New', 'c2', NULL)");
        exec_for_test(&db, "INSERT INTO instance_content_sets VALUES ('c1', '26.3', 'Fabric')");
        let got = instances(&db);
        assert_eq!(
            got[0],
            Instance {
                folder: "P".into(),
                name: "The Pack".into(),
                minecraft: Some("26.3".into()),
                loader: Some("fabric".into()),
                last_played: Some(1796243715),
            }
        );
        assert_eq!((got[1].minecraft.clone(), got[1].last_played), (None, None));

        let db = d.join("old.db");
        exec_for_test(&db, "CREATE TABLE profiles (path TEXT, name TEXT, game_version TEXT, mod_loader TEXT, last_played INTEGER)");
        exec_for_test(&db, "INSERT INTO profiles VALUES ('Old', 'Old', '26.3', 'fabric', 5)");
        assert_eq!(instances(&db)[0].last_played, Some(5));
        std::fs::remove_dir_all(&d).ok();
    }
}
