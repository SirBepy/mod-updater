use std::mem::zeroed;
use std::time::{SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

pub fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// `YYYY-MM-DD HH:MM:SS` in the user's local time zone.
pub fn local_string(unix: u64) -> String {
    let t = (unix + 11_644_473_600) * 10_000_000;
    let ft = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
    unsafe {
        let mut utc: SYSTEMTIME = zeroed();
        let mut loc: SYSTEMTIME = zeroed();
        if FileTimeToSystemTime(&ft, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut loc) == 0
        {
            return format!("unix {unix}");
        }
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            loc.wYear, loc.wMonth, loc.wDay, loc.wHour, loc.wMinute, loc.wSecond
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_shape_and_year() {
        let s = local_string(1_764_547_200); // 2025-12-01 00:00:00 UTC
        assert_eq!(s.len(), 19, "{s}");
        assert!(s.starts_with("2025-11-30") || s.starts_with("2025-12-0"), "{s}");
    }

    #[test]
    fn now_is_recent() {
        assert!(now_unix() > 1_700_000_000);
    }
}
