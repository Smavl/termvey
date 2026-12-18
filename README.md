# termvey

Run commands in your own bash and get the session back as it looked in your
terminal: your prompt, your aliases, your `ls` columns, `^C` on interrupt.
It is meant for PoC sections in advisories, written by you or by an agent.

Nothing is faked. Every command really runs, in one interactive `bash -i`
inside a pseudo-terminal with your `~/.bashrc` loaded. `cd`, `export` and
aliases carry over between commands like they would for you.

```console
$ termvey --no-path --path-placeholder '~' -c 'id' -c 'curl -s localhost:8080/admin | head -2'
[me@box:~]$ id
uid=1000(me) gid=1000(me) groups=1000(me),998(wheel)
[me@box:~]$ curl -s localhost:8080/admin | head -2
{"users": [
  {"name": "admin", "role": "superuser"},
```

## Install

```sh
cargo install --path .      # puts `termvey` in ~/.cargo/bin
```

## CLI

```sh
termvey poc.sh                          # script, one command per line
termvey -c 'id' -c 'uname -a'           # commands
cat steps.sh | termvey -f markdown      # stdin
termvey -f json poc.sh                  # per-step exit codes, for scripts/agents
```

A script line that bash considers unfinished is joined with the next lines,
so `\` continuations, `for`/`if` blocks, quotes across lines and heredocs are
shown as one command, with your `PS2` (`> `) on the continuation lines.

| Flag | Meaning |
| --- | --- |
| `-f, --format` | `plain` (default), `ansi`, `markdown`, `json`, `tokens` |
| `--no-path`, `--path keep\|basename\|hide` | The directory in the prompt |
| `--path-placeholder TEXT` | What a hidden path becomes (default nothing; `'~'` looks natural) |
| `--replace FROM=TO` | Literal replacement in prompt, commands and output (repeatable) |
| `--mask KIND`, `--mask-with TEXT` | Mask every `ipv4`, `email`, `url`, `path`, ... token in commands and output |
| `--cwd`, `--cols`, `--rows`, `--timeout` | Session setup (timeout sends Ctrl-C) |
| `--split-files`, `--file-label TEXT` | Markdown: heredoc payloads (`cat > p.yaml <<EOF`) as labeled `yaml`/`json`/`python`/... file blocks |
| `--fence-lang LANG` | Language tag on the console fence (default `console`) |
| `--prompt-newline` | Next prompt on its own line when output had no trailing newline |
| `--strict` | Exit 3 if redaction did not fully take |
| `--final-prompt`, `--fail-fast`, `--keep-comments`, `--no-rc`, `-o FILE` | |

After redaction termvey checks its own result and warns when something you
asked to hide is still visible, for example the directory hidden from the
prompt but printed by `pwd`.

For clean output, ask tools for plain progress the way you would for a
writeup: `docker compose --progress plain up -d`, `npm --no-progress`,
`curl -sS`, `wget -nv`.

Defaults can live in `~/.config/termvey/config.toml`; see
[`skills/termvey/references/options.md`](skills/termvey/references/options.md)
for the file format and every option.

## For agents

### Claude Code plugin (MCP server + skill)

This repository is a Claude Code plugin and its own marketplace. With
`termvey` installed on your `PATH`:

```sh
claude plugin marketplace add /path/to/termvey
claude plugin install termvey@termvey
```

That gives Claude:

- the **termvey MCP server** (`termvey mcp`, stdio) with tools
  `run_transcript`, `preview_prompt` and `split_script`;
- the **termvey skill** (`skills/termvey/SKILL.md`), which tells Claude
  when to use termvey (any PoC or steps to reproduce), how to write commands
  that behave in it, how to redact, and to never hand-edit the result.

### Any other MCP client

```sh
claude mcp add termvey -- termvey mcp          # Claude Code, server only
```

```json
{ "mcpServers": { "termvey": { "command": "termvey", "args": ["mcp"] } } }
```

The skill is a plain `SKILL.md`, so agents that read Agent Skills can use
`skills/termvey/` directly.

The server speaks MCP over newline-delimited JSON-RPC (protocol versions
2024-11-05 to 2025-11-25). Tools declare `outputSchema` and annotations
(`run_transcript` is marked destructive and open-world, because it runs
real commands; the other two are read-only), return `structuredContent`,
and send `notifications/progress` after each command when the client gives
a progress token. Bad arguments come back as tool errors (`isError`) so the
model can correct itself.

## Design

```
session  ── bash -i in a pty; markers frame prompt / output / exit code
   │         raw steps: prompt bytes, command, output bytes, exit code
screen   ── terminal emulator: \r, \b, tabs, erase-line, SGR → Style
   │         every cell tagged with role (prompt, command, continuation,
   ▼         output) and step
doc      ── Document: lines of Spans {text, role, step, style}
   │
transform── PromptPath, Mask (by token kind), Replace … edit the Document
   │
render   ── plain | ansi | markdown | json | tokens
```

`tokens` splits each line into typed tokens (`path`, `url`, `ipv4`,
`email`, `number`, `word`, `punct`, `space`) with byte offsets. Output rules
are written against this structure ("every IPv4 in output", "the path in
the prompt of step 2", "this span's color") instead of raw escape codes. A
new rule is one more `Transform` in `src/transform.rs`. `Line::rewrite`
does the edit and keeps styles and roles intact.

## How the capture works, and limits

- Bash starts with a generated rcfile: it sources `~/.bashrc`, saves your
  `PS1`/`PS2`/`PROMPT_COMMAND`, then turns off its own prompt, echo and
  history (your history file is not touched). After each command it expands
  your prompt with `${PS1@P}` (bash 4.4+), with `$?` set, so prompts that
  show exit status, git branch or starship modules render as they do for you.
- Commands read stdin from `/dev/null`, so nothing can hang on input.
  Programs that read `/dev/tty` directly (e.g. `sudo` password prompts) hit
  the timeout and get Ctrl-C.
- Output from background jobs lands under whatever command runs next;
  redirect it to a file.
- `--replace` matches within one line.
- Bash only for now; the shell-specific part is `src/session.rs`.
- It runs real commands with your shell configuration. When an agent drives
  it, review the commands, use a scratch directory and keep timeouts on.
