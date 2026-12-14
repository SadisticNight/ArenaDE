#![forbid(unsafe_code)]

//! Lightweight Zsh (primary) and Bash shell integration hooks for `rx-terminal`.
//! Reports live CWD (`OSC 7`) and prompt/command exit marks (`OSC 133;A/C/D`).

use std::path::{Path, PathBuf};

use portable_pty::CommandBuilder;

const ZSH_INTEGRATION: &str = r#"# ArenaDE rx-terminal Zsh integration (OSC 7 + OSC 133)
[[ -o interactive ]] || return 0
autoload -Uz add-zsh-hook 2>/dev/null || return 0

__arenade_osc7() {
    printf '\033]7;file://%s%s\033\\' "${HOST:-localhost}" "$PWD"
}

__arenade_precmd() {
    local rc=$?
    printf '\033]133;D;%d\033\\' "$rc"
    __arenade_osc7
    printf '\033]133;A\033\\'
}

__arenade_preexec() {
    printf '\033]133;C\033\\'
}

add-zsh-hook precmd __arenade_precmd
add-zsh-hook preexec __arenade_preexec
"#;

const ZSH_SHIM_ZSHENV: &str = r#"# Restore user ZDOTDIR immediately so subshells and user tools see the real directory.
typeset -g __ARENADE_USER_ZDOTDIR="${ARENADE_ORIG_ZDOTDIR:-$HOME}"
if [[ -n "$ARENADE_ORIG_ZDOTDIR" ]]; then
    export ZDOTDIR="$ARENADE_ORIG_ZDOTDIR"
else
    unset ZDOTDIR
fi
[[ -r "$__ARENADE_USER_ZDOTDIR/.zshenv" ]] && source "$__ARENADE_USER_ZDOTDIR/.zshenv"
"#;

const ZSH_SHIM_ZPROFILE: &str = r#"[[ -r "${__ARENADE_USER_ZDOTDIR:-$HOME}/.zprofile" ]] && source "${__ARENADE_USER_ZDOTDIR:-$HOME}/.zprofile"
"#;

const ZSH_SHIM_ZSHRC: &str = r#"[[ -r "${__ARENADE_USER_ZDOTDIR:-$HOME}/.zshrc" ]] && source "${__ARENADE_USER_ZDOTDIR:-$HOME}/.zshrc"
[[ -r "${ARENADE_TERM_DATA_DIR}/shell-integration.zsh" ]] && source "${ARENADE_TERM_DATA_DIR}/shell-integration.zsh"
"#;

const ZSH_SHIM_ZLOGIN: &str = r#"[[ -r "${__ARENADE_USER_ZDOTDIR:-$HOME}/.zlogin" ]] && source "${__ARENADE_USER_ZDOTDIR:-$HOME}/.zlogin"
"#;

const BASH_INTEGRATION: &str = r#"# ArenaDE rx-terminal Bash integration (OSC 7 + OSC 133)
[[ $- == *i* ]] || return 0
__arenade_bash_prompt() {
    local rc=$?
    printf '\033]133;D;%d\033\\' "$rc"
    printf '\033]7;file://%s%s\033\\' "${HOSTNAME:-localhost}" "$PWD"
    printf '\033]133;A\033\\'
}
if [[ -z "${__arenade_bash_hooked:-}" ]]; then
    __arenade_bash_hooked=1
    if [[ -n "${PROMPT_COMMAND:-}" ]]; then
        PROMPT_COMMAND="__arenade_bash_prompt;${PROMPT_COMMAND}"
    else
        PROMPT_COMMAND="__arenade_bash_prompt"
    fi
fi
"#;

const BASH_RC_SHIM: &str = r#"[ -r /etc/bash.bashrc ] && . /etc/bash.bashrc
[ -r "$HOME/.bashrc" ] && . "$HOME/.bashrc"
[ -r "${ARENADE_TERM_DATA_DIR}/shell-integration.bash" ] && . "${ARENADE_TERM_DATA_DIR}/shell-integration.bash"
"#;

fn data_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("arenade").join("terminal")
}

pub(crate) fn ensure_scripts_installed() -> Option<PathBuf> {
    let dir = data_dir();
    let zsh_dir = dir.join("zsh-shim");
    std::fs::create_dir_all(&zsh_dir).ok()?;
    std::fs::write(dir.join("shell-integration.zsh"), ZSH_INTEGRATION).ok()?;
    std::fs::write(dir.join("shell-integration.bash"), BASH_INTEGRATION).ok()?;
    std::fs::write(dir.join("bash-rc.sh"), BASH_RC_SHIM).ok()?;
    std::fs::write(zsh_dir.join(".zshenv"), ZSH_SHIM_ZSHENV).ok()?;
    std::fs::write(zsh_dir.join(".zprofile"), ZSH_SHIM_ZPROFILE).ok()?;
    std::fs::write(zsh_dir.join(".zshrc"), ZSH_SHIM_ZSHRC).ok()?;
    std::fs::write(zsh_dir.join(".zlogin"), ZSH_SHIM_ZLOGIN).ok()?;
    Some(dir)
}

pub(crate) fn apply_shell_integration(cmd: &mut CommandBuilder, program_path: &str, enabled: bool) {
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM_PROGRAM", "rx-terminal");
    cmd.env("ARENADE_TERMINAL", "1");
    cmd.env("WT_SESSION", "arenade-wt");

    if !enabled {
        return;
    }
    let Some(dir) = ensure_scripts_installed() else {
        return;
    };
    let Some(base) = Path::new(program_path).file_name().and_then(|s| s.to_str()) else {
        return;
    };
    cmd.env("ARENADE_TERM_DATA_DIR", dir.to_string_lossy().as_ref());

    if base == "zsh" {
        if let Ok(orig) = std::env::var("ZDOTDIR") {
            if !orig.is_empty() {
                cmd.env("ARENADE_ORIG_ZDOTDIR", orig);
            }
        }
        cmd.env("ZDOTDIR", dir.join("zsh-shim").to_string_lossy().as_ref());
    } else if base == "bash" {
        let rc = dir.join("bash-rc.sh");
        cmd.arg("--rcfile");
        cmd.arg(rc.to_string_lossy().as_ref());
    }
}
