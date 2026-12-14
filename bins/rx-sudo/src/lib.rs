#![forbid(unsafe_code)]

//! Graphical privilege delegation through Polkit.

use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
struct SudoArgs {
    target_user: Option<String>,
    command: Vec<String>,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<SudoArgs, String> {
    let mut iter = args.into_iter().peekable();
    let mut target_user: Option<String> = None;
    let mut command: Vec<String> = Vec::new();
    let mut after_sep = false;

    while let Some(arg) = iter.next() {
        if after_sep {
            command.push(arg);
            continue;
        }
        match arg.as_str() {
            "--" => after_sep = true,
            "-p" | "--pkexec" => {}
            "-u" | "--user" => {
                let u = iter
                    .next()
                    .ok_or_else(|| "falta argumento para -u/--user".to_string())?;
                target_user = Some(u);
            }
            _ if arg.starts_with('-') && command.is_empty() => {
                return Err(format!("opción desconocida: {arg}"));
            }
            _ => {
                command.push(arg);
                after_sep = true;
            }
        }
    }

    if command.is_empty() {
        return Err("uso: rx-sudo [-u usuario] [--] <comando> [args...]".to_string());
    }
    Ok(SudoArgs {
        target_user,
        command,
    })
}

fn resolve_command(program: &str) -> Option<PathBuf> {
    let path = Path::new(program);
    if path.is_absolute() {
        return Some(path.to_owned());
    }
    if program.is_empty() || program.contains('/') {
        return None;
    }
    ["/usr/bin", "/usr/sbin", "/bin", "/sbin"]
        .iter()
        .map(|dir| Path::new(dir).join(program))
        .find(|candidate| candidate.is_file())
}

pub fn run_main() {
    let raw_args: Vec<String> = core_arena::applet_args().collect();
    if raw_args.iter().any(|a| a == "--self-test") {
        let parsed = parse_args(["-u", "root", "--", "id", "-u"].map(String::from)).unwrap();
        assert_eq!(parsed.target_user.as_deref(), Some("root"));
        assert_eq!(parsed.command, vec!["id", "-u"]);
        println!("rx-sudo self-test ok");
        return;
    }
    if raw_args.iter().any(|a| a == "-h" || a == "--help") {
        println!("Uso: rx-sudo [-u usuario] [--] <comando> [args...]");
        return;
    }

    let parsed = match parse_args(raw_args) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("rx-sudo: {err}");
            std::process::exit(2);
        }
    };

    let Some(executable) = resolve_command(&parsed.command[0]) else {
        eprintln!("rx-sudo: ejecutable no encontrado, indique una ruta absoluta");
        std::process::exit(2);
    };
    let result = core_ui::security::privileged_command(&executable, parsed.target_user.as_deref())
        .and_then(|mut command| command.args(&parsed.command[1..]).status());
    match result {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => {
            eprintln!("rx-sudo: {error}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_user_and_command() {
        let parsed = parse_args(["-u", "admin", "ls", "-la"].map(String::from)).unwrap();
        assert_eq!(parsed.target_user.as_deref(), Some("admin"));
        assert_eq!(parsed.command, vec!["ls", "-la"]);
    }
}
