//! Split line text into typed tokens (paths, URLs, IPs, emails, ...).
//!
//! Heuristic and deliberately simple: it exists so transforms can target
//! "every IPv4 address in the output" instead of exact strings, and so
//! agents can inspect output structurally (`--format tokens`).

use serde::{Deserialize, Serialize};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum TokenKind {
    Space,
    Punct,
    Word,
    Number,
    /// Starts with `/`, `~`, `./` or `../`.
    Path,
    /// `scheme://...`
    Url,
    Email,
    /// Dotted quad, optionally with `:port` or `/cidr`.
    Ipv4,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Token {
    pub kind: TokenKind,
    pub text: String,
    /// Byte offsets in the line's text.
    pub start: usize,
    pub end: usize,
}

impl Token {
    pub fn range(&self) -> Range<usize> {
        self.start..self.end
    }
}

const DELIMS: &[char] = &[
    '=', ',', ';', '(', ')', '[', ']', '{', '}', '<', '>', '"', '\'', '`', '|',
];

pub fn tokenize(text: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut space: Option<bool> = None;
    for (i, ch) in text.char_indices() {
        let sp = ch.is_whitespace();
        match space {
            Some(s) if s != sp => {
                chunk(text, start, i, s, &mut out);
                start = i;
                space = Some(sp);
            }
            None => space = Some(sp),
            _ => {}
        }
    }
    if let Some(s) = space {
        chunk(text, start, text.len(), s, &mut out);
    }
    out
}

fn push(out: &mut Vec<Token>, kind: TokenKind, text: &str, start: usize, end: usize) {
    if start < end {
        out.push(Token {
            kind,
            text: text[start..end].to_string(),
            start,
            end,
        });
    }
}

fn chunk(text: &str, start: usize, end: usize, space: bool, out: &mut Vec<Token>) {
    if space {
        return push(out, TokenKind::Space, text, start, end);
    }
    // URLs first: they contain characters that are delimiters elsewhere.
    let mut pos = start;
    while let Some(rel) = text[pos..end].find("://") {
        let sep = pos + rel;
        let mut s = sep;
        while s > pos {
            let c = text[..s].chars().next_back().unwrap();
            if c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-') {
                s -= c.len_utf8();
            } else {
                break;
            }
        }
        if s == sep {
            // "://" without a scheme
            pieces(text, pos, sep + 3, out);
            pos = sep + 3;
            continue;
        }
        let mut e = sep + 3;
        for c in text[e..end].chars() {
            if matches!(c, '"' | '\'' | '<' | '>' | '`') {
                break;
            }
            e += c.len_utf8();
        }
        while e > sep + 3 {
            let c = text[..e].chars().next_back().unwrap();
            if matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}') {
                e -= 1;
            } else {
                break;
            }
        }
        pieces(text, pos, s, out);
        push(out, TokenKind::Url, text, s, e);
        pos = e;
    }
    pieces(text, pos, end, out);
}

/// Split by delimiters; each delimiter becomes a punct token.
fn pieces(text: &str, start: usize, end: usize, out: &mut Vec<Token>) {
    let mut a = start;
    for (i, c) in text[start..end].char_indices() {
        let i = start + i;
        if DELIMS.contains(&c) {
            atom(text, a, i, out);
            push(out, TokenKind::Punct, text, i, i + c.len_utf8());
            a = i + c.len_utf8();
        }
    }
    atom(text, a, end, out);
}

/// An atom may still hold backslash escapes (`\n` from a printf format)
/// and values glued to other text (`host:10.0.0.1`). Split those out,
/// then classify what is left.
fn atom(text: &str, start: usize, end: usize, out: &mut Vec<Token>) {
    let piece = &text[start..end];
    let mut special: Vec<(TokenKind, Range<usize>)> = Vec::new();
    let mut it = piece.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if c == '\\' {
            let w = it.next().map_or(1, |(_, n)| 1 + n.len_utf8());
            special.push((TokenKind::Punct, start + i..start + i + w));
        }
    }
    special.extend(
        scan_sensitive(piece)
            .into_iter()
            .map(|(k, r)| (k, start + r.start..start + r.end)),
    );
    special.sort_by_key(|(_, r)| r.start);
    let mut pos = start;
    for (kind, r) in special {
        if r.start < pos {
            continue;
        }
        plain_atom(text, pos, r.start, out);
        push(out, kind, text, r.start, r.end);
        pos = r.end;
    }
    plain_atom(text, pos, end, out);
}

fn plain_atom(text: &str, mut start: usize, mut end: usize, out: &mut Vec<Token>) {
    let lead = start;
    while start < end && text[start..].starts_with(':') {
        start += 1;
    }
    push(out, TokenKind::Punct, text, lead, start);
    let tail = end;
    while end > start {
        let c = text[..end].chars().next_back().unwrap();
        if matches!(c, '.' | ':' | '!' | '?') && !text[start..end].chars().all(|c| c == '.') {
            end -= 1;
        } else {
            break;
        }
    }
    if start < end {
        push(out, classify(&text[start..end]), text, start, end);
    }
    push(out, TokenKind::Punct, text, end, tail);
}

fn classify(s: &str) -> TokenKind {
    if s.chars().all(|c| c.is_ascii_punctuation()) && !s.starts_with(['/', '~']) {
        return TokenKind::Punct;
    }
    if is_email(s) {
        return TokenKind::Email;
    }
    if is_ipv4(s) {
        return TokenKind::Ipv4;
    }
    if s.starts_with('/')
        || s == "~"
        || s.starts_with("~/")
        || s.starts_with("./")
        || s.starts_with("../")
    {
        return TokenKind::Path;
    }
    let digits = s.strip_prefix("0x").unwrap_or(s);
    if !digits.is_empty()
        && digits.chars().any(|c| c.is_ascii_digit())
        && (digits.chars().all(|c| c.is_ascii_digit() || c == '.')
            || (s.starts_with("0x") && digits.chars().all(|c| c.is_ascii_hexdigit())))
        && digits.matches('.').count() <= 1
    {
        return TokenKind::Number;
    }
    TokenKind::Word
}

fn boundary_before(b: &[u8], i: usize) -> bool {
    if i == 0 {
        return true;
    }
    let p = b[i - 1];
    if p.is_ascii_digit() || p == b'.' {
        return false;
    }
    if p.is_ascii_alphabetic() {
        // `\n127.0.0.1`: the letter belongs to an escape, not to a word
        return i >= 2 && b[i - 2] == b'\\';
    }
    true
}

/// End of a dotted quad (with optional `:port` or `/cidr`) starting at `i`.
fn ipv4_at(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i;
    for part in 0..4 {
        let s = j;
        while j < b.len() && b[j].is_ascii_digit() && j - s < 3 {
            j += 1;
        }
        if j == s || (j < b.len() && b[j].is_ascii_digit()) {
            return None;
        }
        let n: u16 = std::str::from_utf8(&b[s..j]).ok()?.parse().ok()?;
        if n > 255 {
            return None;
        }
        if part < 3 {
            if j < b.len() && b[j] == b'.' {
                j += 1;
            } else {
                return None;
            }
        }
    }
    if j + 1 < b.len() && b[j] == b'.' && b[j + 1].is_ascii_digit() {
        return None; // 1.2.3.4.5 is not an address
    }
    if j + 1 < b.len() && (b[j] == b':' || b[j] == b'/') && b[j + 1].is_ascii_digit() {
        let mut k = j + 1;
        while k < b.len() && b[k].is_ascii_digit() {
            k += 1;
        }
        let len = k - j - 1;
        if (b[j] == b':' && len <= 5) || (b[j] == b'/' && len <= 2) {
            j = k;
        }
    }
    Some(j)
}

/// IPv4 addresses and emails anywhere in `text`, even glued to other text:
/// `ip=127.0.0.1\n`, `host:10.0.0.9`, `http://10.0.0.1:8080/`, `me@10.0.0.8`.
/// Byte ranges into `text`, sorted by start.
pub fn scan_sensitive(text: &str) -> Vec<(TokenKind, Range<usize>)> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit()
            && boundary_before(b, i)
            && let Some(end) = ipv4_at(b, i)
        {
            out.push((TokenKind::Ipv4, i..end));
            i = end;
            continue;
        }
        i += 1;
    }
    let local = |c: u8| c.is_ascii_alphanumeric() || b"._%+-".contains(&c);
    for (k, _) in text.match_indices('@') {
        let mut l = k;
        while l > 0 && local(b[l - 1]) && !(l >= 2 && b[l - 2] == b'\\') {
            l -= 1;
        }
        while l < k && b[l] == b'.' {
            l += 1;
        }
        let mut r = k + 1;
        while r < b.len() && (b[r].is_ascii_alphanumeric() || b[r] == b'.' || b[r] == b'-') {
            r += 1;
        }
        while r > k + 1 && matches!(b[r - 1], b'.' | b'-') {
            r -= 1;
        }
        if l < k && is_email(&text[l..r]) {
            out.push((TokenKind::Email, l..r));
        }
    }
    out.sort_by_key(|(_, r)| r.start);
    out
}

fn is_email(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && local
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._%+-".contains(c))
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && domain
            .rsplit('.')
            .next()
            .is_some_and(|tld| tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()))
}

fn is_ipv4(s: &str) -> bool {
    let addr = s
        .split_once(['/', ':'])
        .map(|(a, rest)| {
            if rest.chars().all(|c| c.is_ascii_digit()) && !rest.is_empty() {
                a
            } else {
                ""
            }
        })
        .unwrap_or(s);
    let parts: Vec<&str> = addr.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.len() <= 3
                && p.chars().all(|c| c.is_ascii_digit())
                && p.parse::<u16>().is_ok_and(|n| n <= 255)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(s: &str) -> Vec<(TokenKind, String)> {
        tokenize(s)
            .into_iter()
            .filter(|t| t.kind != TokenKind::Space)
            .map(|t| (t.kind, t.text))
            .collect()
    }

    #[test]
    fn classifies() {
        use TokenKind::*;
        assert_eq!(
            kinds("curl -s http://10.0.0.5:8080/a?b=1, cat /etc/passwd."),
            vec![
                (Word, "curl".into()),
                (Word, "-s".into()),
                (Url, "http://10.0.0.5:8080/a?b=1".into()),
                (Punct, ",".into()),
                (Word, "cat".into()),
                (Path, "/etc/passwd".into()),
                (Punct, ".".into()),
            ]
        );
        assert_eq!(
            kinds("from 192.168.1.20:22 user=bob@example.com 42"),
            vec![
                (Word, "from".into()),
                (Ipv4, "192.168.1.20:22".into()),
                (Word, "user".into()),
                (Punct, "=".into()),
                (Email, "bob@example.com".into()),
                (Number, "42".into()),
            ]
        );
    }

    #[test]
    fn embedded_values() {
        let found = |t: &str| -> Vec<String> {
            scan_sensitive(t)
                .into_iter()
                .map(|(_, r)| t[r].to_string())
                .collect()
        };
        assert_eq!(found(r"printf 'ip=127.0.0.1\n'"), ["127.0.0.1"]);
        assert_eq!(found("host:10.0.0.9 me@10.0.0.8"), ["10.0.0.9", "10.0.0.8"]);
        assert_eq!(found("curl http://10.13.37.1:8080/x"), ["10.13.37.1:8080"]);
        assert_eq!(
            found(r"\nbob@example.com v1.2.3.4 1.2.3.4.5 300.1.1.1"),
            ["bob@example.com"]
        );
        assert_eq!(found("net 10.0.0.0/24 ok"), ["10.0.0.0/24"]);
        use TokenKind::*;
        assert_eq!(
            kinds(r"printf 'ip=127.0.0.1\n'"),
            vec![
                (Word, "printf".into()),
                (Punct, "'".into()),
                (Word, "ip".into()),
                (Punct, "=".into()),
                (Ipv4, "127.0.0.1".into()),
                (Punct, r"\n".into()),
                (Punct, "'".into()),
            ]
        );
    }

    #[test]
    fn offsets_cover_the_text() {
        let s = "uid=1000(me) gid=1000(me) groups=1000(me),27(sudo)";
        let toks = tokenize(s);
        let joined: String = toks.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(joined, s);
        for t in &toks {
            assert_eq!(&s[t.range()], t.text);
        }
    }
}
