//! Small Win32 string helpers shared by the lib and the tray binary.

/// NUL-terminated UTF-16 copy of `s`.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Copies `s` into a fixed UTF-16 buffer, truncating and always NUL-terminating.
pub fn fill_wide(dst: &mut [u16], s: &str) {
    if dst.is_empty() {
        return;
    }
    let mut n = 0;
    for u in s.encode_utf16() {
        if n + 1 >= dst.len() {
            break;
        }
        dst[n] = u;
        n += 1;
    }
    dst[n] = 0;
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_roundtrip_and_truncate() {
        assert_eq!(from_wide(&wide("Claude SMP")), "Claude SMP");
        let mut buf = [0u16; 4];
        fill_wide(&mut buf, "abcdef");
        assert_eq!(from_wide(&buf), "abc");
    }
}
