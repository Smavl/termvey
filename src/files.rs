//! Recognise commands that write a file from a heredoc, so a report can
//! show the payload as a labeled file block instead of console input.
//!
//! Handled forms (first word `cat`, `tee` or `sudo tee`):
//! `cat > F <<'EOF'`, `cat <<EOF > F`, `cat >>F <<-EOF`,
//! `tee F <<EOF`, `tee -a F >/dev/null <<"EOF"`.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileBlock {
    pub name: String,
    /// Fence language guessed from the extension ("" if unknown).
    pub lang: String,
    pub content: String,
}

fn unquote(s: &str) -> &str {
    let s = s.trim_start_matches('\\');
    s.strip_prefix('\'')
        .and_then(|x| x.strip_suffix('\''))
        .or_else(|| s.strip_prefix('"').and_then(|x| x.strip_suffix('"')))
        .unwrap_or(s)
}

pub fn lang_for(name: &str) -> &'static str {
    let base = name.rsplit('/').next().unwrap_or(name).to_ascii_lowercase();
    if base == "dockerfile" {
        return "dockerfile";
    }
    if base == "makefile" {
        return "makefile";
    }
    let ext = base.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext {
        "yaml" | "yml" => "yaml",
        "json" => "json",
        "py" => "python",
        "tex" => "tex",
        "sh" | "bash" => "bash",
        "zsh" => "zsh",
        "js" | "mjs" | "cjs" => "javascript",
        "ts" => "typescript",
        "xml" | "svg" => "xml",
        "html" | "htm" => "html",
        "php" => "php",
        "rb" => "ruby",
        "go" => "go",
        "rs" => "rust",
        "c" | "h" => "c",
        "cpp" | "cc" | "hpp" => "cpp",
        "java" => "java",
        "sql" => "sql",
        "toml" => "toml",
        "ini" | "conf" | "cfg" => "ini",
        "md" => "markdown",
        "txt" => "text",
        "csv" => "csv",
        "ps1" => "powershell",
        _ => "",
    }
}

/// The file a heredoc command writes, with its body, if it is one.
pub fn heredoc_file(command: &str) -> Option<FileBlock> {
    let mut lines = command.split('\n');
    let first = lines.next()?;
    let rest: Vec<&str> = lines.collect();
    if first.contains('|') || first.contains(';') || first.contains("&&") || rest.len() < 2 {
        return None;
    }
    let words: Vec<&str> = first.split_whitespace().collect();
    let tool = match words.as_slice() {
        ["sudo", "tee", ..] => "tee",
        [w, ..] => w,
        [] => return None,
    };
    if tool != "cat" && tool != "tee" {
        return None;
    }

    // heredoc delimiter: <<EOF, << 'EOF', <<-"EOF", <<\EOF
    let at = first.find("<<")?;
    if first[at..].starts_with("<<<") {
        return None;
    }
    let after = first[at + 2..].trim_start();
    let strip_tabs = after.starts_with('-');
    let after = after.trim_start_matches('-').trim_start();
    let delim_word = after
        .split(|c: char| c.is_whitespace() || c == '>')
        .next()?;
    let delim = unquote(delim_word);
    if delim.is_empty() {
        return None;
    }

    // target file: the word after > / >> (not >&, 2>, /dev/null), or tee's argument
    let mut target: Option<String> = None;
    let without_heredoc = format!("{} {}", &first[..at], &after[delim_word.len()..]);
    let toks: Vec<&str> = without_heredoc.split_whitespace().collect();
    let mut i = 0;
    while i < toks.len() {
        let t = toks[i];
        let redirect = t.strip_prefix(">>").or_else(|| t.strip_prefix('>'));
        if let Some(r) = redirect.filter(|_| !t.starts_with(">&")) {
            let f = if r.is_empty() {
                toks.get(i + 1).copied().unwrap_or("")
            } else {
                r
            };
            if !f.is_empty() && f != "/dev/null" && tool == "cat" {
                target = Some(unquote(f).to_string());
            }
            if r.is_empty() {
                i += 1;
            }
        } else if tool == "tee"
            && target.is_none()
            && i > 0
            && !t.starts_with('-')
            && t != "tee"
            && t != "sudo"
        {
            target = Some(unquote(t).to_string());
        }
        i += 1;
    }
    let name = target.filter(|n| !n.is_empty())?;

    let last = rest.last()?;
    let end_line = if strip_tabs {
        last.trim_start_matches('\t')
    } else {
        last
    };
    if end_line.trim_end() != delim {
        return None;
    }
    let body: Vec<&str> = rest[..rest.len() - 1]
        .iter()
        .map(|l| {
            if strip_tabs {
                l.trim_start_matches('\t')
            } else {
                l
            }
        })
        .collect();
    let mut content = body.join("\n");
    content.push('\n');
    Some(FileBlock {
        lang: lang_for(&name).to_string(),
        name,
        content,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_heredoc_writes() {
        let f = heredoc_file("cat > payload.yaml <<'EOF'\na: 1\nb: [x]\nEOF").unwrap();
        assert_eq!(
            (f.name.as_str(), f.lang.as_str(), f.content.as_str()),
            ("payload.yaml", "yaml", "a: 1\nb: [x]\n")
        );
        assert_eq!(
            heredoc_file("cat <<EOF >x.json\n{}\nEOF").unwrap().name,
            "x.json"
        );
        assert_eq!(
            heredoc_file("tee -a exp.py >/dev/null <<\"EOF\"\nprint(1)\nEOF")
                .unwrap()
                .lang,
            "python"
        );
        assert_eq!(
            heredoc_file("cat >>s.tex <<-EOF\n\t\\x\n\tEOF")
                .unwrap()
                .content,
            "\\x\n"
        );
        assert!(heredoc_file("cat <<EOF\nhi\nEOF").is_none()); // prints, writes no file
        assert!(heredoc_file("cat <<EOF | sh\nid\nEOF").is_none());
        assert!(heredoc_file("cat > a.txt <<EOF\nunterminated").is_none());
    }
}
