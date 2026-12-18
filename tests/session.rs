//! End-to-end tests against a real bash (4.4+; set TERMVEY_TEST_BASH to
//! pick one, e.g. Homebrew's on macOS). `~/.bashrc` is not loaded, so the
//! results don't depend on the machine.

use std::time::Instant;
use termvey::config::{PathStyle, Settings};
use termvey::doc::{Document, StopReason};
use termvey::render::{self, StepView};
use termvey::tokens::TokenKind;

fn settings() -> Settings {
    Settings {
        load_rc: false,
        bash: std::env::var("TERMVEY_TEST_BASH").unwrap_or_else(|_| "bash".into()),
        timeout_secs: 10.0,
        cwd: Some(std::env::temp_dir()),
        ..Settings::default()
    }
}

fn doc(s: &Settings, cmds: &[&str]) -> Document {
    let cmds: Vec<String> = cmds.iter().map(|c| c.to_string()).collect();
    termvey::run(s, &cmds, |_, _, _| {}).expect("run")
}

fn steps(s: &Settings, cmds: &[&str]) -> Vec<StepView> {
    render::steps(&doc(s, cmds))
}

#[test]
fn state_carries_over_and_status_is_real() {
    let v = steps(
        &settings(),
        &[
            "cd /",
            "pwd",
            "export X=42",
            "echo $X",
            "false",
            "echo \"status=$?\"",
        ],
    );
    assert_eq!(v[1].output, "/\n");
    assert_eq!(v[3].output, "42\n");
    assert_eq!(v[4].exit_code, Some(1));
    // `$?` at the start of a command is the previous command's status
    assert_eq!(v[5].output, "status=1\n");
}

#[test]
fn multiline_commands_and_blank_lines() {
    let v = steps(
        &settings(),
        &[
            "cat <<EOF\na\n\nb\nEOF",
            "for i in 1 2; do\n  echo n=$i\ndone",
        ],
    );
    assert_eq!(v[0].output, "a\n\nb\n");
    assert_eq!(v[0].command, "cat <<EOF\na\n\nb\nEOF");
    assert_eq!(v[1].output, "n=1\nn=2\n");
}

#[test]
fn timeout_sends_ctrl_c_and_the_session_goes_on() {
    let s = Settings {
        timeout_secs: 0.5,
        ..settings()
    };
    let v = steps(&s, &["sleep 10", "echo after"]);
    assert!(v[0].timed_out);
    assert_eq!(v[0].exit_code, Some(130));
    assert!(v[0].output.starts_with("^C"), "{:?}", v[0].output);
    assert_eq!(v[1].output, "after\n");
}

#[test]
fn handled_ctrl_c_does_not_shift_later_output() {
    // The child handles SIGINT and exits normally, so bash runs the rest of
    // the command line: there are two end frames for this command.
    let s = Settings {
        timeout_secs: 0.5,
        ..settings()
    };
    let v = steps(
        &s,
        &[
            "bash -c 'trap \"echo caught; exit 0\" INT; sleep 10 & wait'",
            "echo next",
            "echo last",
        ],
    );
    assert!(v[0].timed_out);
    assert!(v[0].output.contains("caught"), "{:?}", v[0].output);
    assert_eq!(v[1].output, "next\n");
    assert_eq!(v[2].output, "last\n");
}

#[test]
fn prompt_changes_made_by_commands_are_kept() {
    let v = steps(
        &settings(),
        &["PS1='(venv) '\"$PS1\"", "true", "PS1='$ '", "true"],
    );
    assert!(v[1].prompt.starts_with("(venv) "), "{:?}", v[1].prompt);
    assert_eq!(v[3].prompt, "$ ");
}

#[test]
fn hidden_path_takes_its_separator_along() {
    let s = Settings {
        path: PathStyle::Hide,
        ..settings()
    };
    let v = steps(
        &s,
        &["PS1='[\\u@\\h:\\[\\e[36m\\]\\w\\[\\e[0m\\]]\\$ '", "true"],
    );
    assert!(
        v[1].prompt.ends_with("]$ ") && !v[1].prompt.contains(':'),
        "{:?}",
        v[1].prompt
    );
}

#[test]
fn shell_exit_stops_the_run() {
    let d = doc(&settings(), &["echo bye; exit 3", "echo never"]);
    assert_eq!(d.steps.len(), 1);
    assert_eq!(d.stop_reason, Some(StopReason::ShellExited));
    // interactive bash prints "exit", as it does in a real terminal
    assert_eq!(render::steps(&d)[0].output, "bye\nexit\n");
}

#[test]
fn masking_and_leak_warnings() {
    let s = Settings {
        mask: vec![TokenKind::Ipv4],
        ..settings()
    };
    let d = doc(
        &s,
        &["printf 'ip=10.1.2.3\\n'", "echo http://10.9.8.7:80/x"],
    );
    let t = render::plain(&d);
    assert!(!t.contains("10.1.2.3") && !t.contains("10.9.8.7"), "{t}");
    assert!(d.warnings.is_empty(), "{:?}", d.warnings);

    let s = Settings {
        path: PathStyle::Hide,
        ..settings()
    };
    let d = doc(&s, &["pwd"]);
    assert!(!d.warnings.is_empty(), "pwd prints the hidden directory");
}

#[test]
fn large_output_is_fast() {
    let t = Instant::now();
    let v = steps(&settings(), &["seq 1 200000"]);
    assert!(v[0].output.ends_with("199999\n200000\n"));
    assert!(t.elapsed().as_secs() < 15, "took {:?}", t.elapsed());
}
