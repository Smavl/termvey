use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use termvey::config::{self, FileConfig, Format, Overrides, PathStyle, Replacement, Settings};
use termvey::doc::StopReason;
use termvey::tokens::TokenKind;
use termvey::{mcp, render, script};

/// Run commands in your real bash (your ~/.bashrc, prompt, aliases, colors)
/// and print the session as it looked in your terminal.
#[derive(Parser, Debug)]
#[command(
    version,
    args_conflicts_with_subcommands = true,
    after_help = "Examples:
  termvey poc.sh
  termvey -c 'id' -c 'curl -s localhost:8080/admin' --no-path
  cat steps.sh | termvey -f markdown --replace /home/me=/home/user --mask ipv4
  termvey mcp          # MCP server on stdio, for agents"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,

    /// Script with one command per line ("-" for stdin). Multi-line
    /// commands (\\ continuations, loops, heredocs) are kept together.
    script: Option<PathBuf>,

    /// A command to run (repeatable; used instead of a script).
    #[arg(short, long = "command", value_name = "CMD")]
    commands: Vec<String>,

    /// Output format.
    #[arg(short, long, value_enum)]
    format: Option<Format>,

    /// Write the result here instead of stdout.
    #[arg(short, long, value_name = "FILE")]
    output: Option<PathBuf>,

    /// How the working directory appears in the prompt.
    #[arg(long, value_enum)]
    path: Option<PathStyle>,

    /// Remove the path from the prompt (same as --path hide).
    #[arg(long, conflicts_with = "path")]
    no_path: bool,

    /// Text put where the path was when it is hidden (default: nothing).
    #[arg(long, value_name = "TEXT")]
    path_placeholder: Option<String>,

    /// Replace literal text everywhere: prompt, commands, output (repeatable).
    #[arg(long, value_name = "FROM=TO", value_parser = config::parse_replacement)]
    replace: Vec<(String, String)>,

    /// Mask every token of this kind in commands and output (repeatable).
    #[arg(long, value_enum, value_name = "KIND")]
    mask: Vec<TokenKind>,

    /// What masked tokens become (default: [REDACTED]).
    #[arg(long, value_name = "TEXT")]
    mask_with: Option<String>,

    /// Directory the session starts in.
    #[arg(long, value_name = "DIR")]
    cwd: Option<PathBuf>,

    /// Terminal width.
    #[arg(long)]
    cols: Option<u16>,

    /// Terminal height.
    #[arg(long)]
    rows: Option<u16>,

    /// Seconds before a command gets Ctrl-C.
    #[arg(long, value_name = "SECS")]
    timeout: Option<f64>,

    /// The bash to run, 4.4 or newer (default: bash on PATH).
    #[arg(long, value_name = "PATH")]
    bash: Option<String>,

    /// Don't source ~/.bashrc (bash's default prompt is used).
    #[arg(long)]
    no_rc: bool,

    /// Treat `# comment` lines in the script as typed commands.
    #[arg(long)]
    keep_comments: bool,

    /// End with the empty prompt left after the last command.
    #[arg(long)]
    final_prompt: bool,

    /// Stop after the first command that exits non-zero.
    #[arg(long)]
    fail_fast: bool,

    /// Language tag on the markdown console fence (default: console).
    #[arg(long, value_name = "LANG")]
    fence_lang: Option<String>,

    /// Markdown: show heredoc file writes (cat > f.yaml <<EOF) as separate
    /// labeled file blocks between the console blocks.
    #[arg(long)]
    split_files: bool,

    /// Label above each file block; {name} is the file name (default: **{name}**).
    #[arg(long, value_name = "TEXT")]
    file_label: Option<String>,

    /// Start the next prompt on a new line when output didn't end with one.
    #[arg(long)]
    prompt_newline: bool,

    /// Exit with status 3 if redaction did not fully take (see warnings).
    #[arg(long)]
    strict: bool,

    /// Config file (default: ~/.config/termvey/config.toml if it exists).
    #[arg(long, value_name = "FILE", global = true)]
    config: Option<PathBuf>,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Serve the Model Context Protocol on stdio (tools: run_transcript,
    /// preview_prompt, split_script). Config file settings are the defaults.
    Mcp,
}

fn settings(cli: &Cli) -> Result<Settings> {
    let mut s = Settings::default();
    FileConfig::load_into(cli.config.as_deref(), &mut s)?;
    let flag = |on: bool| on.then_some(true);
    Overrides {
        format: cli.format,
        path: if cli.no_path {
            Some(PathStyle::Hide)
        } else {
            cli.path
        },
        path_placeholder: cli.path_placeholder.clone(),
        replace: Some(
            cli.replace
                .iter()
                .map(|(from, to)| Replacement {
                    from: from.clone(),
                    to: to.clone(),
                })
                .collect(),
        ),
        mask: Some(cli.mask.clone()),
        mask_with: cli.mask_with.clone(),
        cwd: cli.cwd.clone(),
        cols: cli.cols,
        rows: cli.rows,
        timeout_secs: cli.timeout,
        load_rc: cli.no_rc.then_some(false),
        bash: cli.bash.clone(),
        keep_comments: flag(cli.keep_comments),
        final_prompt: flag(cli.final_prompt),
        fail_fast: flag(cli.fail_fast),
        fence_lang: cli.fence_lang.clone(),
        split_files: flag(cli.split_files),
        file_label: cli.file_label.clone(),
        prompt_newline: flag(cli.prompt_newline),
    }
    .apply(&mut s);
    Ok(s)
}

fn commands(cli: &Cli, s: &Settings) -> Result<Vec<String>> {
    if !cli.commands.is_empty() {
        if cli.script.is_some() {
            bail!("give either a script or -c commands, not both");
        }
        return Ok(cli.commands.clone());
    }
    let src = match cli.script.as_deref() {
        Some(p) if p.as_os_str() != "-" => {
            std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?
        }
        _ => {
            if cli.script.is_none() && std::io::stdin().is_terminal() {
                bail!("no commands: pass a script, -c CMD, or pipe commands on stdin");
            }
            let mut buf = String::new();
            std::io::stdin().read_to_string(&mut buf)?;
            buf
        }
    };
    script::split(&src, s.keep_comments, &s.bash)
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Some(Cmd::Mcp) = cli.cmd {
        let mut base = Settings::default();
        FileConfig::load_into(cli.config.as_deref(), &mut base)?;
        return mcp::Server::new(base).serve();
    }

    let s = settings(&cli)?;
    let cmds = commands(&cli, &s)?;
    if cmds.is_empty() {
        bail!("no commands to run");
    }

    let doc = termvey::run(&s, &cmds, |_, _, step| {
        if step.timed_out {
            eprintln!(
                "termvey: timed out after {}s, sent Ctrl-C: {}",
                s.timeout_secs, step.command
            );
        }
    })?;
    match doc.stop_reason {
        Some(StopReason::ShellExited) => {
            eprintln!("termvey: the shell exited; skipped the remaining commands")
        }
        Some(StopReason::FailFast) => {
            eprintln!("termvey: stopped at the first failing command (--fail-fast)")
        }
        None => {}
    }

    let text = render::render(&doc, &s);
    match &cli.output {
        Some(p) => std::fs::write(p, text).with_context(|| format!("writing {}", p.display()))?,
        None => std::io::stdout().write_all(text.as_bytes())?,
    }
    for w in &doc.warnings {
        eprintln!("termvey: warning: {w}");
    }
    if cli.strict && !doc.warnings.is_empty() {
        std::process::exit(3);
    }
    Ok(())
}
