//! Split a script into the commands a person would type at the prompt.
//!
//! Lines are joined until bash itself says the command is complete, so
//! `\` continuations, quotes spanning lines, `for`/`if` blocks and heredocs
//! all stay together as one command.

use anyhow::{Context, Result};
use std::io::Write;
use std::process::{Command, Stdio};

/// `bash` is the interpreter that judges completeness; use the session's
/// (4.4+), since bash 3.2 does not flag an unterminated heredoc.
pub fn split(src: &str, keep_comments: bool, bash: &str) -> Result<Vec<String>> {
    let mut cmds = Vec::new();
    let mut buf = String::new();

    for (i, line) in src.lines().enumerate() {
        if i == 0 && line.starts_with("#!") {
            continue;
        }
        if buf.is_empty() {
            let t = line.trim();
            if t.is_empty() || (t.starts_with('#') && !keep_comments) {
                continue;
            }
        } else {
            buf.push('\n');
        }
        buf.push_str(line);
        if is_complete(&buf, bash)? {
            cmds.push(std::mem::take(&mut buf));
        }
    }
    if !buf.trim().is_empty() {
        cmds.push(buf);
    }
    Ok(cmds)
}

fn ends_with_continuation(s: &str) -> bool {
    let trailing = s.chars().rev().take_while(|&c| c == '\\').count();
    trailing % 2 == 1
}

fn is_complete(s: &str, bash: &str) -> Result<bool> {
    if ends_with_continuation(s) {
        return Ok(false);
    }
    let mut child = Command::new(bash)
        .arg("-n")
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("running `bash -n` to check command boundaries")?;
    {
        let mut stdin = child.stdin.take().expect("piped stdin");
        stdin.write_all(s.as_bytes())?;
        stdin.write_all(b"\n")?;
    }
    let out = child.wait_with_output()?;
    let err = String::from_utf8_lossy(&out.stderr).to_lowercase();
    let incomplete = err.contains("unexpected end of file")
        || err.contains("unexpected eof")
        || err.contains("here-document");
    // A real syntax error is still "complete": bash will report it, as it would for you.
    Ok(!incomplete)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_bash() -> String {
        std::env::var("TERMVEY_TEST_BASH").unwrap_or_else(|_| "bash".into())
    }

    #[test]
    fn splits_and_joins() {
        let src = "#!/bin/bash\n# setup\necho a\n\nfor i in 1 2; do\n  echo $i\ndone\ncurl -s \\\n  http://x\ncat <<EOF\nhi\nEOF\necho \"multi\nline\"\n";
        let cmds = split(src, false, &test_bash()).unwrap();
        assert_eq!(
            cmds,
            vec![
                "echo a",
                "for i in 1 2; do\n  echo $i\ndone",
                "curl -s \\\n  http://x",
                "cat <<EOF\nhi\nEOF",
                "echo \"multi\nline\"",
            ]
        );
    }

    #[test]
    fn keeps_comments_when_asked() {
        let cmds = split("# step 1\nid\n", true, &test_bash()).unwrap();
        assert_eq!(cmds, vec!["# step 1", "id"]);
    }
}
