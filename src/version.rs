use std::cmp::Ordering;

/// Compares dotted versions such as `1.9.8`, `1.10.0` or `2.0.0-beta.1`.
/// A pre-release (`-...`) sorts below the same release; build metadata (`+...`) is ignored.
pub fn compare(a: &str, b: &str) -> Ordering {
    let (ca, pa) = split(a);
    let (cb, pb) = split(b);
    let n = ca.len().max(cb.len());
    for i in 0..n {
        let x = ca.get(i).copied().unwrap_or(0);
        let y = cb.get(i).copied().unwrap_or(0);
        match x.cmp(&y) {
            Ordering::Equal => {}
            o => return o,
        }
    }
    match (pa, pb) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => compare_pre(&x, &y),
    }
}

fn split(v: &str) -> (Vec<u64>, Option<String>) {
    let v = v.trim();
    let v = v.strip_prefix(['v', 'V']).unwrap_or(v);
    let v = v.split('+').next().unwrap_or(v);
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => (c, Some(p.to_string())),
        None => (v, None),
    };
    let nums = core
        .split('.')
        .map(|s| {
            let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse::<u64>().unwrap_or(0)
        })
        .collect();
    (nums, pre)
}

fn compare_pre(a: &str, b: &str) -> Ordering {
    let mut ia = a.split('.');
    let mut ib = b.split('.');
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let o = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(p), Ok(q)) => p.cmp(&q),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    _ => x.cmp(y),
                };
                if o != Ordering::Equal {
                    return o;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Ordering::*;

    #[test]
    fn numeric_not_lexicographic() {
        assert_eq!(compare("1.10.0", "1.9.8"), Greater);
        assert_eq!(compare("1.9.8", "1.9.10"), Less);
    }

    #[test]
    fn equal_and_padding() {
        assert_eq!(compare("1.9.8", "1.9.8"), Equal);
        assert_eq!(compare("1.9", "1.9.0"), Equal);
        assert_eq!(compare("v2.0.0", "2.0.0"), Equal);
    }

    #[test]
    fn prerelease_below_release() {
        assert_eq!(compare("2.0.0-beta.1", "2.0.0"), Less);
        assert_eq!(compare("2.0.0-beta.2", "2.0.0-beta.10"), Less);
        assert_eq!(compare("2.0.0-alpha", "2.0.0-beta"), Less);
    }

    #[test]
    fn build_metadata_ignored() {
        assert_eq!(compare("1.0.0+abc", "1.0.0+xyz"), Equal);
    }
}
