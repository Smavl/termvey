//! A small terminal emulator: raw bytes in, [`Line`]s of styled spans out.
//!
//! It handles what changes how a line looks once it is done: carriage
//! returns, backspaces, tabs, erase-line and cursor-column codes, so progress
//! bars collapse to their final state. Colors (SGR) become [`Style`]s. Other
//! escape sequences (window titles, OSC marks, cursor visibility) are dropped.
//! Every cell remembers the role and step that was active when it was
//! written, so the document knows what is prompt, command and output.

use crate::doc::{Line, Role, Span, Style};

#[derive(Clone, Copy)]
struct Cell {
    ch: char,
    style: Style,
    role: Role,
    step: usize,
}

pub struct Screen {
    lines: Vec<Line>,
    row: Vec<Cell>,
    cursor: usize,
    style: Style,
    role: Role,
    step: usize,
}

impl Default for Screen {
    fn default() -> Self {
        Self::new()
    }
}

impl Screen {
    pub fn new() -> Self {
        Screen {
            lines: Vec::new(),
            row: Vec::new(),
            cursor: 0,
            style: Style::default(),
            role: Role::Output,
            step: 0,
        }
    }

    /// True when nothing has been written on the current line yet.
    pub fn at_line_start(&self) -> bool {
        self.row.is_empty()
    }

    /// Tag everything written from now on.
    pub fn set_context(&mut self, role: Role, step: usize) {
        self.role = role;
        self.step = step;
    }

    fn blank(&self) -> Cell {
        Cell {
            ch: ' ',
            style: Style::default(),
            role: self.role,
            step: self.step,
        }
    }

    fn put(&mut self, ch: char) {
        let cell = Cell {
            ch,
            style: self.style,
            role: self.role,
            step: self.step,
        };
        if self.cursor < self.row.len() {
            self.row[self.cursor] = cell;
        } else {
            while self.row.len() < self.cursor {
                self.row.push(self.blank());
            }
            self.row.push(cell);
        }
        self.cursor += 1;
    }

    fn end_line(&mut self, newline: bool) -> Line {
        let mut end = self.row.len();
        if newline {
            // Copying from a terminal drops trailing blanks.
            while end > 0 {
                let c = &self.row[end - 1];
                if c.ch == ' ' && c.style.bg.is_none() && !c.style.inverse {
                    end -= 1;
                } else {
                    break;
                }
            }
        }
        let mut spans: Vec<Span> = Vec::new();
        for c in &self.row[..end] {
            match spans.last_mut() {
                Some(s) if s.role == c.role && s.step == c.step && s.style == c.style => {
                    s.text.push(c.ch)
                }
                _ => spans.push(Span {
                    text: c.ch.to_string(),
                    role: c.role,
                    step: c.step,
                    style: c.style,
                }),
            }
        }
        self.row.clear();
        self.cursor = 0;
        Line {
            spans,
            context: Some((self.role, self.step)),
        }
    }

    fn csi(&mut self, params: &str, fin: char) {
        if params.starts_with(['?', '>', '<', '=']) {
            return;
        }
        let n = |d: usize| {
            params
                .split(';')
                .next()
                .and_then(|p| p.parse().ok())
                .unwrap_or(d)
        };
        match fin {
            'm' => self.style.apply_sgr(params),
            'K' => match n(0) {
                0 => self.row.truncate(self.cursor),
                1 => {
                    let b = self.blank();
                    for c in self.row.iter_mut().take(self.cursor + 1) {
                        *c = b;
                    }
                }
                _ => self.row.clear(),
            },
            'G' => self.cursor = n(1).saturating_sub(1),
            'C' => self.cursor += n(1).max(1),
            'D' => self.cursor = self.cursor.saturating_sub(n(1).max(1)),
            _ => {}
        }
    }

    pub fn feed(&mut self, raw: &str) {
        let chars: Vec<char> = raw.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            i += 1;
            match c {
                '\x1b' => match chars.get(i) {
                    Some('[') => {
                        i += 1;
                        let start = i;
                        while i < chars.len() && !('\x40'..='\x7e').contains(&chars[i]) {
                            i += 1;
                        }
                        if i < chars.len() {
                            let params: String = chars[start..i].iter().collect();
                            let fin = chars[i];
                            i += 1;
                            self.csi(&params, fin);
                        }
                    }
                    Some(']' | 'P' | '_' | '^') => {
                        // OSC/DCS/APC/PM: skip to BEL or ESC \
                        i += 1;
                        while i < chars.len() {
                            if chars[i] == '\x07' {
                                i += 1;
                                break;
                            }
                            if chars[i] == '\x1b' && chars.get(i + 1) == Some(&'\\') {
                                i += 2;
                                break;
                            }
                            i += 1;
                        }
                    }
                    Some('(' | ')' | '*' | '+' | '#') => i += 2,
                    Some(_) => i += 1,
                    None => {}
                },
                '\r' => self.cursor = 0,
                '\n' => {
                    let l = self.end_line(true);
                    self.lines.push(l);
                }
                '\x08' => self.cursor = self.cursor.saturating_sub(1),
                '\t' => {
                    let stop = (self.cursor / 8 + 1) * 8;
                    while self.cursor < stop {
                        self.put(' ');
                    }
                }
                c if (c as u32) < 0x20 || c == '\x7f' => {}
                c => self.put(c),
            }
        }
    }

    /// The finished lines, and whether the last one ended with a newline.
    pub fn finish(mut self) -> (Vec<Line>, bool) {
        if self.row.is_empty() {
            let had_lines = !self.lines.is_empty();
            (self.lines, had_lines)
        } else {
            let l = self.end_line(false);
            self.lines.push(l);
            (self.lines, false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(raw: &str) -> String {
        let mut s = Screen::new();
        s.feed(raw);
        let (lines, nl) = s.finish();
        let mut t = lines
            .iter()
            .map(|l| l.text())
            .collect::<Vec<_>>()
            .join("\n");
        if nl {
            t.push('\n');
        }
        t
    }

    #[test]
    fn carriage_return_and_erase() {
        assert_eq!(plain("10%\r50%\r\x1b[2Kdone\r\n"), "done\n");
        assert_eq!(plain("abc\x08\x08X\n"), "aXc\n");
        assert_eq!(plain("\x1b]0;title\x07ok   \r\n"), "ok\n");
    }

    #[test]
    fn styles_and_roles() {
        let mut s = Screen::new();
        s.set_context(Role::Prompt, 0);
        s.feed("\x1b[1;32m$\x1b[0m ");
        s.set_context(Role::Command, 0);
        s.feed("ls\n");
        let (lines, _) = s.finish();
        let sp = &lines[0].spans;
        assert_eq!(sp[0].text, "$");
        assert!(sp[0].style.bold);
        assert_eq!(sp[1].text, " ");
        assert_eq!(sp[2].role, Role::Command);
    }
}
