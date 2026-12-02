//! HTTPS client on top of WinHTTP (ships with Windows: OS certificate store, OS proxy
//! settings, no bundled TLS stack, which is what keeps the EXE small).

use crate::win::wide;
use crate::Policy;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Networking::WinHttp::*;

const USER_AGENT: &str = concat!("ModUpdater/", env!("CARGO_PKG_VERSION"));
const MAX_REDIRECTS: u32 = 5;

#[derive(Debug, PartialEq)]
pub struct Url {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

pub fn parse_url(s: &str) -> Result<Url, String> {
    if s.chars().any(|c| c <= ' ' || !c.is_ascii()) {
        return Err("URL contains whitespace or non-ASCII characters".into());
    }
    let lower = s.to_ascii_lowercase();
    let (secure, rest) = if lower.starts_with("https://") {
        (true, &s[8..])
    } else if lower.starts_with("http://") {
        (false, &s[7..])
    } else {
        return Err(format!("only http(s) URLs are supported: {s}"));
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let mut path = rest[end..].to_string();
    if let Some(i) = path.find('#') {
        path.truncate(i);
    }
    if path.is_empty() || path.starts_with('?') {
        path.insert(0, '/');
    }
    if authority.contains('@') {
        return Err("credentials in URL are not allowed".into());
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (
            h,
            p.parse::<u16>().map_err(|_| format!("bad port in URL: {s}"))?,
        ),
        None => (authority, if secure { 443 } else { 80 }),
    };
    if host.is_empty() || !host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_') {
        return Err(format!("bad host in URL: {s}"));
    }
    Ok(Url { secure, host: host.to_ascii_lowercase(), port, path })
}

fn is_loopback(host: &str) -> bool {
    host == "localhost" || host == "127.0.0.1"
}

fn check_policy(u: &Url, policy: &Policy) -> Result<(), String> {
    if u.secure || (policy.allow_loopback_http && is_loopback(&u.host)) {
        Ok(())
    } else {
        Err(format!("only https URLs are allowed (got http://{})", u.host))
    }
}

/// Validates a URL against the policy without touching the network.
pub fn validate_url(s: &str, policy: &Policy) -> Result<(), String> {
    check_policy(&parse_url(s)?, policy)
}

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

/// Plain words for the WinHTTP codes a home connection actually produces.
fn winhttp_hint(code: u32) -> &'static str {
    match code {
        12002 => "the server took too long to answer",
        12007 => "server name not found: check your internet connection or DNS",
        12029 => "could not connect: check your internet, firewall or antivirus",
        12030 | 12152 => "the connection was interrupted: a firewall, antivirus or proxy may be interfering",
        12156 => "the link redirected too many times",
        12037 | 12038 | 12045 | 12175 => {
            "secure connection failed: check the PC date and time; antivirus HTTPS scanning or a proxy can cause this"
        }
        _ => "network error",
    }
}

fn last_error(what: &str) -> String {
    let code = unsafe { GetLastError() };
    format!("{} ({what} failed, WinHTTP error {code})", winhttp_hint(code))
}

/// GETs `url`, passing body chunks to `sink`. Fails on any non-200 status, on a final URL
/// that violates the policy (a redirect to plain http), and as soon as more than
/// `max_bytes` have arrived.
pub fn fetch(
    url: &str,
    policy: &Policy,
    max_bytes: u64,
    sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let u = parse_url(url)?;
    check_policy(&u, policy)?;
    unsafe {
        let agent = wide(USER_AGENT);
        let session = Handle(WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ));
        if session.0.is_null() {
            return Err(last_error("WinHttpOpen"));
        }
        WinHttpSetTimeouts(session.0, 15_000, 15_000, 30_000, 30_000);

        let host = wide(&u.host);
        let conn = Handle(WinHttpConnect(session.0, host.as_ptr(), u.port, 0));
        if conn.0.is_null() {
            return Err(last_error("connect"));
        }
        let verb = wide("GET");
        let path = wide(&u.path);
        let flags = if u.secure { WINHTTP_FLAG_SECURE } else { 0 };
        let req = Handle(WinHttpOpenRequest(
            conn.0,
            verb.as_ptr(),
            path.as_ptr(),
            null(),
            null(),
            null_mut(),
            flags,
        ));
        if req.0.is_null() {
            return Err(last_error("open request"));
        }
        let redirects: u32 = MAX_REDIRECTS;
        if WinHttpSetOption(
            req.0,
            WINHTTP_OPTION_MAX_HTTP_AUTOMATIC_REDIRECTS,
            &redirects as *const u32 as *const c_void,
            4,
        ) == 0
        {
            return Err(last_error("set redirect limit"));
        }
        let policy_flag: u32 = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
        if WinHttpSetOption(
            req.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &policy_flag as *const u32 as *const c_void,
            4,
        ) == 0
        {
            return Err(last_error("set redirect policy"));
        }

        if WinHttpSendRequest(req.0, null(), 0, null(), 0, 0, 0) == 0 {
            return Err(last_error("send request"));
        }
        if WinHttpReceiveResponse(req.0, null_mut()) == 0 {
            return Err(last_error("receive response"));
        }

        let mut status: u32 = 0;
        let mut len: u32 = 4;
        if WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            &mut status as *mut u32 as *mut c_void,
            &mut len,
            null_mut(),
        ) == 0
        {
            return Err(last_error("read status"));
        }
        if status != 200 {
            return Err(format!("HTTP {status} from {}", u.host));
        }

        // A redirect chain must not have ended on a URL the policy forbids.
        // Fails closed: if the final URL cannot be read, the download is refused.
        let mut buf = vec![0u16; 8192];
        let mut blen: u32 = (buf.len() * 2) as u32;
        if WinHttpQueryOption(
            req.0,
            WINHTTP_OPTION_URL,
            buf.as_mut_ptr() as *mut c_void,
            &mut blen,
        ) == 0
        {
            return Err(last_error("read final URL"));
        }
        let fin = crate::win::from_wide(&buf);
        validate_url(&fin, policy).map_err(|e| format!("redirected to a forbidden URL: {e}"))?;

        let mut clen: u32 = 0;
        let mut l: u32 = 4;
        if WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            &mut clen as *mut u32 as *mut c_void,
            &mut l,
            null_mut(),
        ) != 0
            && clen as u64 > max_bytes
        {
            return Err(format!("response larger than the {max_bytes} byte limit"));
        }

        let mut total: u64 = 0;
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let mut read: u32 = 0;
            if WinHttpReadData(req.0, chunk.as_mut_ptr() as *mut c_void, chunk.len() as u32, &mut read)
                == 0
            {
                return Err(last_error("read body"));
            }
            if read == 0 {
                break;
            }
            total += read as u64;
            if total > max_bytes {
                return Err(format!("response exceeded the {max_bytes} byte limit"));
            }
            sink(&chunk[..read as usize])?;
        }
    }
    Ok(())
}

/// Convenience: whole body in memory (manifest only).
pub fn get_bytes(url: &str, policy: &Policy, max_bytes: u64) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    fetch(url, policy, max_bytes, &mut |c| {
        out.extend_from_slice(c);
        Ok(())
    })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_urls() {
        let u = parse_url("https://mc.sirbepy.dev/updater/manifest.json").unwrap();
        assert_eq!(
            u,
            Url { secure: true, host: "mc.sirbepy.dev".into(), port: 443, path: "/updater/manifest.json".into() }
        );
        let u = parse_url("HTTP://127.0.0.1:8123/a?b=1#frag").unwrap();
        assert_eq!((u.secure, u.port, u.path.as_str()), (false, 8123, "/a?b=1"));
        assert_eq!(parse_url("https://example.com").unwrap().path, "/");
    }

    #[test]
    fn rejects_bad_urls() {
        for bad in [
            "ftp://x.com/a",
            "file:///C:/x",
            "https://user:pw@x.com/a",
            "https:///a",
            "https://x.com:99999/a",
            "https://x .com/a",
            "https://[::1]/a",
            "javascript:alert(1)",
            "",
        ] {
            assert!(parse_url(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn network_codes_are_explained() {
        assert!(winhttp_hint(12007).contains("internet"));
        assert!(winhttp_hint(12175).contains("date and time"));
    }

    #[test]
    fn https_only_loopback_exception() {
        let strict = Policy::default();
        let loose = Policy { allow_loopback_http: true };
        assert!(validate_url("https://example.com/a", &strict).is_ok());
        assert!(validate_url("http://example.com/a", &strict).is_err());
        assert!(validate_url("http://127.0.0.1:1/a", &strict).is_err());
        assert!(validate_url("http://127.0.0.1:1/a", &loose).is_ok());
        assert!(validate_url("http://localhost/a", &loose).is_ok());
        assert!(validate_url("http://example.com/a", &loose).is_err());
        assert!(validate_url("http://127.0.0.1.evil.com/a", &loose).is_err());
    }
}
