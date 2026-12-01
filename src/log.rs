//! Tiny size-rotated log: `updater.log` plus one `updater.log.1`. The file is opened per
//! line and closed again, so the process holds no handle while idle.

use crate::timefmt;
use std::io::Write;
use std::path::Path;

const MAX_BYTES: u64 = 128 * 1024;

pub fn write(log_path: &Path, msg: &str) {
    if let Some(dir) = log_path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::metadata(log_path).map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
        let old = log_path.with_extension("log.1");
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::rename(log_path, &old);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log_path) {
        let _ = writeln!(f, "{} {}", timefmt::local_string(timefmt::now_unix()), msg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_and_rotates() {
        let d = std::env::temp_dir().join(format!("mu-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let p = d.join("updater.log");
        write(&p, "first");
        write(&p, "second");
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("first") && text.contains("second"));
        std::fs::write(&p, vec![b'x'; (MAX_BYTES + 10) as usize]).unwrap();
        write(&p, "after rotate");
        assert!(d.join("updater.log.1").exists());
        let fresh = std::fs::read_to_string(&p).unwrap();
        assert!(fresh.contains("after rotate") && fresh.len() < 200);
        std::fs::remove_dir_all(&d).ok();
    }
}
