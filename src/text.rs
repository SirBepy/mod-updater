//! Fitting a failure reason into a tray menu, which cannot wrap lines itself.

/// Word-wraps to at most `max_lines` lines of `width` characters. Long words (paths) are
/// split; text that does not fit ends in `...`.
pub fn wrap(s: &str, width: usize, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in s.split_whitespace() {
        let mut word: Vec<char> = word.chars().collect();
        let used = line.chars().count();
        if used > 0 && used + 1 + word.len() > width {
            lines.push(std::mem::take(&mut line));
        }
        while word.len() > width {
            let rest = word.split_off(width);
            lines.push(word.into_iter().collect());
            word = rest;
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.extend(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        if let Some(last) = lines.last_mut() {
            let keep: String = last.chars().take(width.saturating_sub(3)).collect();
            *last = format!("{keep}...");
        }
    }
    lines
}

/// A single `&` in a menu item would be swallowed as a keyboard accelerator.
pub fn menu_escape(s: &str) -> String {
    s.replace('&', "&&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_and_truncates() {
        assert_eq!(wrap("aaa bbb ccc", 7, 5), ["aaa bbb", "ccc"]);
        assert_eq!(wrap("C:/abcdefghij", 5, 5), ["C:/ab", "cdefg", "hij"]);
        assert_eq!(wrap("one two three four", 5, 2), ["one", "tw..."]);
        assert!(wrap("", 5, 2).is_empty());
        assert_eq!(menu_escape("a & b"), "a && b");
    }
}
