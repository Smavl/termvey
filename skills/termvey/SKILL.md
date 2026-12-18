---
name: termvey
description: Capture real terminal transcripts for PoCs with termvey. It runs commands in the user's own bash (their prompt, aliases, colors) and returns the session exactly as it looked on screen, with optional redaction of paths, usernames, hostnames and IPs. Use this whenever you write or update a proof of concept, steps to reproduce, exploitation walkthrough or command-line demo for a security advisory, CVE/GHSA submission, bug bounty or pentest report, bug report or README, and whenever you are about to hand-write a `$ command` block with its output, even if the user never mentions termvey. Also use it when the user wants terminal output that "looks like I ran it", or asks to hide their path, username, hostname or internal IPs in a shell transcript.
license: MIT
compatibility: Needs the termvey binary on PATH (see https://github.com/Smavl/termvey) and bash 4.4+ on Linux or macOS. Works through its MCP server or its CLI from any agent with a shell.
metadata:
  repository: https://github.com/Smavl/termvey
  version: "0.1.0"
---

# termvey: real terminal sessions for PoCs

A PoC is more convincing when the reader sees a real session: the author's
actual prompt, `ls` in columns, the exact error text, a `^C` where something
was interrupted. Hand-assembled `$ cmd` blocks look constructed, and readers
(triagers, maintainers, CNAs) notice. termvey runs the commands for real in
the user's interactive bash inside a pseudo-terminal and gives back what was
on screen.

That only works if the transcript stays real. Do not type output yourself,
do not edit a transcript termvey returned, and do not stitch pieces from
different runs together. If something in it is wrong or should not be shown,
change the commands or the redaction options and run it again. The
transcript is evidence, and an edited one is not evidence any more.

## Tools

With the termvey MCP server connected (in any MCP client; tool names may
carry a client prefix such as `mcp__termvey__run_transcript`) you have:

- `run_transcript`: run `commands` (an array, one entry per typed command;
  one entry may span lines) or a `script`, return the transcript (markdown by
  default) plus `structuredContent` with per-step `exit_code` and `timed_out`.
- `preview_prompt`: show how the prompt will look with given redaction
  settings. Runs nothing.
- `split_script`: show how a script would be split into typed commands.
  Runs nothing.

Without the MCP server, any agent that can run shell commands can use the
CLI the same way:
`termvey -f markdown -c 'cmd1' -c 'cmd2'` or `termvey -f json script.sh`.
See `references/options.md` for every option, the config file and the
`tokens` format.

## Workflow

1. **Write the sequence as a person would type it.** Short, natural
   commands, in the order a reader would reproduce them. Leave out helper
   noise a human wouldn't type (`set -x`, `2>&1 | tee log`, sleeps in odd
   places) unless it is part of the reproduction. Each call starts a fresh
   shell, so put setup (`cd`, `export`, starting a target) in the same call
   as the commands that depend on it.

2. **Settle redaction before the run that counts.** Find out what the user
   wants hidden: working directory, username, hostname, internal IPs,
   tokens. The user may have defaults in `~/.config/termvey/config.toml`;
   those apply automatically. If they haven't said, ask once, or keep the
   prompt as it is and only replace secrets. Use `preview_prompt` to show
   them the prompt before running the PoC. Options:

   | Want | Option |
   | --- | --- |
   | No path in the prompt | `path: "hide"` (add `path_placeholder: "~"` for a natural look) |
   | Only the directory name | `path: "basename"` |
   | Neutral username/hostname | `replace: [{"from": "alice", "to": "user"}, {"from": "alice-laptop", "to": "box"}]` |
   | Hide a token or key | `replace: [{"from": "<the secret>", "to": "<TOKEN>"}]` |
   | Hide every IPv4/email/URL, even inside URLs or `ip=…\n` | `mask: ["ipv4"]`, `mask_with: "x.x.x.x"` |

   Replacements and masks apply to prompt, commands and output alike.
   `path` only changes the prompt (`[me@box:~/x]$` becomes `[me@box]$`). A
   `pwd` or an absolute path in the output still shows it, so add a
   `replace` for that directory when that matters.

   For the report layout: `split_files: true` turns heredoc payloads
   (`cat > payload.yaml <<'EOF' … EOF`) into their own labeled `yaml`,
   `json`, `python`, ... blocks between the console blocks. `fence_lang`
   sets the console fence's language tag. `prompt_newline: true` puts the
   next prompt on its own line after output with no trailing newline.

3. **Check the run.** Look at `structuredContent` (or `-f json`):
   `warnings` first. A non-empty list means something you asked to hide
   is still visible (e.g. the hidden directory printed by `pwd`). Fix it
   with another `replace` or `mask` and rerun before anything is published.
   Then exit codes, `timed_out`, `stop_reason`. If a step failed when it
   shouldn't have, fix the commands and run the whole sequence again. A
   reproduction whose step 3 says `Connection refused` is a broken PoC.
   Failure is fine when it is the point (e.g. `401` before the bypass,
   `200` after).

4. **Use the transcript verbatim.** Put the returned text into the
   advisory as is. The markdown format is already fenced as
   ```` ```console ````. Tell the user what ran and anything notable
   (timeouts, non-zero exits, what was redacted).

## Writing commands that behave

- **No interactive input.** stdin is `/dev/null`. Use non-interactive
  flags (`-y`, `--batch`), pipes, heredocs, or files (`curl --data-binary
  @payload.json`). A command that waits on the terminal (password prompts,
  pagers, REPLs) runs into `timeout_secs` and gets Ctrl-C. Set
  `PAGER=cat`/`GIT_PAGER=cat` or use `--no-pager` where needed.
- **Long-running targets.** Start a server in the background and send its
  logs to a file (`./server >server.log 2>&1 &`), wait for it (`sleep 1`),
  run the PoC, then `kill %1`. Background output that isn't redirected
  shows up under whatever command runs next.
- **Keep output readable.** Trim huge responses the way a person would
  (`| head`, `curl -s ... | jq .user`). Raise `timeout_secs` for slow
  steps; set `cols` if wide output wraps badly.
- **Ask tools for plain progress.** In a real terminal, spinners and
  live progress bars leave noise even after termvey collapses carriage
  returns. Prefer the plain mode a person would also pick for a writeup:
  `docker compose --progress plain up -d`, `docker build --progress plain`,
  `pip install -q`, `npm --no-progress`, `curl -sS`, `wget -nv`,
  `apt-get -qq`.
- **Secrets show up as typed.** Anything in a command, including an
  `export TOKEN=...`, appears in the transcript. Replace it with `replace`.
- **Real execution.** These commands run on the user's machine with their
  privileges and their shell configuration. Review the commands before
  running them, work in a scratch directory (`cwd`), keep `timeout_secs`
  sensible, only run what the user asked for against systems they are
  authorized to test, and confirm before anything destructive.

## Example

User: "Write the PoC section for the path traversal in our file server, it
runs on :8080 locally. Don't show my home path."

```json
{
  "commands": [
    "./target/release/fileserver --port 8080 >/tmp/fs.log 2>&1 &",
    "sleep 1",
    "curl -s 'http://127.0.0.1:8080/files/..%2f..%2f..%2fetc%2fpasswd' | head -3",
    "kill %1"
  ],
  "path": "hide",
  "path_placeholder": "~",
  "replace": [{"from": "/home/alice", "to": "/home/user"}]
}
```

Check that step 3 exited 0 and printed `root:x:0:0`, then paste the returned
console block under "Proof of Concept".
