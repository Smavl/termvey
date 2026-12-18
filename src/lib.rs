//! termvey: run commands in the user's real bash and capture the session as
//! it looked on screen.
//!
//! Pipeline: [`session`] drives bash in a pty and returns raw steps →
//! [`build`] feeds them through the [`screen`] emulator into a structured
//! [`doc::Document`] → [`transform`]s apply redaction → [`render`] produces
//! plain/ansi/markdown/json/tokens.

pub mod config;
pub mod doc;
pub mod files;
pub mod mcp;
pub mod render;
pub mod screen;
pub mod script;
pub mod session;
pub mod tokens;
pub mod transform;

use anyhow::Result;
use config::Settings;
use doc::{Document, PromptInfo, Role, StepInfo, StopReason};

/// Run `commands` in one fresh shell session and return the finished,
/// redacted document. `on_step(done, total, step)` is called after each.
pub fn run(
    settings: &Settings,
    commands: &[String],
    mut on_step: impl FnMut(usize, usize, &session::Step),
) -> Result<Document> {
    let mut sess = session::Session::start(settings)?;
    let mut steps = Vec::new();
    let mut stop = None;
    for cmd in commands {
        let Some(step) = sess.run(cmd)? else {
            stop = Some(StopReason::ShellExited);
            break;
        };
        on_step(steps.len() + 1, commands.len(), &step);
        let failed = step.exit_code != Some(0);
        steps.push(step);
        if sess.current_prompt().is_none() {
            stop = Some(StopReason::ShellExited);
            break;
        }
        if failed && settings.fail_fast {
            stop = Some(StopReason::FailFast);
            break;
        }
    }
    if steps.len() == commands.len() && stop == Some(StopReason::FailFast) {
        stop = None; // the failing command was the last one anyway
    }
    let last = sess.current_prompt().cloned();
    drop(sess);

    let mut doc = build(
        &steps,
        last.as_ref(),
        settings.final_prompt,
        settings.prompt_newline,
    );
    doc.stop_reason = stop;
    doc.commands_given = commands.len();
    redact(&mut doc, settings);
    Ok(doc)
}

/// Apply the settings' transforms, then re-derive each step's command from
/// the edited document, so no copy of the unredacted text survives.
pub fn redact(doc: &mut Document, settings: &Settings) {
    for t in transform::pipeline(settings) {
        t.apply(doc);
    }
    for i in 0..doc.steps.len() {
        doc.steps[i].command = render::role_text(doc, i, Role::Command);
    }
    doc.warnings = transform::leaks(doc, settings);
}

/// Feed raw steps through the emulator as one terminal stream, tagging
/// every cell with its role and step.
pub fn build(
    steps: &[session::Step],
    last: Option<&session::Prompt>,
    final_prompt: bool,
    prompt_newline: bool,
) -> Document {
    let mut scr = screen::Screen::new();
    let mut prompts = Vec::new();
    for (i, st) in steps.iter().enumerate() {
        prompts.push(PromptInfo {
            pwd: st.prompt.pwd.clone(),
            home: st.prompt.home.clone(),
        });
        scr.set_context(Role::Prompt, i);
        scr.feed(&st.prompt.ps1);
        for (j, line) in st.command.split('\n').enumerate() {
            if j > 0 {
                scr.feed("\n");
                scr.set_context(Role::Continuation, i);
                scr.feed(&st.prompt.ps2);
            }
            scr.set_context(Role::Command, i);
            scr.feed(line);
        }
        scr.feed("\n");
        scr.set_context(Role::Output, i);
        scr.feed(&st.output);
        if prompt_newline && !scr.at_line_start() && i + 1 < steps.len() + usize::from(final_prompt)
        {
            // advisory-friendly: the next prompt starts on its own line
            scr.feed("\r\n");
        }
    }
    let with_prompt = final_prompt && last.is_some();
    if let Some(p) = last.filter(|_| with_prompt) {
        prompts.push(PromptInfo {
            pwd: p.pwd.clone(),
            home: p.home.clone(),
        });
        scr.set_context(Role::Prompt, steps.len());
        scr.feed(&p.ps1);
    }
    let (lines, mut trailing_newline) = scr.finish();
    if !with_prompt && !lines.is_empty() {
        // Nothing follows: end cleanly even if the last output had no newline.
        trailing_newline = true;
    }
    Document {
        steps: steps
            .iter()
            .map(|s| StepInfo {
                command: s.command.clone(),
                exit_code: s.exit_code,
                timed_out: s.timed_out,
            })
            .collect(),
        prompts,
        lines,
        trailing_newline,
        stop_reason: None,
        commands_given: steps.len(),
        warnings: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PathStyle;
    use crate::session::{Prompt, Step};
    use crate::tokens::TokenKind;

    fn sample() -> (Vec<Step>, Prompt) {
        let p = Prompt {
            pwd: "/home/u/proj".into(),
            home: "/home/u".into(),
            ps1: "\x1b[32mu@h\x1b[0m ~/proj $ ".into(),
            ps2: "> ".into(),
        };
        let steps = vec![
            Step {
                prompt: p.clone(),
                command: "curl -s http://10.1.2.3/x".into(),
                output: "\x1b[1mhello\x1b[0m from 10.1.2.3\r\n".into(),
                exit_code: Some(0),
                timed_out: false,
            },
            Step {
                prompt: p.clone(),
                command: "for i in 1; do\necho $i\ndone".into(),
                output: "1\r\n".into(),
                exit_code: Some(0),
                timed_out: false,
            },
        ];
        (steps, p)
    }

    fn finish(s: &Settings) -> Document {
        let (steps, last) = sample();
        let mut doc = build(&steps, Some(&last), s.final_prompt, false);
        redact(&mut doc, s);
        doc
    }

    #[test]
    fn plain_transcript() {
        let doc = finish(&Settings::default());
        assert_eq!(
            render::plain(&doc),
            "u@h ~/proj $ curl -s http://10.1.2.3/x\nhello from 10.1.2.3\nu@h ~/proj $ for i in 1; do\n> echo $i\n> done\n1\n"
        );
    }

    #[test]
    fn redaction_by_structure() {
        let s = Settings {
            path: PathStyle::Hide,
            mask: vec![TokenKind::Ipv4, TokenKind::Url],
            mask_with: "X".into(),
            final_prompt: true,
            ..Settings::default()
        };
        let doc = finish(&s);
        let t = render::plain(&doc);
        assert!(t.starts_with("u@h $ curl -s X\nhello from X\n"), "{t}");
        assert!(t.ends_with("u@h $ "), "{t}");
        // structured views must not keep the unredacted command
        assert_eq!(doc.steps[0].command, "curl -s X");
        assert_eq!(render::steps(&doc)[0].command, "curl -s X");
        // color survives redaction
        assert!(render::ansi(&doc).contains("\x1b[0;1mhello"));
    }

    #[test]
    fn blank_lines_stay_in_their_step() {
        let (mut steps, last) = sample();
        steps[0].output = "a\r\n\r\nb\r\n".into();
        steps[1].command = "cat <<E\n\nE".into();
        let doc = build(&steps, Some(&last), false, false);
        let v = render::steps(&doc);
        assert_eq!(v[0].output, "a\n\nb\n");
        assert_eq!(v[1].command, "cat <<E\n\nE");
    }

    #[test]
    fn step_views() {
        let doc = finish(&Settings::default());
        let v = render::steps(&doc);
        assert_eq!(v[0].output, "hello from 10.1.2.3\n");
        assert_eq!(v[1].prompt, "u@h ~/proj $ ");
        assert_eq!(v[1].command, "for i in 1; do\necho $i\ndone");
    }
}
