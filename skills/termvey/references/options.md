# termvey option reference

## run_transcript arguments (MCP) and CLI flags

| MCP argument | CLI flag | Default | Meaning |
| --- | --- | --- | --- |
| `commands` | `-c CMD` (repeat) | | Commands in order, as typed. One entry may span lines. |
| `script` | `SCRIPT` / stdin | | A script, split into commands the way bash reads it. |
| `format` | `-f` | MCP: `markdown`, CLI: `plain` | `markdown`, `plain`, `ansi`, `json`, `tokens` |
| `path` | `--path`, `--no-path` | `keep` | `keep`, `basename`, `hide`: the directory in the prompt |
| `path_placeholder` | `--path-placeholder` | empty | Shown where a hidden path was |
| `replace` | `--replace FROM=TO` | | Literal replacements everywhere |
| `mask` | `--mask KIND` | | Token kinds to mask in commands and output: `ipv4`, `email`, `url`, `path`, `number`, `word` |
| `mask_with` | `--mask-with` | `[REDACTED]` | Text for masked tokens |
| `cwd` | `--cwd` | server/current dir | Start directory |
| `timeout_secs` | `--timeout` | 30 | Per command, then Ctrl-C |
| `cols` / `rows` | `--cols` / `--rows` | 100 / 30 | Terminal size |
| `final_prompt` | `--final-prompt` | false | End on an empty prompt |
| `fail_fast` | `--fail-fast` | false | Stop at the first non-zero exit |
| `keep_comments` | `--keep-comments` | false | Show `# comments` from a script as typed |
| `load_rc` | `--no-rc` | true | Source `~/.bashrc` |

Transforms run in this order: prompt path, mask, then replacements, so a
`replace` always has the last word.

## Config file

`~/.config/termvey/config.toml` (or `--config FILE`). It provides defaults
for both the CLI and the MCP server; per-call arguments override it.

```toml
format = "markdown"
final_prompt = false

[prompt]
path = "hide"
path_placeholder = "~"

[redact]
replace = [{ from = "/home/alice", to = "/home/user" }, { from = "alice-laptop", to = "box" }]
mask = ["ipv4"]
mask_with = "x.x.x.x"

[session]
cols = 100
rows = 30
timeout = 30
load_rc = true
```

## Output formats

- `plain`: what you'd get selecting the terminal and copying.
- `markdown`: `plain` inside a ```` ```console ```` fence (fence grows if the
  output itself contains backticks).
- `ansi`: colors as SGR escape codes; each line starts and ends reset.
- `json`: `steps[]` with `index`, `prompt`, `command`, `output`,
  `exit_code` (null if the shell exited), `timed_out`; plus `stop_reason`
  (`shell_exited`, `fail_fast` or null), `commands_given`, `transcript`.
- `tokens`: the full document. `lines[]`, each with `text`, `spans[]`
  (`text`, `role`: `prompt|command|continuation|output`, `step`, `style`:
  `fg`/`bg` as a palette index or `[r,g,b]`, `bold`, `dim`, `italic`,
  `underline`, `inverse`, ...) and `tokens[]` (`kind`, `text`, `start`,
  `end` byte offsets in `text`). Use it to inspect output structurally,
  e.g. to find which IPs or paths appear before choosing a mask.
