//! Turn a [`Document`] into text.

use crate::config::{Format, Settings};
use crate::doc::{Document, Role};
use crate::files::{FileBlock, heredoc_file};
use crate::tokens::tokenize;
use serde::Serialize;

pub fn render(doc: &Document, s: &Settings) -> String {
    match s.format {
        Format::Plain => plain(doc),
        Format::Ansi => ansi(doc),
        Format::Markdown => markdown_doc(doc, s),
        Format::Json => pretty(&json(doc)),
        Format::Tokens => pretty(&tokens(doc)),
    }
}

fn pretty(v: &serde_json::Value) -> String {
    let mut s = serde_json::to_string_pretty(v).unwrap_or_default();
    s.push('\n');
    s
}

pub fn plain(doc: &Document) -> String {
    let mut out = doc
        .lines
        .iter()
        .map(|l| l.text())
        .collect::<Vec<_>>()
        .join("\n");
    if doc.trailing_newline && !doc.lines.is_empty() {
        out.push('\n');
    }
    out
}

/// Colors as SGR codes. Each line starts from a reset and ends reset, so any
/// line can be copied on its own and nothing bleeds into what follows.
pub fn ansi(doc: &Document) -> String {
    let mut out = String::new();
    for (i, line) in doc.lines.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let mut colored = false;
        let mut current = crate::doc::Style::default();
        for span in &line.spans {
            if span.style != current {
                out.push_str(&span.style.to_sgr());
                current = span.style;
                colored = true;
            }
            out.push_str(&span.text);
        }
        if colored && !current.is_plain() {
            out.push_str("\x1b[0m");
        }
    }
    if doc.trailing_newline && !doc.lines.is_empty() {
        out.push('\n');
    }
    out
}

/// A fenced code block; the fence grows past any backtick run in `body`.
pub fn fenced(body: &str, lang: &str) -> String {
    let longest = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    let body = if body.ends_with('\n') {
        body.to_string()
    } else {
        format!("{body}\n")
    };
    format!("{fence}{lang}\n{body}{fence}\n")
}

/// Steps that only write a heredoc to a file and print nothing.
pub fn file_steps(doc: &Document) -> Vec<Option<FileBlock>> {
    (0..doc.steps.len())
        .map(|i| {
            heredoc_file(&doc.steps[i].command)
                .filter(|_| role_text(doc, i, Role::Output).trim().is_empty())
        })
        .collect()
}

/// Markdown: one console block, or (with `split_files`) console blocks
/// interleaved with labeled file blocks for heredoc payloads.
pub fn markdown_doc(doc: &Document, s: &Settings) -> String {
    if !s.split_files {
        return fenced(&plain(doc), &s.fence_lang);
    }
    let files = file_steps(doc);
    let mut blocks: Vec<String> = Vec::new();
    let mut console: Vec<String> = Vec::new();
    let mut shown = vec![false; files.len()];
    for line in &doc.lines {
        let step = line
            .spans
            .first()
            .map(|sp| sp.step)
            .or(line.context.map(|(_, st)| st))
            .unwrap_or(0);
        match files.get(step).and_then(|f| f.as_ref()) {
            Some(file) => {
                if !shown[step] {
                    shown[step] = true;
                    if !console.is_empty() {
                        blocks.push(fenced(&console.join("\n"), &s.fence_lang));
                        console.clear();
                    }
                    let mut b = String::new();
                    if !s.file_label.is_empty() {
                        b.push_str(&s.file_label.replace("{name}", &file.name));
                        b.push_str("\n\n");
                    }
                    b.push_str(&fenced(&file.content, &file.lang));
                    blocks.push(b);
                }
            }
            None => console.push(line.text()),
        }
    }
    if !console.is_empty() {
        blocks.push(fenced(&console.join("\n"), &s.fence_lang));
    }
    blocks.join("\n")
}

/// The text of one role within one step, as plain lines.
pub fn role_text(doc: &Document, step: usize, role: Role) -> String {
    let mut parts: Vec<String> = Vec::new();
    for line in &doc.lines {
        let t: String = line
            .spans
            .iter()
            .filter(|s| s.step == step && s.role == role)
            .map(|s| s.text.as_str())
            .collect();
        // A continuation line (PS2) belongs to the command even when the
        // typed part of it is empty, e.g. a blank line inside a heredoc.
        let ours = |r: Role, st: usize| {
            st == step && (r == role || (role == Role::Command && r == Role::Continuation))
        };
        let has = if line.spans.is_empty() {
            line.context.is_some_and(|(r, st)| ours(r, st))
        } else {
            line.spans.iter().any(|s| ours(s.role, s.step))
        };
        if has {
            parts.push(t);
        }
    }
    let mut t = parts.join("\n");
    // Output lines that ended with a newline keep it.
    if role == Role::Output && !t.is_empty() {
        let last_line_is_ours = doc
            .lines
            .iter()
            .rposition(|l| l.spans.iter().any(|s| s.step == step && s.role == role));
        let ends_line = last_line_is_ours.is_some_and(|i| {
            let l = &doc.lines[i];
            let tail_ours = l
                .spans
                .last()
                .is_some_and(|s| s.step == step && s.role == role);
            tail_ours && (i + 1 < doc.lines.len() || doc.trailing_newline)
        });
        if ends_line {
            t.push('\n');
        }
    }
    t
}

#[derive(Serialize)]
pub struct StepView {
    pub index: usize,
    pub prompt: String,
    pub command: String,
    pub output: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    /// Set when the command writes a file from a heredoc.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<FileBlock>,
}

pub fn steps(doc: &Document) -> Vec<StepView> {
    let files = file_steps(doc);
    doc.steps
        .iter()
        .enumerate()
        .map(|(i, st)| StepView {
            file: files[i].clone(),
            index: i,
            prompt: role_text(doc, i, Role::Prompt),
            command: st.command.clone(),
            output: role_text(doc, i, Role::Output),
            exit_code: st.exit_code,
            timed_out: st.timed_out,
        })
        .collect()
}

pub fn json(doc: &Document) -> serde_json::Value {
    serde_json::json!({
        "shell": "bash",
        "steps": steps(doc),
        "stop_reason": doc.stop_reason,
        "commands_given": doc.commands_given,
        "warnings": doc.warnings,
        "transcript": plain(doc),
    })
}

pub fn tokens(doc: &Document) -> serde_json::Value {
    let lines: Vec<_> = doc
        .lines
        .iter()
        .map(|l| {
            let text = l.text();
            serde_json::json!({
                "text": text,
                "spans": l.spans,
                "tokens": tokenize(&text),
            })
        })
        .collect();
    serde_json::json!({
        "shell": "bash",
        "steps": doc.steps,
        "stop_reason": doc.stop_reason,
        "commands_given": doc.commands_given,
        "trailing_newline": doc.trailing_newline,
        "warnings": doc.warnings,
        "lines": lines,
    })
}
