//! Edits applied to a [`Document`] after capture and before rendering.
//!
//! Each transform targets structure, not raw bytes: a role (only the prompt,
//! only output), a step, or a token kind. New output rules go here as one
//! more `Transform` added to [`pipeline`]. After the pipeline, [`leaks`]
//! re-checks the result so redaction failures are reported, not silent.

use crate::config::{PathStyle, Settings};
use crate::doc::{Document, Line, Role, Span};
use crate::session::PATH_SENTINEL;
use crate::tokens::{TokenKind, scan_sensitive, tokenize};
use std::ops::Range;

pub trait Transform {
    fn apply(&self, doc: &mut Document);
}

/// Hide or shorten the working directory in prompts.
///
/// With `hide`, bash puts [`PATH_SENTINEL`] where `\w`/`\W` were. This
/// also catches prompts that print the directory some other way (`$(pwd)`,
/// starship, ...) by matching the literal path in prompt spans. With an
/// empty placeholder, the separator next to the path goes too, so
/// `[me@box:~/x]$` becomes `[me@box]$`, not `[me@box:]$`.
pub struct PromptPath {
    pub style: PathStyle,
    pub placeholder: String,
}

/// Widen a removed range so the prompt doesn't keep a dangling separator.
fn eat_separator(text: &str, r: Range<usize>) -> Range<usize> {
    let before = text[..r.start].chars().next_back();
    let after = text[r.end..].chars().next();
    match (before, after) {
        (Some(':'), _) => r.start - 1..r.end,
        (Some(' '), None | Some(' ' | ']' | ')' | '}')) => r.start - 1..r.end,
        (None | Some('[' | '(' | '{'), Some(' ')) => r.start..r.end + 1,
        _ => r,
    }
}

impl PromptPath {
    fn ranges(
        &self,
        line: &Line,
        doc_prompts: &[crate::doc::PromptInfo],
    ) -> Vec<(Range<usize>, String)> {
        let text = line.text();
        let mut out: Vec<(Range<usize>, String)> = Vec::new();
        let prompt_of = |step: usize| move |s: &Span| s.role == Role::Prompt && s.step == step;

        for (i, _) in text.match_indices(PATH_SENTINEL) {
            let r = i..i + PATH_SENTINEL.len();
            out.push((r, self.placeholder.clone()));
        }

        let mut steps: Vec<usize> = line
            .spans
            .iter()
            .filter(|s| s.role == Role::Prompt)
            .map(|s| s.step)
            .collect();
        steps.dedup();
        for step in steps {
            let Some(p) = doc_prompts.get(step) else {
                continue;
            };
            if p.pwd.is_empty() || p.pwd == "/" {
                continue;
            }
            let tilde = (!p.home.is_empty() && p.home != "/")
                .then(|| p.pwd.strip_prefix(&p.home))
                .flatten()
                .filter(|rest| rest.is_empty() || rest.starts_with('/'))
                .map(|rest| format!("~{rest}"));
            let repl = match self.style {
                PathStyle::Hide => self.placeholder.clone(),
                _ if tilde.as_deref() == Some("~") => "~".to_string(),
                _ => p.pwd.rsplit('/').next().unwrap_or_default().to_string(),
            };
            let mut needles = vec![p.pwd.clone()];
            needles.extend(tilde.filter(|t| *t != repl));
            for needle in needles {
                for (i, _) in text.match_indices(needle.as_str()) {
                    let r = i..i + needle.len();
                    if line.spans_in(&r).all(prompt_of(step)) {
                        out.push((r, repl.clone()));
                    }
                }
            }
        }

        if self.style == PathStyle::Hide && self.placeholder.is_empty() {
            for e in &mut out {
                let wider = eat_separator(&text, e.0.clone());
                // never eat into a command or output
                if line.spans_in(&wider).all(|s| s.role == Role::Prompt) {
                    e.0 = wider;
                }
            }
        }
        out
    }
}

impl Transform for PromptPath {
    fn apply(&self, doc: &mut Document) {
        if self.style == PathStyle::Keep {
            return;
        }
        let prompts = doc.prompts.clone();
        for line in &mut doc.lines {
            let edits = self.ranges(line, &prompts);
            line.rewrite(edits);
        }
    }
}

/// Byte ranges in `text` that hold a value of one of `kinds`. Tokens give
/// the structure; for IPv4 and email there is also a scan of the raw text,
/// so a value glued to other text (`ip=1.2.3.4\n`, `host:1.2.3.4`,
/// `http://1.2.3.4/`, `me@1.2.3.4`) is found too.
pub fn find_kinds(text: &str, kinds: &[TokenKind]) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = tokenize(text)
        .into_iter()
        .filter(|t| kinds.contains(&t.kind))
        .map(|t| t.range())
        .collect();
    ranges.extend(
        scan_sensitive(text)
            .into_iter()
            .filter(|(k, _)| kinds.contains(k))
            .map(|(_, r)| r),
    );
    ranges.sort_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
    ranges
}

/// Replace every value of the given kinds: prompt, commands and output.
pub struct Mask {
    pub kinds: Vec<TokenKind>,
    pub with: String,
}

impl Transform for Mask {
    fn apply(&self, doc: &mut Document) {
        if self.kinds.is_empty() {
            return;
        }
        for line in &mut doc.lines {
            let edits = find_kinds(&line.text(), &self.kinds)
                .into_iter()
                .map(|r| (r, self.with.clone()))
                .collect();
            line.rewrite(edits);
        }
    }
}

/// Literal replacement everywhere: prompts, commands, output.
pub struct Replace {
    pub from: String,
    pub to: String,
}

impl Transform for Replace {
    fn apply(&self, doc: &mut Document) {
        for line in &mut doc.lines {
            line.replace_where(&self.from, &self.to, |_| true);
        }
    }
}

/// The transforms the settings ask for, in order. User replacements run
/// last so they always have the final word.
pub fn pipeline(s: &Settings) -> Vec<Box<dyn Transform>> {
    let mut t: Vec<Box<dyn Transform>> = vec![Box::new(PromptPath {
        style: s.path,
        placeholder: s.path_placeholder.clone(),
    })];
    if !s.mask.is_empty() {
        t.push(Box::new(Mask {
            kinds: s.mask.clone(),
            with: s.mask_with.clone(),
        }));
    }
    for (from, to) in &s.replace {
        t.push(Box::new(Replace {
            from: from.clone(),
            to: to.clone(),
        }));
    }
    t
}

/// Re-check a redacted document: anything the settings asked to hide that
/// is still visible. Line numbers are 1-based in the rendered transcript.
pub fn leaks(doc: &Document, s: &Settings) -> Vec<String> {
    let mut found = Vec::new();
    let hidden_dirs: Vec<&str> = if s.path == PathStyle::Hide {
        let mut d: Vec<&str> = doc
            .prompts
            .iter()
            .map(|p| p.pwd.as_str())
            .filter(|p| p.len() > 1)
            .collect();
        d.sort();
        d.dedup();
        d
    } else {
        Vec::new()
    };
    for (n, line) in doc.lines.iter().enumerate() {
        let n = n + 1;
        let text = line.text();
        for (from, to) in &s.replace {
            if !to.contains(from.as_str()) && text.contains(from.as_str()) {
                found.push(format!("line {n}: replace {from:?} still matches"));
            }
        }
        for r in find_kinds(&text, &s.mask) {
            if text[r.clone()] != s.mask_with {
                let kind = s
                    .mask
                    .iter()
                    .map(|k| format!("{k:?}").to_lowercase())
                    .collect::<Vec<_>>()
                    .join("/");
                found.push(format!(
                    "line {n}: unmasked {kind} value at column {}",
                    r.start + 1
                ));
            }
        }
        if text.contains(PATH_SENTINEL) {
            found.push(format!("line {n}: internal path marker left in the prompt"));
        }
        for dir in &hidden_dirs {
            let in_prompt = text.match_indices(dir).any(|(i, _)| {
                line.spans_in(&(i..i + dir.len()))
                    .any(|sp| sp.role == Role::Prompt)
            });
            if in_prompt {
                found.push(format!(
                    "line {n}: the hidden working directory is still in the prompt"
                ));
            } else if text.contains(dir) {
                found.push(format!(
                    "line {n}: the working directory hidden from the prompt appears in a command or output (add a replace if it should go)"
                ));
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separator_rules() {
        let cut = |t: &str| {
            let i = t.find("PATH").unwrap();
            let r = eat_separator(t, i..i + 4);
            format!("{}{}", &t[..r.start], &t[r.end..])
        };
        assert_eq!(cut("[me@box:PATH]$ "), "[me@box]$ ");
        assert_eq!(cut("me@box PATH $ "), "me@box $ ");
        assert_eq!(cut("[me@box PATH]$ "), "[me@box]$ ");
        assert_eq!(cut("PATH $ "), "$ ");
    }
}
