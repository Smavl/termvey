//! Edits applied to a [`Document`] after capture and before rendering.
//!
//! Each transform targets structure, not raw bytes: a role (only the prompt,
//! only output), a step, or a token kind. New output rules go here as one
//! more `Transform` added to [`pipeline`].

use crate::config::{PathStyle, Settings};
use crate::doc::{Document, Role};
use crate::tokens::{TokenKind, tokenize};

pub trait Transform {
    fn apply(&self, doc: &mut Document);
}

/// Hide or shorten the working directory in prompts.
///
/// `\w`/`\W` are already rewritten inside bash before the prompt is
/// expanded; this catches prompts that print the directory some other way
/// (`$(pwd)`, starship, ...), by matching the literal path in prompt spans.
pub struct PromptPath {
    pub style: PathStyle,
    pub placeholder: String,
}

impl Transform for PromptPath {
    fn apply(&self, doc: &mut Document) {
        if self.style == PathStyle::Keep {
            return;
        }
        let prompts = doc.prompts.clone();
        for line in &mut doc.lines {
            let mut steps: Vec<usize> = line
                .spans
                .iter()
                .filter(|s| s.role == Role::Prompt)
                .map(|s| s.step)
                .collect();
            steps.dedup();
            for step in steps {
                let Some(p) = prompts.get(step) else { continue };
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
                let in_prompt = |s: &crate::doc::Span| s.role == Role::Prompt && s.step == step;
                line.replace_where(&p.pwd, &repl, in_prompt);
                if let Some(tilde) = tilde.filter(|t| *t != repl) {
                    line.replace_where(&tilde, &repl, in_prompt);
                }
            }
        }
    }
}

/// Replace every token of the given kinds in commands and output.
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
            let edits: Vec<_> = tokenize(&line.text())
                .into_iter()
                .filter(|t| self.kinds.contains(&t.kind))
                .filter(|t| {
                    line.spans_in(&t.range())
                        .all(|s| matches!(s.role, Role::Command | Role::Output))
                })
                .map(|t| (t.range(), self.with.clone()))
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
