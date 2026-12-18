//! Settings: defaults, then the config file, then CLI flags (or MCP arguments).

use crate::tokens::TokenKind;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// Plain text, colors stripped (what you get copying from a terminal).
    Plain,
    /// Keep colors as ANSI escape codes.
    Ansi,
    /// Plain text inside a ```console fence.
    Markdown,
    /// Per-step prompt/command/output/exit code plus the transcript.
    Json,
    /// The full document: lines of styled, role-tagged spans and typed tokens.
    Tokens,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum PathStyle {
    /// Show the path exactly as your prompt does.
    Keep,
    /// Show only the last directory component.
    Basename,
    /// Remove the path from the prompt (replaced by the placeholder).
    Hide,
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub format: Format,
    pub path: PathStyle,
    pub path_placeholder: String,
    /// Literal (from, to) replacements applied to prompts, commands and output.
    pub replace: Vec<(String, String)>,
    /// Token kinds to mask in commands and output.
    pub mask: Vec<TokenKind>,
    pub mask_with: String,
    pub cwd: Option<PathBuf>,
    pub cols: u16,
    pub rows: u16,
    pub timeout_secs: f64,
    pub load_rc: bool,
    /// The bash to run (4.4 or newer). macOS ships 3.2: point this at
    /// Homebrew's bash, e.g. /opt/homebrew/bin/bash.
    pub bash: String,
    pub keep_comments: bool,
    pub final_prompt: bool,
    pub fail_fast: bool,
    /// Language tag on the console fence in markdown.
    pub fence_lang: String,
    /// Markdown: show heredoc file writes as their own labeled file blocks.
    pub split_files: bool,
    /// Label above a file block; `{name}` is the file name. Empty: no label.
    pub file_label: String,
    /// Start the next prompt on a new line when output didn't end with one.
    pub prompt_newline: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            format: Format::Plain,
            path: PathStyle::Keep,
            path_placeholder: String::new(),
            replace: Vec::new(),
            mask: Vec::new(),
            mask_with: "[REDACTED]".to_string(),
            cwd: None,
            cols: 100,
            rows: 30,
            timeout_secs: 30.0,
            load_rc: true,
            bash: "bash".to_string(),
            keep_comments: false,
            final_prompt: false,
            fail_fast: false,
            fence_lang: "console".to_string(),
            split_files: false,
            file_label: "**{name}**".to_string(),
            prompt_newline: false,
        }
    }
}

impl Settings {
    /// Call once all sources are applied: longest replacement first, so a
    /// path and its parent directory both get replaced sensibly.
    pub fn finalize(&mut self) {
        self.replace.sort_by_key(|r| std::cmp::Reverse(r.0.len()));
        self.replace.dedup();
        let mut seen = Vec::new();
        self.mask.retain(|k| {
            let new = !seen.contains(k);
            seen.push(*k);
            new
        });
    }
}

/// On-disk config (TOML). Every field is optional.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FileConfig {
    pub format: Option<Format>,
    pub final_prompt: Option<bool>,
    pub fail_fast: Option<bool>,
    pub keep_comments: Option<bool>,
    pub prompt: PromptConfig,
    pub redact: RedactConfig,
    pub session: SessionConfig,
    pub render: RenderConfig,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RenderConfig {
    pub fence_lang: Option<String>,
    pub split_files: Option<bool>,
    pub file_label: Option<String>,
    pub prompt_newline: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PromptConfig {
    pub path: Option<PathStyle>,
    pub path_placeholder: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RedactConfig {
    pub replace: Vec<Replacement>,
    pub mask: Vec<TokenKind>,
    pub mask_with: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SessionConfig {
    pub cwd: Option<PathBuf>,
    pub cols: Option<u16>,
    pub rows: Option<u16>,
    pub timeout: Option<f64>,
    pub load_rc: Option<bool>,
    pub bash: Option<String>,
}

impl FileConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading config {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("parsing config {}", path.display()))
    }

    /// `$XDG_CONFIG_HOME/termvey/config.toml` or `~/.config/termvey/config.toml`.
    pub fn default_path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("termvey").join("config.toml"))
    }

    /// Load `explicit`, or the default path if it exists, into `s`.
    pub fn load_into(explicit: Option<&Path>, s: &mut Settings) -> Result<()> {
        match explicit {
            Some(p) => Self::load(p)?.apply(s),
            None => {
                if let Some(p) = Self::default_path().filter(|p| p.exists()) {
                    Self::load(&p)?.apply(s);
                }
            }
        }
        Ok(())
    }

    pub fn apply(self, s: &mut Settings) {
        self.into_overrides().apply(s);
    }

    /// The file's nested layout, flattened to the one override type that
    /// the CLI and the MCP server use too.
    pub fn into_overrides(self) -> Overrides {
        Overrides {
            format: self.format,
            final_prompt: self.final_prompt,
            fail_fast: self.fail_fast,
            keep_comments: self.keep_comments,
            path: self.prompt.path,
            path_placeholder: self.prompt.path_placeholder,
            replace: Some(self.redact.replace),
            mask: Some(self.redact.mask),
            mask_with: self.redact.mask_with,
            cwd: self.session.cwd,
            cols: self.session.cols,
            rows: self.session.rows,
            timeout_secs: self.session.timeout,
            load_rc: self.session.load_rc,
            bash: self.session.bash,
            fence_lang: self.render.fence_lang,
            split_files: self.render.split_files,
            file_label: self.render.file_label,
            prompt_newline: self.render.prompt_newline,
        }
    }
}

/// Every setting as an optional override. The config file, CLI flags and
/// MCP tool arguments all become one of these, so an option is defined
/// once. `replace` and `mask` add to what is already set; the rest replace.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default)]
pub struct Overrides {
    pub format: Option<Format>,
    pub path: Option<PathStyle>,
    pub path_placeholder: Option<String>,
    pub replace: Option<Vec<Replacement>>,
    pub mask: Option<Vec<TokenKind>>,
    pub mask_with: Option<String>,
    pub cwd: Option<PathBuf>,
    pub cols: Option<u16>,
    pub rows: Option<u16>,
    pub timeout_secs: Option<f64>,
    pub load_rc: Option<bool>,
    pub bash: Option<String>,
    pub keep_comments: Option<bool>,
    pub final_prompt: Option<bool>,
    pub fail_fast: Option<bool>,
    pub fence_lang: Option<String>,
    pub split_files: Option<bool>,
    pub file_label: Option<String>,
    pub prompt_newline: Option<bool>,
}

impl Overrides {
    pub fn apply(self, s: &mut Settings) {
        macro_rules! set {
            ($($f:ident),*) => { $( if let Some(v) = self.$f { s.$f = v; } )* };
        }
        set!(
            format,
            path,
            path_placeholder,
            mask_with,
            cols,
            rows,
            timeout_secs,
            load_rc,
            bash,
            keep_comments,
            final_prompt,
            fail_fast,
            fence_lang,
            split_files,
            file_label,
            prompt_newline
        );
        if let Some(v) = self.cwd {
            s.cwd = Some(v);
        }
        s.replace.extend(
            self.replace
                .unwrap_or_default()
                .into_iter()
                .map(|r| (r.from, r.to)),
        );
        s.mask.extend(self.mask.unwrap_or_default());
        s.finalize();
    }
}

/// Parse `FROM=TO` (split at the first `=`).
pub fn parse_replacement(s: &str) -> Result<(String, String)> {
    match s.split_once('=') {
        Some(("", _)) => bail!("--replace: FROM must not be empty"),
        Some((from, to)) => Ok((from.to_string(), to.to_string())),
        None => bail!("--replace expects FROM=TO, got {s:?}"),
    }
}
