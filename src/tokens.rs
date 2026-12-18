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

fn atom(text: &str, mut start: usize, mut end: usize, out: &mut Vec<Token>) {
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
