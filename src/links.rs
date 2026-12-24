//! Resolving paths printed by programs and choosing how to open them.
//!
//! Opening is deliberately conservative: files go to a text editor (never
//! executed or launched as apps), directories are revealed in Finder.
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub program: String,
    pub args: Vec<String>,
}

/// Expand `~`, anchor relative paths at `cwd` and collapse `.`/`..`
/// lexically. `None` when the path would be relative and there is no `cwd`.
pub fn resolve_path(raw: &str, cwd: &str, home: &str) -> Option<PathBuf> {
    let raw = raw.trim();
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let joined = if raw == "~" {
        PathBuf::from(home)
    } else if let Some(rest) = raw.strip_prefix("~/") {
        if home.is_empty() {
            return None;
        }
        Path::new(home).join(rest)
    } else if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        if cwd.is_empty() || !Path::new(cwd).is_absolute() {
            return None;
        }
        Path::new(cwd).join(raw)
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    Some(out)
}

/// Build the editor invocation from a template such as
/// `code -g {path}:{line}:{col}`. Arguments are split on whitespace and
/// placeholders substituted per argument, so no shell is involved. Without a
/// `{path}` placeholder the path is appended.
pub fn editor_command(
    template: &str,
    path: &Path,
    line: Option<u32>,
    col: Option<u32>,
) -> Option<Command> {
    let mut parts = template.split_whitespace();
    let program = parts.next()?.to_string();
    let path_text = path.to_string_lossy();
    let line = line.unwrap_or(1).to_string();
    let col = col.unwrap_or(1).to_string();
    let mut uses_path = false;
    let mut args: Vec<String> = parts
        .map(|part| {
            uses_path |= part.contains("{path}");
            part.replace("{path}", &path_text)
                .replace("{line}", &line)
                .replace("{col}", &col)
        })
        .collect();
    if !uses_path {
        args.push(path_text.into_owned());
    }
    Some(Command { program, args })
}

/// Default opener: text editor for files, Finder reveal for directories and
/// whenever `reveal` is requested.
pub fn open_command(path: &Path, is_dir: bool, reveal: bool) -> Command {
    let mut args = Vec::new();
    if reveal || is_dir {
        args.push("-R".to_string());
    } else {
        args.push("-t".to_string());
    }
    args.push(path.to_string_lossy().into_owned());
    Command {
        program: "open".to_string(),
        args,
    }
}

/// Command for Cmd+click (or Cmd+Shift+click to reveal) on a path.
pub fn command_for(
    editor_template: &str,
    path: &Path,
    is_dir: bool,
    line: Option<u32>,
    col: Option<u32>,
    reveal: bool,
) -> Command {
    if !reveal
        && !is_dir
        && let Some(command) = editor_command(editor_template, path, line, col)
    {
        return command;
    }
    open_command(path, is_dir, reveal)
}

/// Start a helper without waiting for it, and reap it when it exits.
pub fn launch(program: &str, args: &[String]) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::Builder::new()
        .name("helper-wait".into())
        .spawn(move || {
            let _ = child.wait();
        })
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_resolve_against_cwd_and_home() {
        assert_eq!(
            resolve_path("src/main.rs", "/work/app", "/Users/me").unwrap(),
            PathBuf::from("/work/app/src/main.rs")
        );
        assert_eq!(
            resolve_path("~/notes.md", "/work", "/Users/me").unwrap(),
            PathBuf::from("/Users/me/notes.md")
        );
        assert_eq!(
            resolve_path("/etc/hosts", "", "").unwrap(),
            PathBuf::from("/etc/hosts")
        );
        assert_eq!(
            resolve_path("../lib/a.rs", "/work/app", "/h").unwrap(),
            PathBuf::from("/work/lib/a.rs")
        );
        assert_eq!(
            resolve_path("./a.rs", "/work", "/h").unwrap(),
            PathBuf::from("/work/a.rs")
        );
    }

    #[test]
    fn unresolvable_paths_are_rejected() {
        assert!(resolve_path("a.rs", "", "/h").is_none());
        assert!(resolve_path("a.rs", "relative", "/h").is_none());
        assert!(resolve_path("~/a", "/w", "").is_none());
        assert!(resolve_path("", "/w", "/h").is_none());
        assert!(resolve_path("a\0b", "/w", "/h").is_none());
    }

    #[test]
    fn parent_components_cannot_climb_past_the_root() {
        assert_eq!(
            resolve_path("../../../../x", "/a/b", "/h").unwrap(),
            PathBuf::from("/x")
        );
    }

    #[test]
    fn editor_templates_substitute_per_argument() {
        let command = editor_command(
            "code -g {path}:{line}:{col}",
            Path::new("/w/a b.rs"),
            Some(12),
            None,
        )
        .unwrap();
        assert_eq!(command.program, "code");
        assert_eq!(command.args, ["-g", "/w/a b.rs:12:1"]);
    }

    #[test]
    fn templates_without_a_path_placeholder_append_the_path() {
        let command = editor_command("subl", Path::new("/w/a.rs"), None, None).unwrap();
        assert_eq!(command.args, ["/w/a.rs"]);
        assert!(editor_command("   ", Path::new("/w"), None, None).is_none());
    }

    #[test]
    fn files_open_as_text_and_directories_are_revealed() {
        let file = command_for("", Path::new("/w/a.command"), false, None, None, false);
        assert_eq!(
            file,
            Command {
                program: "open".into(),
                args: vec!["-t".into(), "/w/a.command".into()]
            }
        );
        let dir = command_for(
            "code {path}",
            Path::new("/w/App.app"),
            true,
            None,
            None,
            false,
        );
        assert_eq!(dir.args, ["-R", "/w/App.app"]);
        let reveal = command_for(
            "code {path}",
            Path::new("/w/a.rs"),
            false,
            Some(3),
            None,
            true,
        );
        assert_eq!(reveal.args, ["-R", "/w/a.rs"]);
        let editor = command_for(
            "code -g {path}:{line}",
            Path::new("/w/a.rs"),
            false,
            Some(3),
            None,
            false,
        );
        assert_eq!(editor.program, "code");
    }
}
