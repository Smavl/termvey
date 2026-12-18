//! The structured transcript.
//!
//! A [`Document`] is what ended up on screen, as lines of [`Span`]s. A span
//! is a run of text that shares one [`Style`] (parsed colors and attributes),
//! one [`Role`] (prompt, typed command, PS2, or program output) and one step
//! (which command it belongs to). Transforms edit the document; renderers
//! turn it into plain text, ANSI, markdown or JSON. Nothing downstream ever
//! has to parse escape codes again.

use serde::Serialize;
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// PS1, as bash drew it.
    Prompt,
    /// Text the user typed.
    Command,
    /// PS2 (`> `) in front of continuation lines.
    Continuation,
    /// Whatever the command printed (stdout and stderr, as on a terminal).
    Output,
}

/// A terminal color: an xterm palette index (0-7 normal, 8-15 bright,
/// 16-255 extended) or 24-bit RGB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Color {
    Indexed(u8),
    Rgb([u8; 3]),
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Style {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fg: Option<Color>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bg: Option<Color>,
    #[serde(skip_serializing_if = "is_false")]
    pub bold: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub dim: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub italic: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub underline: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub blink: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub inverse: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub hidden: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub strike: bool,
}

impl Style {
    pub fn is_plain(&self) -> bool {
        *self == Style::default()
    }

    /// Apply the parameters of one SGR sequence (`ESC [ params m`).
    pub fn apply_sgr(&mut self, params: &str) {
        let groups: Vec<&str> = if params.is_empty() {
            vec!["0"]
        } else {
            params.split(';').collect()
        };
        let num = |s: Option<&&str>| s.and_then(|s| s.parse::<u16>().ok());
        let mut i = 0;
        while i < groups.len() {
            let g = groups[i];
            i += 1;
            if g.contains(':') {
                // ITU form: 38:5:n, 38:2:[cs]:r:g:b, 4:x
                let sub: Vec<u16> = g.split(':').map(|s| s.parse().unwrap_or(0)).collect();
                match sub[0] {
                    38 | 48 => {
                        let c = match sub.get(1) {
                            Some(5) => sub.get(2).map(|&n| Color::Indexed(n as u8)),
                            Some(2) => {
                                let v = &sub[2..];
                                let rgb = if v.len() >= 4 { &v[1..4] } else { v };
                                (rgb.len() >= 3)
                                    .then(|| Color::Rgb([rgb[0] as u8, rgb[1] as u8, rgb[2] as u8]))
                            }
                            _ => None,
                        };
                        if sub[0] == 38 {
                            self.fg = c
                        } else {
                            self.bg = c
                        }
                    }
                    4 => self.underline = sub.get(1).copied().unwrap_or(1) != 0,
                    _ => {}
                }
                continue;
            }
            let Some(n) = (if g.is_empty() {
                Some(0)
            } else {
                g.parse::<u16>().ok()
            }) else {
                continue;
            };
            match n {
                0 => *self = Style::default(),
                1 => self.bold = true,
                2 => self.dim = true,
                3 => self.italic = true,
                4 | 21 => self.underline = true,
                5 | 6 => self.blink = true,
                7 => self.inverse = true,
                8 => self.hidden = true,
                9 => self.strike = true,
                22 => {
                    self.bold = false;
                    self.dim = false
                }
                23 => self.italic = false,
                24 => self.underline = false,
                25 => self.blink = false,
                27 => self.inverse = false,
                28 => self.hidden = false,
                29 => self.strike = false,
                30..=37 => self.fg = Some(Color::Indexed((n - 30) as u8)),
                39 => self.fg = None,
                40..=47 => self.bg = Some(Color::Indexed((n - 40) as u8)),
                49 => self.bg = None,
                90..=97 => self.fg = Some(Color::Indexed((n - 90 + 8) as u8)),
                100..=107 => self.bg = Some(Color::Indexed((n - 100 + 8) as u8)),
                38 | 48 | 58 => {
                    let c = match num(groups.get(i)) {
                        Some(5) => {
                            let c = num(groups.get(i + 1)).map(|v| Color::Indexed(v as u8));
                            i += 2;
                            c
                        }
                        Some(2) => {
                            let c = match (
                                num(groups.get(i + 1)),
                                num(groups.get(i + 2)),
                                num(groups.get(i + 3)),
                            ) {
                                (Some(r), Some(g), Some(b)) => {
                                    Some(Color::Rgb([r as u8, g as u8, b as u8]))
                                }
                                _ => None,
                            };
                            i += 4;
                            c
                        }
                        _ => None,
                    };
                    match n {
                        38 => self.fg = c,
                        48 => self.bg = c,
                        _ => {} // underline color: not modelled
                    }
                }
                _ => {}
            }
        }
    }

    /// One SGR sequence that sets exactly this style from any state.
    pub fn to_sgr(&self) -> String {
        fn color(c: Color, base: u16) -> String {
            match c {
                Color::Indexed(n) if n < 8 => (base + n as u16).to_string(),
                Color::Indexed(n) if n < 16 => (base + 60 + n as u16 - 8).to_string(),
                Color::Indexed(n) => format!("{};5;{n}", base + 8),
                Color::Rgb([r, g, b]) => format!("{};2;{r};{g};{b}", base + 8),
            }
        }
        let mut p = vec!["0".to_string()];
        for (on, code) in [
            (self.bold, "1"),
            (self.dim, "2"),
            (self.italic, "3"),
            (self.underline, "4"),
            (self.blink, "5"),
            (self.inverse, "7"),
            (self.hidden, "8"),
            (self.strike, "9"),
        ] {
            if on {
                p.push(code.to_string());
            }
        }
        if let Some(c) = self.fg {
            p.push(color(c, 30));
        }
        if let Some(c) = self.bg {
            p.push(color(c, 40));
        }
        format!("\x1b[{}m", p.join(";"))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Span {
    pub text: String,
    pub role: Role,
    /// Index of the command this belongs to. The prompt shown before command
    /// `i` has step `i`; a final prompt has step `steps.len()`.
    pub step: usize,
    #[serde(skip_serializing_if = "Style::is_plain")]
    pub style: Style,
}

impl Span {
    fn same_kind(&self, o: &Span) -> bool {
        self.role == o.role && self.step == o.step && self.style == o.style
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Line {
    pub spans: Vec<Span>,
    /// Role and step that were active when the line ended. This is what
    /// places a line with no text (a blank output line) in the right step.
    #[serde(skip)]
    pub context: Option<(Role, usize)>,
}

impl Line {
    pub fn text(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }

    /// Byte range of each span within `text()`.
    pub fn span_ranges(&self) -> Vec<Range<usize>> {
        let mut pos = 0;
        self.spans
            .iter()
            .map(|s| {
                let r = pos..pos + s.text.len();
                pos = r.end;
                r
            })
            .collect()
    }

    /// Spans overlapping a byte range of `text()`.
    pub fn spans_in(&self, r: &Range<usize>) -> impl Iterator<Item = &Span> {
        let r = r.clone();
        self.spans
            .iter()
            .zip(self.span_ranges())
            .filter(move |(_, sr)| sr.start < r.end.max(r.start + 1) && r.start < sr.end)
            .map(|(s, _)| s)
    }

    /// Replace byte ranges of `text()`. Replacement text takes the style,
    /// role and step of the span where its range starts. Overlapping edits
    /// after the first are ignored.
    pub fn rewrite(&mut self, mut edits: Vec<(Range<usize>, String)>) {
        if edits.is_empty() || self.spans.is_empty() {
            return;
        }
        edits.sort_by_key(|e| e.0.start);
        let text = self.text();
        let mut owner: Vec<usize> = Vec::with_capacity(text.len());
        for (i, s) in self.spans.iter().enumerate() {
            owner.extend(std::iter::repeat_n(i, s.text.len()));
        }
        let last = self.spans.len() - 1;
        let mut new_text = String::new();
        let mut new_owner = Vec::new();
        let mut pos = 0;
        for (r, rep) in edits {
            if r.start < pos || r.end > text.len() || r.start > r.end {
                continue;
            }
            new_text.push_str(&text[pos..r.start]);
            new_owner.extend_from_slice(&owner[pos..r.start]);
            let o = owner.get(r.start).copied().unwrap_or(last);
            new_text.push_str(&rep);
            new_owner.extend(std::iter::repeat_n(o, rep.len()));
            pos = r.end;
        }
        new_text.push_str(&text[pos..]);
        new_owner.extend_from_slice(&owner[pos..]);

        let mut spans: Vec<Span> = Vec::new();
        let mut start = 0;
        for i in 1..=new_text.len() {
            if i == new_text.len() || new_owner[i] != new_owner[start] {
                let src = &self.spans[new_owner[start]];
                let piece = Span {
                    text: new_text[start..i].to_string(),
                    role: src.role,
                    step: src.step,
                    style: src.style,
                };
                match spans.last_mut() {
                    Some(prev) if prev.same_kind(&piece) => prev.text.push_str(&piece.text),
                    _ => spans.push(piece),
                }
                start = i;
            }
        }
        self.spans = spans;
    }

    /// Replace every occurrence of `from` whose spans all satisfy `keep`.
    pub fn replace_where(&mut self, from: &str, to: &str, keep: impl Fn(&Span) -> bool) -> usize {
        if from.is_empty() {
            return 0;
        }
        let text = self.text();
        let edits: Vec<_> = text
            .match_indices(from)
            .map(|(i, _)| i..i + from.len())
            .filter(|r| self.spans_in(r).all(&keep))
            .map(|r| (r, to.to_string()))
            .collect();
        let n = edits.len();
        self.rewrite(edits);
        n
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct StepInfo {
    pub command: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
}

/// Where a prompt was drawn. Kept out of serialized output on purpose: it
/// is exactly what path redaction is meant to hide.
#[derive(Debug, Clone, Default)]
pub struct PromptInfo {
    pub pwd: String,
    pub home: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// A command exited the shell; later commands were not run.
    ShellExited,
    /// `fail_fast` stopped the run after a non-zero exit.
    FailFast,
}

#[derive(Debug, Clone, Serialize)]
pub struct Document {
    pub steps: Vec<StepInfo>,
    #[serde(skip)]
    pub prompts: Vec<PromptInfo>,
    pub lines: Vec<Line>,
    /// Whether the last line ends with a newline (false when it ends on a prompt).
    pub trailing_newline: bool,
    pub stop_reason: Option<StopReason>,
    /// How many commands were given (more than `steps.len()` if stopped early).
    pub commands_given: usize,
    /// Redaction that did not fully take (see `transform::leaks`).
    pub warnings: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(text: &str, role: Role) -> Span {
        Span {
            text: text.into(),
            role,
            step: 0,
            style: Style::default(),
        }
    }

    #[test]
    fn sgr_roundtrip() {
        let mut s = Style::default();
        s.apply_sgr("1;38;5;208;48;2;1;2;3");
        assert!(s.bold);
        assert_eq!(s.fg, Some(Color::Indexed(208)));
        assert_eq!(s.bg, Some(Color::Rgb([1, 2, 3])));
        let mut t = Style::default();
        t.apply_sgr(&s.to_sgr()[2..s.to_sgr().len() - 1]);
        assert_eq!(s, t);
        s.apply_sgr("");
        assert!(s.is_plain());
    }

    #[test]
    fn rewrite_across_spans_keeps_styles() {
        let mut bold = span("/home/", Role::Output);
        bold.style.bold = true;
        let mut l = Line {
            spans: vec![bold, span("me/x", Role::Output)],
            context: None,
        };
        assert_eq!(l.replace_where("/home/me", "~", |_| true), 1);
        assert_eq!(l.text(), "~/x");
        assert!(l.spans[0].style.bold);
        assert_eq!(l.spans[0].text, "~");
        assert_eq!(l.spans[1].text, "/x");
    }

    #[test]
    fn replace_respects_role_filter() {
        let mut l = Line {
            spans: vec![span("me$ ", Role::Prompt), span("echo me", Role::Command)],
            context: None,
        };
        l.replace_where("me", "X", |s| s.role == Role::Prompt);
        assert_eq!(l.text(), "X$ echo me");
    }
}
