//! A real interactive bash running in a pseudo-terminal.
//!
//! Bash starts with a generated rcfile that sources `~/.bashrc`, saves the
//! user's PS1/PS2/PROMPT_COMMAND, then silences its own prompt and echo.
//! Each command is run with `eval`; afterwards a helper prints the exit code
//! and the user's prompt, expanded with `${PS1@P}` exactly as bash would draw
//! it. Those pieces are framed by markers (ASCII RS/US bytes, a random nonce
//! and the command's id), so everything else read from the terminal is the
//! command's own output.
//!
//! Invariants the protocol keeps:
//! - `PS1` is empty while bash waits for input (bash draws nothing itself),
//!   but holds the user's prompt while a command runs, so `activate`-style
//!   edits (`PS1="(venv) $PS1"`) are seen and kept.
//! - `$?` at the start of a command is the previous command's status.
//! - Echo is off whenever we send input, even if a command turned it on.
//! - Every frame names its command, so a late or duplicate frame (after a
//!   Ctrl-C that the program handled) can never be taken for the next
//!   command's.

use crate::config::{PathStyle, Settings};
use anyhow::{Context, Result, anyhow, bail};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Put in place of `\w`/`\W` when the path is hidden; the PromptPath
/// transform turns it into the placeholder and tidies the separator.
/// Plain ASCII without `\` or `$`, so `${PS1@P}` leaves it alone.
pub const PATH_SENTINEL: &str = "@@TVEY_PATH@@";

const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
const PROMPT_TIMEOUT: Duration = Duration::from_secs(20);

/// A prompt as bash rendered it (raw, escape codes included).
#[derive(Debug, Clone)]
pub struct Prompt {
    pub pwd: String,
    pub home: String,
    pub ps1: String,
    pub ps2: String,
}

/// One command and what it printed.
#[derive(Debug, Clone)]
pub struct Step {
    /// The prompt shown before the command was typed.
    pub prompt: Prompt,
    pub command: String,
    /// Raw terminal output (escape codes, CRLF and all).
    pub output: String,
    /// `None` when the shell exited during the command.
    pub exit_code: Option<i32>,
    pub timed_out: bool,
}

enum ReadResult {
    Found(Vec<u8>),
    Eof(Vec<u8>),
    Timeout,
}

pub struct Session {
    _master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    rx: Receiver<Vec<u8>>,
    buf: Vec<u8>,
    eof: bool,
    nonce: String,
    dir: tempfile::TempDir,
    counter: usize,
    timeout: Duration,
    /// The prompt currently on screen, waiting for the next command.
    prompt: Option<Prompt>,
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn rcfile(nonce: &str, s: &Settings) -> String {
    let load = if s.load_rc {
        "[ -f ~/.bashrc ] && . ~/.bashrc"
    } else {
        ":"
    };
    let path = match s.path {
        PathStyle::Keep => "keep",
        PathStyle::Basename => "basename",
        PathStyle::Hide => "hide",
    };
    format!(
        r#"{load}
__termvey_ps1=${{PS1-}}
__termvey_ps2=${{PS2-> }}
__termvey_pc=("${{PROMPT_COMMAND[@]}}")
unset PROMPT_COMMAND
PS1='' PS2='' PS0=''
unset HISTFILE
set +o history
stty -echo 2>/dev/null
__termvey_n={nonce}
__termvey_path={path}
__termvey_last=0
# bash runs this right before drawing its own prompt: keep any PS1 change
# a command made, then draw nothing (also after a Ctrl-C aborted a line)
__termvey_hush() {{
  [[ -n $PS1 ]] && __termvey_ps1=$PS1
  PS1=''
}}
PROMPT_COMMAND=__termvey_hush
# before each command: the user's prompt and the previous status are back
__termvey_pre() {{
  PS1=$__termvey_ps1
  return "$__termvey_last"
}}
# $1 = status, $2 = command id
__termvey_prompt() {{
  local __termvey_rc=$1 __termvey_c __termvey_p __termvey_p2
  PS1=$__termvey_ps1
  for __termvey_c in "${{__termvey_pc[@]}}"; do
    (exit "$__termvey_rc"); eval "$__termvey_c"
  done
  __termvey_p=$PS1
  PS1=''
  case $__termvey_path in
    hide) __termvey_p=${{__termvey_p//\\w/{sentinel}}}; __termvey_p=${{__termvey_p//\\W/{sentinel}}} ;;
    basename) __termvey_p=${{__termvey_p//\\w/\\W}} ;;
  esac
  __termvey_p2=${{__termvey_ps2@P}}
  (exit "$__termvey_rc"); __termvey_p=${{__termvey_p@P}}
  printf '\036TVEY%s:P%s\037%s\037%s\037%s\037%s\036TVEY%s:E%s\037' "$__termvey_n" "$2" "$PWD" "$HOME" "$__termvey_p" "$__termvey_p2" "$__termvey_n" "$2"
}}
# after each command: $1 = status, $2 = command id
__termvey_done() {{
  __termvey_last=$1
  [[ -n $PS1 ]] && __termvey_ps1=$PS1
  stty -echo 2>/dev/null
  printf '\036TVEY%s:D%s:%s\037' "$__termvey_n" "$2" "$1"
  __termvey_prompt "$1" "$2"
}}
printf '\036TVEY%s:R\037' "$__termvey_n"
"#,
        nonce = shell_quote(nonce),
        path = shell_quote(path),
        sentinel = PATH_SENTINEL,
    )
}

/// termvey needs `${PS1@P}`, which arrived in bash 4.4.
pub fn check_bash(bash: &str) -> Result<()> {
    let out = std::process::Command::new(bash)
        .args([
            "--norc",
            "--noprofile",
            "-c",
            "echo ${BASH_VERSINFO[0]} ${BASH_VERSINFO[1]}",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .with_context(|| {
            format!("running {bash:?}: is bash installed? (set --bash / session.bash)")
        })?;
    let v = String::from_utf8_lossy(&out.stdout);
    let mut it = v.split_whitespace().map(|n| n.parse::<u32>().unwrap_or(0));
    let (major, minor) = (it.next().unwrap_or(0), it.next().unwrap_or(0));
    if (major, minor) < (4, 4) {
        bail!(
            "{bash} is bash {major}.{minor}; termvey needs bash 4.4 or newer for prompt expansion. \
             On macOS: `brew install bash`, then pass --bash /opt/homebrew/bin/bash \
             (or set session.bash in ~/.config/termvey/config.toml)"
        );
    }
    Ok(())
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

impl Session {
    pub fn start(s: &Settings) -> Result<Self> {
        check_bash(&s.bash)?;
        let dir = tempfile::Builder::new().prefix("termvey-").tempdir()?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        // Random per session, so program output can't forge a marker.
        let nonce = {
            use std::hash::BuildHasher;
            let r = std::collections::hash_map::RandomState::new()
                .hash_one((now.as_nanos(), std::process::id()));
            format!("{r:016x}")
        };
        let rc = dir.path().join("rc.bash");
        std::fs::write(&rc, rcfile(&nonce, s))?;

        let pair = native_pty_system()
            .openpty(PtySize {
                rows: s.rows,
                cols: s.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| anyhow!("opening a pty: {e}"))?;

        let mut cmd = CommandBuilder::new(&s.bash);
        cmd.arg("--noediting");
        cmd.arg("--rcfile");
        cmd.arg(&rc);
        cmd.arg("-i");
        let cwd: PathBuf = match &s.cwd {
            Some(c) => c.clone(),
            None => std::env::current_dir()?,
        };
        cmd.cwd(&cwd);
        if std::env::var_os("TERM").is_none_or(|t| t == "dumb") {
            cmd.env("TERM", "xterm-256color");
        }

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| anyhow!("starting bash: {e}"))?;
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().map_err(|e| anyhow!("{e}"))?;
        let writer = pair.master.take_writer().map_err(|e| anyhow!("{e}"))?;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut b = [0u8; 8192];
            loop {
                match reader.read(&mut b) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(b[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let mut sess = Session {
            _master: pair.master,
            writer,
            child,
            rx,
            buf: Vec::new(),
            eof: false,
            nonce,
            dir,
            counter: 0,
            timeout: Duration::from_secs_f64(s.timeout_secs.max(0.1)),
            prompt: None,
        };

        // Discard everything ~/.bashrc prints (motd, fetch tools, ...).
        let ready = sess.marker("R", 0);
        match sess.read_until(&ready, STARTUP_TIMEOUT) {
            ReadResult::Found(_) => {}
            ReadResult::Eof(out) => bail!(
                "bash exited during startup. Output:\n{}",
                String::from_utf8_lossy(&out)
            ),
            ReadResult::Timeout => bail!(
                "bash did not become ready. Does ~/.bashrc start another program or wait for input? Try --no-rc"
            ),
        }
        sess.send(b"__termvey_prompt 0 0\n")?;
        sess.prompt = sess.read_prompt(0)?;
        if sess.prompt.is_none() {
            bail!("bash exited before showing a prompt");
        }
        Ok(sess)
    }

    /// The prompt left on screen after the last command, if the shell is alive.
    pub fn current_prompt(&self) -> Option<&Prompt> {
        self.prompt.as_ref()
    }

    /// Run one command. Returns `None` if the shell has already exited.
    pub fn run(&mut self, command: &str) -> Result<Option<Step>> {
        let Some(prompt) = self.prompt.take() else {
            return Ok(None);
        };
        self.counter += 1;
        let id = self.counter;
        let file = self.dir.path().join(format!("cmd-{id}"));
        std::fs::write(&file, command)?;
        let line = format!(
            // Read the command before __termvey_pre restores `$?`: a `$(...)`
            // in eval's own argument would reset it.
            "__termvey_cmd=$(<{}); __termvey_pre; eval \"$__termvey_cmd\" </dev/null; __termvey_done $? {id}\n",
            shell_quote(&file.to_string_lossy())
        );
        self.send(line.as_bytes())?;

        let done = self.marker("D", id);
        let mut timed_out = false;
        let output = match self.read_until(&done, self.timeout) {
            ReadResult::Found(o) => o,
            ReadResult::Eof(o) => return Ok(Some(self.ended(prompt, command, o, false))),
            ReadResult::Timeout => {
                timed_out = true;
                // The terminal shows ^C where the interrupt happened.
                self.buf.extend_from_slice(b"^C");
                // Ctrl-C, like you would. Bash drops the rest of the line, so
                // ask for the end marker again.
                self.send(b"\x03")?;
                std::thread::sleep(Duration::from_millis(300));
                self.send(format!("__termvey_done 130 {id}\n").as_bytes())?;
                match self.read_until(&done, Duration::from_secs(10)) {
                    ReadResult::Found(o) => o,
                    ReadResult::Eof(o) => return Ok(Some(self.ended(prompt, command, o, true))),
                    ReadResult::Timeout => bail!("command did not stop after Ctrl-C: {command}"),
                }
            }
        };

        let code = match self.read_until(b"\x1f", PROMPT_TIMEOUT) {
            ReadResult::Found(c) => String::from_utf8_lossy(&c).trim().parse::<i32>().ok(),
            _ => bail!("lost the shell while reading the exit code"),
        };
        self.prompt = self.read_prompt(id)?;
        if timed_out {
            // If the program handled Ctrl-C and exited normally, bash ran the
            // rest of the line too, so our recovery frame follows the real
            // one. Consume it so it can't leak into the next command.
            if let ReadResult::Found(_) = self.read_until(&done, Duration::from_millis(1500)) {
                let _ = self.read_until(b"\x1f", PROMPT_TIMEOUT);
                if let Some(p) = self.read_prompt(id)? {
                    self.prompt = Some(p);
                }
            }
        }

        Ok(Some(Step {
            prompt,
            command: command.to_string(),
            output: String::from_utf8_lossy(&output).into_owned(),
            exit_code: code,
            timed_out,
        }))
    }

    fn ended(&mut self, prompt: Prompt, command: &str, out: Vec<u8>, timed_out: bool) -> Step {
        self.prompt = None;
        Step {
            prompt,
            command: command.to_string(),
            output: String::from_utf8_lossy(&out).into_owned(),
            exit_code: None,
            timed_out,
        }
    }

    /// `R` (ready) has no id; `D` is followed by `<status>\x1f`.
    fn marker(&self, kind: &str, id: usize) -> Vec<u8> {
        match kind {
            "R" => format!("\x1eTVEY{}:R\x1f", self.nonce),
            "D" => format!("\x1eTVEY{}:D{id}:", self.nonce),
            _ => format!("\x1eTVEY{}:{kind}{id}\x1f", self.nonce),
        }
        .into_bytes()
    }

    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.writer
            .write_all(bytes)
            .context("writing to the shell")?;
        self.writer.flush()?;
        Ok(())
    }

    fn read_prompt(&mut self, id: usize) -> Result<Option<Prompt>> {
        let (p, e) = (self.marker("P", id), self.marker("E", id));
        match self.read_until(&p, PROMPT_TIMEOUT) {
            ReadResult::Found(_) => {}
            ReadResult::Eof(_) => return Ok(None),
            ReadResult::Timeout => bail!("timed out waiting for the prompt (slow PROMPT_COMMAND?)"),
        }
        let payload = match self.read_until(&e, PROMPT_TIMEOUT) {
            ReadResult::Found(b) => String::from_utf8_lossy(&b).into_owned(),
            ReadResult::Eof(_) => return Ok(None),
            ReadResult::Timeout => bail!("timed out reading the prompt"),
        };
        let mut parts = payload.splitn(4, '\x1f');
        let mut next = || parts.next().unwrap_or_default().to_string();
        Ok(Some(Prompt {
            pwd: next(),
            home: next(),
            ps1: next(),
            ps2: next(),
        }))
    }

    /// Read until `marker`; return what came before it and consume both.
    fn read_until(&mut self, marker: &[u8], timeout: Duration) -> ReadResult {
        let deadline = Instant::now() + timeout;
        // Only scan bytes not scanned before (plus an overlap for a marker
        // split across reads): large outputs stay linear.
        let mut from = 0;
        loop {
            if let Some(pos) = find(&self.buf[from..], marker).map(|p| p + from) {
                let before = self.buf[..pos].to_vec();
                self.buf.drain(..pos + marker.len());
                return ReadResult::Found(before);
            }
            if self.eof {
                return ReadResult::Eof(std::mem::take(&mut self.buf));
            }
            from = self.buf.len().saturating_sub(marker.len() - 1);
            let left = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(chunk) => self.buf.extend_from_slice(&chunk),
                Err(RecvTimeoutError::Timeout) => return ReadResult::Timeout,
                Err(RecvTimeoutError::Disconnected) => self.eof = true,
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.eof {
            let _ = self.writer.write_all(b"exit\n");
            let _ = self.writer.flush();
            std::thread::sleep(Duration::from_millis(50));
        }
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}
