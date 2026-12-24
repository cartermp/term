//! Generated zsh bootstrap: the `ZDOTDIR` files that source the user's real
//! configuration, then add the helper tools and shell-integration hooks
//! (live input buffer, working directory, and OSC 133 prompt/command marks).
use portable_pty::CommandBuilder;
use std::path::{Path, PathBuf};

/// POSIX single-quote escape a string for safe embedding between `'...'` in shell.
/// Every `'` in the value becomes `'\''` (end quote, escaped quote, reopen quote).
pub fn sh_sq_escape(s: &str) -> String {
    s.replace('\'', "'\\''")
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShellTools {
    pub term: Option<PathBuf>,
    pub tcat: Option<PathBuf>,
    pub tdiff: Option<PathBuf>,
    pub tjson: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellBootstrapFiles {
    pub zshenv: String,
    pub zshrc: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellEnvPlan {
    pub files: ShellBootstrapFiles,
    pub env: Vec<(String, String)>,
}

pub fn discover_shell_tools(exe_dir: Option<&Path>) -> ShellTools {
    let Some(exe_dir) = exe_dir else {
        return ShellTools::default();
    };
    let tool = |name: &str| {
        let path = exe_dir.join(name);
        path.exists().then_some(path)
    };
    ShellTools {
        term: tool("term"),
        tcat: tool("tcat"),
        tdiff: tool("tdiff"),
        tjson: tool("tjson"),
    }
}

pub fn build_shell_bootstrap_files(home: &str, tools: &ShellTools) -> ShellBootstrapFiles {
    let home = sh_sq_escape(home);
    let zshenv = format!("[ -f '{home}/.zshenv' ] && source '{home}/.zshenv'\n");

    let cat_fn = match tools.tcat.as_ref() {
        Some(path) => format!(
            "_TCAT='{}'\nfunction cat() {{\n  if [[ -t 1 ]] && [ $# -eq 1 ] && [ -f \"$1\" ]; then\n    \"$_TCAT\" \"$1\"\n  else\n    command cat \"$@\"\n  fi\n}}\n",
            sh_sq_escape(&path.display().to_string())
        ),
        None => String::new(),
    };
    let diff_fn = match tools.tdiff.as_ref() {
        Some(path) => format!(
            "export GIT_PAGER='{}'\nexport GIT_COLOR_UI=never\n",
            sh_sq_escape(&path.display().to_string())
        ),
        None => String::new(),
    };
    let json_fn = match tools.tjson.as_ref() {
        Some(path) => format!(
            "_TJSON='{}'\nfunction json() {{ \"$_TJSON\" \"$@\"; }}\n",
            sh_sq_escape(&path.display().to_string())
        ),
        None => String::new(),
    };
    // Default `git log` to `--reverse` so the most recent commit lands closest
    // to the prompt and scrolling up walks backward in time. Skip the
    // rewrite when the user already specified an ordering flag, and ignore
    // anything but the bare `git log ...` form — `command git log ...` is
    // always the escape hatch.
    let git_fn = r#"function git() {
  if [[ "$1" == "log" ]]; then
    local arg
    for arg in "$@"; do
      case "$arg" in --reverse|--no-reverse|--topo-order|--date-order|--author-date-order)
        command git "$@"
        return $?
      ;;
      esac
    done
    shift
    command git log --reverse "$@"
  else
    command git "$@"
  fi
}
"#;
    let suggest_extra_candidates = format!(
        "{}{}",
        if tools.tcat.is_some() {
            "        print -rl -- cat\n"
        } else {
            ""
        },
        if tools.tjson.is_some() {
            "        print -rl -- json\n"
        } else {
            ""
        }
    );
    let command_not_found_fn = match tools.term.as_ref() {
        Some(path) => format!(
            "_TERM_SELF='{}'\n\
             function command_not_found_handler() {{\n\
               emulate -L zsh\n\
               local cmd=\"$1\"\n\
               shift\n\
               print -u2 -- \"zsh: command not found: $cmd\"\n\
               if [[ -x \"$_TERM_SELF\" ]]; then\n\
                 local -a suggestions\n\
                 suggestions=(${{(@f)$({{\n\
        print -rl -- ${{(k)commands}}\n\
        print -rl -- ${{(k)builtins}}\n\
{suggest_extra_candidates}      }} | LC_ALL=C sort -u | \"$_TERM_SELF\" __suggest_command \"$cmd\" 2>/dev/null)}})\n\
                 if (( ${{#suggestions[@]}} > 0 )); then\n\
                   print -u2 -- 'Did you mean:'\n\
                   local suggestion\n\
                   for suggestion in $suggestions; do\n\
                     print -u2 -- \"  $suggestion\"\n\
                   done\n\
                   local -a retry_words\n\
                   retry_words=(\"${{suggestions[1]}}\" \"$@\")\n\
                   local retry_display=\"${{(j: :)retry_words}}\"\n\
                   if read -q \"reply?try '$retry_display'? y/n \"; then\n\
                     print -u2\n\
                     \"$retry_words[@]\"\n\
                     return $?\n\
                   fi\n\
                   print -u2\n\
                 fi\n\
               fi\n\
               return 127\n\
             }}\n",
            sh_sq_escape(&path.display().to_string())
        ),
        None => String::new(),
    };

    let zle_hooks = r#"
# Newlines travel as U+2028 because control bytes cannot appear inside an OSC,
# and semicolons as U+2029 because the parser keeps only 16 fields.
_term_encode() {
    emulate -L zsh
    local separator=$'\xe2\x80\xa8' semicolon=$'\xe2\x80\xa9'
    local -a lines=("${(@ps:\n:)1}")
    lines=("${(@)lines//($separator|$semicolon|[[:cntrl:]])/ }")
    lines=("${(@)lines//;/$semicolon}")
    REPLY="${(pj:$separator:)lines}"
}
_term_buf_report() {
    local REPLY
    _term_encode "$BUFFER"
    printf '\033]9002;%d;%s\033\\' "$CURSOR" "$REPLY"
}
_term_preexec_clear() { printf '\033]9002;0;\033\\'; }
_term_command_start() {
    local REPLY
    _term_encode "${1[1,4097]}"
    printf '\033]133;C;%s\033\\' "$REPLY"
}
_term_command_end() { printf '\033]133;D;%d\033\\' "$?"; }
_term_prompt_mark() { printf '\033]133;A\033\\'; }
_term_chpwd() { printf '\033]7;file://%s%s\033\\' "$HOST" "$PWD"; }
# Dynamic tab titles: CWD at prompt, command name while running
_term_title_precmd() {
    local dir="${PWD/#$HOME/~}"
    printf '\033]0;%s\033\\' "$dir"
}
_term_title_preexec() {
    # Show just the first word (command name) to keep it compact
    printf '\033]0;%s\033\\' "${1%% *}"
}
if autoload -Uz add-zle-hook-widget 2>/dev/null && (( ${+functions[add-zle-hook-widget]} )); then
    add-zle-hook-widget zle-line-pre-redraw _term_buf_report
fi
preexec_functions+=( _term_preexec_clear _term_command_start _term_title_preexec )
precmd_functions+=( _term_command_end _term_prompt_mark _term_title_precmd )
chpwd_functions+=( _term_chpwd )
_term_chpwd
_term_title_precmd
# Case-insensitive tab completion (e.g. c<TAB> completes Cargo.toml)
autoload -Uz compinit && compinit -C
zstyle ':completion:*' matcher-list 'm:{a-zA-Z}={A-Za-z}'
"#;
    let prompt_setup = concat!(
        "setopt PROMPT_SUBST\n",
        "_term_jj() { (( ${+functions[jj_prompt]} )) && jj_prompt; }\n",
        "PROMPT=\"%{\x1b[38;2;137;180;250m%}%~%{\x1b[0m%} $(_term_jj)%{\x1b[38;2;203;166;247m%}\u{276F}%{\x1b[0m%} \"\n",
    );
    let zshrc = format!(
        "ZDOTDIR='{home}'\n\
         [ -f '{home}/.zprofile' ] && source '{home}/.zprofile'\n\
         [ -f '{home}/.zshrc' ] && source '{home}/.zshrc'\n\
         {cat_fn}{diff_fn}{json_fn}{git_fn}{command_not_found_fn}{zle_hooks}{prompt_setup}"
    );

    ShellBootstrapFiles { zshenv, zshrc }
}

pub fn build_shell_env_plan(
    home: &str,
    tools: &ShellTools,
    zdotdir: &Path,
    has_lang: bool,
    has_lc_all: bool,
) -> ShellEnvPlan {
    let mut env = vec![
        (
            "ZDOTDIR".to_string(),
            zdotdir.to_string_lossy().into_owned(),
        ),
        ("TERM_PROGRAM".to_string(), "term".to_string()),
        (
            "TERM_PROGRAM_VERSION".to_string(),
            env!("CARGO_PKG_VERSION").to_string(),
        ),
    ];
    if !has_lang {
        env.push(("LANG".to_string(), "en_US.UTF-8".to_string()));
    }
    if !has_lc_all {
        env.push(("LC_ALL".to_string(), "en_US.UTF-8".to_string()));
    }
    ShellEnvPlan {
        files: build_shell_bootstrap_files(home, tools),
        env,
    }
}

pub fn write_shell_bootstrap_files(
    zdotdir: &Path,
    files: &ShellBootstrapFiles,
) -> std::io::Result<()> {
    std::fs::create_dir_all(zdotdir)?;
    std::fs::write(zdotdir.join(".zshenv"), &files.zshenv)?;
    std::fs::write(zdotdir.join(".zshrc"), &files.zshrc)?;
    Ok(())
}

pub fn setup_shell_env(cmd: &mut CommandBuilder) -> Vec<(String, String)> {
    let home = match std::env::var("HOME") {
        Ok(h) => h,
        Err(_) => return Vec::new(),
    };

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    let tools = discover_shell_tools(exe_dir.as_deref());
    let zdotdir = std::env::temp_dir().join(format!("term_zsh_{}", std::process::id()));
    let plan = build_shell_env_plan(
        &home,
        &tools,
        &zdotdir,
        std::env::var("LANG").is_ok(),
        std::env::var("LC_ALL").is_ok(),
    );
    if write_shell_bootstrap_files(&zdotdir, &plan.files).is_err() {
        return Vec::new();
    }
    for (key, value) in &plan.env {
        cmd.env(key, value);
    }
    plan.env
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn discover_shell_tools_finds_existing_neighbors() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("term"), b"").unwrap();
        std::fs::write(dir.path().join("tcat"), b"").unwrap();
        std::fs::write(dir.path().join("tdiff"), b"").unwrap();

        let tools = discover_shell_tools(Some(dir.path()));
        assert_eq!(tools.term, Some(dir.path().join("term")));
        assert_eq!(tools.tcat, Some(dir.path().join("tcat")));
        assert_eq!(tools.tdiff, Some(dir.path().join("tdiff")));
        assert_eq!(tools.tjson, None);
    }

    #[test]
    fn build_shell_bootstrap_files_include_aliases_hooks_and_escaping() {
        let tools = ShellTools {
            term: Some(PathBuf::from("/tmp/O'Brien/bin/term")),
            tcat: Some(PathBuf::from("/tmp/O'Brien/bin/tcat")),
            tdiff: Some(PathBuf::from("/tmp/O'Brien/bin/tdiff")),
            tjson: Some(PathBuf::from("/tmp/O'Brien/bin/tjson")),
        };

        let files = build_shell_bootstrap_files("/Users/O'Brien", &tools);
        assert!(files.zshenv.contains("[ -f '/Users/O'\\''Brien/.zshenv' ]"));
        assert!(
            files
                .zshrc
                .contains("_TERM_SELF='/tmp/O'\\''Brien/bin/term'")
        );
        assert!(files.zshrc.contains("_TCAT='/tmp/O'\\''Brien/bin/tcat'"));
        assert!(
            files
                .zshrc
                .contains("export GIT_PAGER='/tmp/O'\\''Brien/bin/tdiff'")
        );
        assert!(files.zshrc.contains("_TJSON='/tmp/O'\\''Brien/bin/tjson'"));
        assert!(files.zshrc.contains("function cat()"));
        assert!(
            files
                .zshrc
                .contains("if [[ -t 1 ]] && [ $# -eq 1 ] && [ -f \"$1\" ]")
        );
        assert!(files.zshrc.contains("function json()"));
        assert!(files.zshrc.contains("function git()"));
        assert!(files.zshrc.contains("command git log --reverse"));
        assert!(files.zshrc.contains("function command_not_found_handler()"));
        assert!(files.zshrc.contains("__suggest_command \"$cmd\""));
        assert!(
            files
                .zshrc
                .contains("retry_words=(\"${suggestions[1]}\" \"$@\")")
        );
        assert!(
            files
                .zshrc
                .contains("read -q \"reply?try '$retry_display'? y/n \"")
        );
        assert!(files.zshrc.contains("\"$retry_words[@]\""));
        assert!(
            files
                .zshrc
                .contains("add-zle-hook-widget zle-line-pre-redraw _term_buf_report")
        );
        assert!(files.zshrc.contains(
            "preexec_functions+=( _term_preexec_clear _term_command_start _term_title_preexec )"
        ));
        assert!(files.zshrc.contains(
            "precmd_functions+=( _term_command_end _term_prompt_mark _term_title_precmd )"
        ));
        assert!(files.zshrc.contains("autoload -Uz compinit && compinit -C"));
        assert!(files.zshrc.contains("PROMPT=\"%{"));
    }

    #[test]
    fn build_shell_env_plan_injects_only_missing_locale_vars() {
        let plan = build_shell_env_plan(
            "/Users/alice",
            &ShellTools::default(),
            Path::new("/tmp/term-zdotdir"),
            false,
            true,
        );
        assert!(
            plan.env
                .contains(&(String::from("ZDOTDIR"), String::from("/tmp/term-zdotdir")))
        );
        assert!(
            plan.env
                .contains(&(String::from("TERM_PROGRAM"), String::from("term")))
        );
        assert!(
            plan.env
                .contains(&(String::from("LANG"), String::from("en_US.UTF-8")))
        );
        assert!(!plan.env.iter().any(|(k, _)| k == "LC_ALL"));
    }

    #[test]
    fn write_shell_bootstrap_files_persists_expected_contents() {
        let dir = TempDir::new().unwrap();
        let files = build_shell_bootstrap_files("/Users/alice", &ShellTools::default());
        write_shell_bootstrap_files(dir.path(), &files).unwrap();

        assert_eq!(
            std::fs::read_to_string(dir.path().join(".zshenv")).unwrap(),
            files.zshenv
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".zshrc")).unwrap(),
            files.zshrc
        );
    }

    #[test]
    fn sh_sq_escape_plain_path_unchanged() {
        assert_eq!(sh_sq_escape("/Users/alice/.zshrc"), "/Users/alice/.zshrc");
    }

    #[test]
    fn sh_sq_escape_quote_in_path_becomes_posix_escaped() {
        // O'Brien → O'\''Brien  (end-quote, backslash-quote, reopen-quote)
        assert_eq!(sh_sq_escape("O'Brien"), "O'\\''Brien");
    }

    #[test]
    fn sh_sq_escape_multiple_quotes() {
        assert_eq!(sh_sq_escape("it's a 'test'"), "it'\\''s a '\\''test'\\''");
    }

    #[test]
    fn sh_sq_escape_empty_string_unchanged() {
        assert_eq!(sh_sq_escape(""), "");
    }

    #[test]
    fn sh_sq_escape_only_quote_becomes_escaped() {
        assert_eq!(sh_sq_escape("'"), "'\\''");
    }

    #[test]
    fn hooks_report_multi_line_text_without_control_bytes() {
        let files = build_shell_bootstrap_files("/nowhere", &ShellTools::default());
        let start = files.zshrc.find("_term_encode() {").unwrap();
        let end = files.zshrc.find("_term_preexec_clear() {").unwrap();
        let script = format!(
            "{}\n_term_encode $'a;\\n\\nb\\tc\\ed;'; print -rn -- \"$REPLY\"",
            &files.zshrc[start..end]
        );
        let Ok(output) = std::process::Command::new("zsh")
            .args(["-fc", &script])
            .output()
        else {
            return; // zsh is not installed
        };
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "a\u{2029}\u{2028}\u{2028}b c d\u{2029}"
        );
    }
}
