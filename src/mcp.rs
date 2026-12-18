//! MCP server over stdio (`termvey mcp`).
//!
//! Newline-delimited JSON-RPC 2.0 on stdin/stdout; logs go to stderr.
//! Implements `initialize`, `ping`, `tools/list` and `tools/call`, with
//! `outputSchema`/`structuredContent`, tool annotations, and
//! `notifications/progress` after each command when the client sends a
//! progress token.

use crate::config::{Format, PathStyle, Replacement, Settings};
use crate::doc::Document;
use crate::tokens::TokenKind;
use crate::{render, script};
use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::PathBuf;

const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "termvey runs shell commands for real in the user's own interactive bash \
(their ~/.bashrc, prompt, aliases, colors) inside a pseudo-terminal, and returns the session exactly \
as it looked on screen. Use it for PoC / steps-to-reproduce sections instead of writing `$ cmd` \
blocks and output by hand. Each call is a fresh shell: put setup (cd, export, starting a server) in \
the same call. Commands read stdin from /dev/null and get Ctrl-C after timeout_secs. Paste the \
returned transcript unchanged; to redact, rerun with path / replace / mask instead of editing it.";

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Opts {
    format: Option<Format>,
    path: Option<PathStyle>,
    path_placeholder: Option<String>,
    replace: Option<Vec<Replacement>>,
    mask: Option<Vec<TokenKind>>,
    mask_with: Option<String>,
    cwd: Option<PathBuf>,
    timeout_secs: Option<f64>,
    cols: Option<u16>,
    rows: Option<u16>,
    final_prompt: Option<bool>,
    fail_fast: Option<bool>,
    keep_comments: Option<bool>,
    load_rc: Option<bool>,
    fence_lang: Option<String>,
    split_files: Option<bool>,
    file_label: Option<String>,
    prompt_newline: Option<bool>,
}

impl Opts {
    fn settings(self, base: &Settings) -> Settings {
        let mut s = base.clone();
        s.format = self.format.unwrap_or(Format::Markdown);
        if let Some(v) = self.path {
            s.path = v
        }
        if let Some(v) = self.path_placeholder {
            s.path_placeholder = v
        }
        if let Some(v) = self.replace {
            s.replace.extend(v.into_iter().map(|r| (r.from, r.to)))
        }
        if let Some(v) = self.mask {
            s.mask.extend(v)
        }
        if let Some(v) = self.mask_with {
            s.mask_with = v
        }
        if let Some(v) = self.cwd {
            s.cwd = Some(v)
        }
        if let Some(v) = self.timeout_secs {
            s.timeout_secs = v
        }
        if let Some(v) = self.cols {
            s.cols = v
        }
        if let Some(v) = self.rows {
            s.rows = v
        }
        if let Some(v) = self.final_prompt {
            s.final_prompt = v
        }
        if let Some(v) = self.fail_fast {
            s.fail_fast = v
        }
        if let Some(v) = self.keep_comments {
            s.keep_comments = v
        }
        if let Some(v) = self.load_rc {
            s.load_rc = v
        }
        if let Some(v) = self.fence_lang {
            s.fence_lang = v
        }
        if let Some(v) = self.split_files {
            s.split_files = v
        }
        if let Some(v) = self.file_label {
            s.file_label = v
        }
        if let Some(v) = self.prompt_newline {
            s.prompt_newline = v
        }
        s.finalize();
        s
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RunArgs {
    commands: Option<Vec<String>>,
    script: Option<String>,
    #[serde(flatten)]
    opts: Opts,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SplitArgs {
    script: String,
    keep_comments: bool,
}

fn output_opts_schema() -> Value {
    json!({
        "format": {
            "type": "string", "enum": ["markdown", "plain", "ansi", "json", "tokens"],
            "description": "How the transcript is returned. markdown (default): plain text in a ```console fence, ready for an advisory. plain: no fence. ansi: with color codes. json: per-step prompt/command/output/exit_code. tokens: full structure (styled, role-tagged spans and typed tokens per line)."
        },
        "path": {
            "type": "string", "enum": ["keep", "basename", "hide"],
            "description": "How the working directory appears in the prompt. hide removes it (replaced by path_placeholder)."
        },
        "path_placeholder": {"type": "string", "description": "Text shown where a hidden path was. Default empty; \"~\" looks natural."},
        "replace": {
            "type": "array",
            "description": "Literal replacements applied to prompt, commands and output, e.g. real username or hostname to a neutral one, or a secret token to <TOKEN>.",
            "items": {
                "type": "object",
                "properties": {"from": {"type": "string"}, "to": {"type": "string"}},
                "required": ["from", "to"]
            }
        },
        "mask": {
            "type": "array",
            "items": {"type": "string", "enum": ["ipv4", "email", "url", "path", "number", "word"]},
            "description": "Token kinds to replace with mask_with in commands and output (never in the prompt), e.g. [\"ipv4\"] to hide internal IPs."
        },
        "mask_with": {"type": "string", "description": "Replacement for masked tokens. Default \"[REDACTED]\"."},
        "cwd": {"type": "string", "description": "Directory the shell starts in. Default: the server's working directory (normally the project)."},
        "final_prompt": {"type": "boolean", "description": "End with the empty prompt after the last command, like a screenshot. Default false."},
        "cols": {"type": "integer", "minimum": 20, "maximum": 1000, "description": "Terminal width (affects ls columns, wrapping tools). Default 100."},
        "rows": {"type": "integer", "minimum": 5, "maximum": 1000, "description": "Terminal height. Default 30."},
        "load_rc": {"type": "boolean", "description": "Source ~/.bashrc (the user's real prompt and aliases). Default true."},
        "fence_lang": {"type": "string", "description": "Language tag on the markdown console fence, e.g. console (default), bash, shell-session, text."},
        "split_files": {"type": "boolean", "description": "Markdown: commands that only write a file from a heredoc (cat > payload.yaml <<'EOF' ... EOF) become their own labeled file block with a language from the extension, between console blocks. Default false."},
        "file_label": {"type": "string", "description": "Label above each file block; {name} is the file name. Default \"**{name}**\". Empty: no label."},
        "prompt_newline": {"type": "boolean", "description": "When output does not end with a newline, start the next prompt on a new line instead of right after it. Default false (faithful)."}
    })
}

fn tools() -> Value {
    let mut run_props = output_opts_schema();
    let extra = json!({
        "commands": {
            "type": "array", "items": {"type": "string"}, "minItems": 1,
            "description": "Commands in order, each exactly as the user would type it at the prompt. One entry may span lines (a loop, a heredoc, a \\-continued curl). Use this or script."
        },
        "script": {
            "type": "string",
            "description": "Alternative to commands: a shell script, split into commands the way bash reads them. Blank lines and # comments are skipped unless keep_comments."
        },
        "timeout_secs": {"type": "number", "minimum": 0.1, "description": "Seconds per command before it gets Ctrl-C (shown as ^C). Default 30."},
        "fail_fast": {"type": "boolean", "description": "Stop after the first command that exits non-zero. Default false."},
        "keep_comments": {"type": "boolean", "description": "With script: show # comment lines as typed commands. Default false."}
    });
    run_props
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());

    let prompt_props = output_opts_schema();

    json!([
        {
            "name": "run_transcript",
            "title": "Run commands and capture the terminal session",
            "description": "Run shell commands for real in the user's own interactive bash (their ~/.bashrc, PS1 prompt, aliases, colors) inside a pseudo-terminal, and return the session exactly as it appeared on screen: prompt, typed command, output, for each command. Use for PoC, steps-to-reproduce and demo sections of security advisories, bug reports and READMEs. All commands share one shell (cd/export carry over); every call starts a new shell. stdin is /dev/null, so use non-interactive flags, pipes or heredocs. The commands really execute on the user's machine.",
            "inputSchema": {"type": "object", "properties": run_props, "additionalProperties": false},
            "outputSchema": {
                "type": "object",
                "properties": {
                    "transcript": {"type": "string", "description": "Plain-text transcript."},
                    "steps": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "index": {"type": "integer"},
                                "prompt": {"type": "string"},
                                "command": {"type": "string"},
                                "output": {"type": "string"},
                                "exit_code": {"type": ["integer", "null"]},
                                "timed_out": {"type": "boolean"}
                            },
                            "required": ["index", "command", "output", "exit_code", "timed_out"]
                        }
                    },
                    "stop_reason": {"type": ["string", "null"], "enum": ["shell_exited", "fail_fast", null]},
                    "commands_given": {"type": "integer"},
                    "warnings": {"type": "array", "items": {"type": "string"}, "description": "Redaction that did not fully take. Empty when everything asked for was hidden."}
                },
                "required": ["transcript", "steps", "stop_reason", "commands_given", "warnings"]
            },
            "annotations": {
                "title": "Run commands and capture the terminal session",
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": false,
                "openWorldHint": true
            }
        },
        {
            "name": "preview_prompt",
            "title": "Preview the prompt",
            "description": "Show how the user's prompt will look in a transcript with the given redaction settings (path, replace, ...), without running any command. Use it to check that the path, username or hostname are hidden the way the user wants before running the real PoC.",
            "inputSchema": {"type": "object", "properties": prompt_props, "additionalProperties": false},
            "outputSchema": {
                "type": "object",
                "properties": {"prompt": {"type": "string"}},
                "required": ["prompt"]
            },
            "annotations": {
                "title": "Preview the prompt",
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "split_script",
            "title": "Split a script into commands",
            "description": "Show how a script will be split into separate typed commands (multi-line loops, heredocs and \\-continuations stay together). Runs nothing.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "script": {"type": "string"},
                    "keep_comments": {"type": "boolean"}
                },
                "required": ["script"],
                "additionalProperties": false
            },
            "outputSchema": {
                "type": "object",
                "properties": {"commands": {"type": "array", "items": {"type": "string"}}},
                "required": ["commands"]
            },
            "annotations": {
                "title": "Split a script into commands",
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }
    ])
}

struct RpcError {
    code: i64,
    message: String,
}

impl RpcError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        RpcError {
            code,
            message: message.into(),
        }
    }
}

fn tool_error(msg: impl std::fmt::Display) -> Value {
    json!({"content": [{"type": "text", "text": format!("Error: {msg}")}], "isError": true})
}

fn status_line(doc: &Document) -> String {
    let codes: Vec<String> = doc
        .steps
        .iter()
        .map(|s| s.exit_code.map_or("none".to_string(), |c| c.to_string()))
        .collect();
    let mut s = format!(
        "Ran {} of {} command(s). Exit codes: {}.",
        doc.steps.len(),
        doc.commands_given,
        codes.join(", ")
    );
    let timed: Vec<String> = doc
        .steps
        .iter()
        .enumerate()
        .filter(|(_, st)| st.timed_out)
        .map(|(i, _)| (i + 1).to_string())
        .collect();
    if !timed.is_empty() {
        s.push_str(&format!(
            " Timed out and got Ctrl-C: command {}.",
            timed.join(", ")
        ));
    }
    match doc.stop_reason {
        Some(crate::doc::StopReason::ShellExited) => {
            s.push_str(" The shell exited early; later commands did not run.")
        }
        Some(crate::doc::StopReason::FailFast) => {
            s.push_str(" Stopped at the first failure (fail_fast).")
        }
        None => {}
    }
    if !doc.warnings.is_empty() {
        s.push_str(&format!(
            " REDACTION WARNINGS (check before publishing): {}.",
            doc.warnings.join("; ")
        ));
    }
    s.push_str(" Use the transcript as-is; to change it, rerun with different options.");
    s
}

pub struct Server {
    base: Settings,
}

impl Server {
    pub fn new(base: Settings) -> Self {
        Server { base }
    }

    pub fn serve(&self) -> Result<()> {
        let stdin = std::io::stdin();
        let mut out = std::io::stdout().lock();
        for line in stdin.lock().lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let msg: Value = match serde_json::from_str(&line) {
                Ok(v) => v,
                Err(e) => {
                    send(
                        &mut out,
                        &error_response(
                            Value::Null,
                            RpcError::new(-32700, format!("parse error: {e}")),
                        ),
                    )?;
                    continue;
                }
            };
            if let Some(reply) = self.handle(&msg, &mut out)? {
                send(&mut out, &reply)?;
            }
        }
        Ok(())
    }

    /// Handle one message; returns the response for requests.
    pub fn handle(&self, msg: &Value, out: &mut impl Write) -> Result<Option<Value>> {
        let Some(obj) = msg.as_object() else {
            return Ok(Some(error_response(
                Value::Null,
                RpcError::new(-32600, "expected a JSON-RPC object"),
            )));
        };
        let method = obj.get("method").and_then(Value::as_str);
        let id = obj.get("id").cloned();
        let (Some(id), Some(method)) = (id, method) else {
            // Notifications (initialized, cancelled, ...) and responses need no reply.
            return Ok(None);
        };
        let params = obj.get("params").cloned().unwrap_or(json!({}));
        let result = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools()})),
            "tools/call" => self.call(&params, out),
            "resources/list" => Ok(json!({"resources": []})),
            "prompts/list" => Ok(json!({"prompts": []})),
            other => Err(RpcError::new(-32601, format!("method not found: {other}"))),
        };
        Ok(Some(match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err(e) => error_response(id, e),
        }))
    }

    fn initialize(&self, params: &Value) -> Value {
        let asked = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or("");
        let version = if PROTOCOL_VERSIONS.contains(&asked) {
            asked
        } else {
            PROTOCOL_VERSIONS[0]
        };
        json!({
            "protocolVersion": version,
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {
                "name": "termvey",
                "title": "termvey",
                "version": env!("CARGO_PKG_VERSION")
            },
            "instructions": INSTRUCTIONS
        })
    }

    fn call(&self, params: &Value, out: &mut impl Write) -> Result<Value, RpcError> {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let args = params.get("arguments").cloned().unwrap_or(json!({}));
        let token = params
            .get("_meta")
            .and_then(|m| m.get("progressToken"))
            .cloned();
        match name {
            "run_transcript" => Ok(self.run_transcript(args, token, out)),
            "preview_prompt" => Ok(self.preview_prompt(args)),
            "split_script" => Ok(split_script(args)),
            other => Err(RpcError::new(-32602, format!("unknown tool: {other}"))),
        }
    }

    fn run_transcript(&self, args: Value, token: Option<Value>, out: &mut impl Write) -> Value {
        let args: RunArgs = match serde_json::from_value(args) {
            Ok(a) => a,
            Err(e) => return tool_error(format!("invalid arguments: {e}")),
        };
        let s = args.opts.settings(&self.base);
        let commands = match (args.commands, args.script) {
            (Some(c), None) if !c.is_empty() => c,
            (None, Some(src)) => match script::split(&src, s.keep_comments) {
                Ok(c) if !c.is_empty() => c,
                Ok(_) => return tool_error("the script contains no commands"),
                Err(e) => return tool_error(e),
            },
            (Some(_), Some(_)) => return tool_error("give either commands or script, not both"),
            _ => return tool_error("give commands (a non-empty array) or script"),
        };
        let progress = |done: usize, total: usize, step: &crate::session::Step| {
            if let Some(t) = &token {
                let first = step.command.lines().next().unwrap_or_default();
                let note = json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/progress",
                    "params": {"progressToken": t, "progress": done, "total": total, "message": format!("ran: {first}")}
                });
                let _ = send(&mut *out, &note);
            }
        };
        let doc = match crate::run(&s, &commands, progress) {
            Ok(d) => d,
            Err(e) => return tool_error(format!("{e:#}")),
        };
        json!({
            "content": [
                {"type": "text", "text": render::render(&doc, &s)},
                {"type": "text", "text": status_line(&doc)}
            ],
            "structuredContent": {
                "transcript": render::plain(&doc),
                "steps": render::steps(&doc),
                "stop_reason": doc.stop_reason,
                "commands_given": doc.commands_given,
                "warnings": doc.warnings
            },
            "isError": false
        })
    }

    fn preview_prompt(&self, args: Value) -> Value {
        let opts: Opts = match serde_json::from_value(args) {
            Ok(a) => a,
            Err(e) => return tool_error(format!("invalid arguments: {e}")),
        };
        let mut s = opts.settings(&self.base);
        s.final_prompt = true;
        let doc = match crate::run(&s, &[], |_, _, _| {}) {
            Ok(d) => d,
            Err(e) => return tool_error(format!("{e:#}")),
        };
        let prompt = render::plain(&doc);
        let shown = if s.format == Format::Ansi {
            render::ansi(&doc)
        } else {
            prompt.clone()
        };
        json!({
            "content": [{"type": "text", "text": shown}],
            "structuredContent": {"prompt": prompt},
            "isError": false
        })
    }
}

fn split_script(args: Value) -> Value {
    let args: SplitArgs = match serde_json::from_value(args) {
        Ok(a) => a,
        Err(e) => return tool_error(format!("invalid arguments: {e}")),
    };
    match script::split(&args.script, args.keep_comments) {
        Ok(cmds) => {
            let text = cmds
                .iter()
                .enumerate()
                .map(|(i, c)| format!("{}. {}", i + 1, c.replace('\n', "\n   ")))
                .collect::<Vec<_>>()
                .join("\n");
            json!({
                "content": [{"type": "text", "text": text}],
                "structuredContent": {"commands": cmds},
                "isError": false
            })
        }
        Err(e) => tool_error(e),
    }
}

fn error_response(id: Value, e: RpcError) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": e.code, "message": e.message}})
}

fn send(out: &mut impl Write, v: &Value) -> std::io::Result<()> {
    let mut s = serde_json::to_string(v)?;
    s.push('\n');
    out.write_all(s.as_bytes())?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(server: &Server, msg: Value) -> Value {
        let mut sink = Vec::new();
        server.handle(&msg, &mut sink).unwrap().unwrap()
    }

    #[test]
    fn handshake_and_listing() {
        let s = Server::new(Settings::default());
        let r = call(
            &s,
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}),
        );
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        let r = call(
            &s,
            json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}),
        );
        assert_eq!(r["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);
        let mut sink = Vec::new();
        assert!(
            s.handle(
                &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                &mut sink
            )
            .unwrap()
            .is_none()
        );
        let r = call(&s, json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}));
        let names: Vec<_> = r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["run_transcript", "preview_prompt", "split_script"]);
        let r = call(&s, json!({"jsonrpc":"2.0","id":4,"method":"nope"}));
        assert_eq!(r["error"]["code"], -32601);
    }

    #[test]
    fn bad_arguments_are_tool_errors() {
        let s = Server::new(Settings::default());
        let r = call(
            &s,
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_transcript","arguments":{}}}),
        );
        assert_eq!(r["result"]["isError"], true);
        let r = call(
            &s,
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"split_script","arguments":{"script":"a\nfor i in 1; do\n x\ndone"}}}),
        );
        assert_eq!(
            r["result"]["structuredContent"]["commands"][1],
            "for i in 1; do\n x\ndone"
        );
    }
}
