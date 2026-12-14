#![forbid(unsafe_code)]

//! Wayland password prompt for SSH and sudo.

use std::io::Write as _;

use core_ui::{
    prompt_password_xdg, prompt_password_xdg_with_mask, wipe_inline_secret, PasswordPromptConfig,
};

fn parse_askpass_mode(args: &[String]) -> (bool, String) {
    if args.first().is_some_and(|a| a == "--sudo") {
        let prompt = args[1..].join(" ").trim().to_string();
        return (true, prompt);
    }
    let prompt = args.join(" ");
    let trimmed = prompt.trim();
    if let Some(rest) = trimmed.strip_prefix("sudo:") {
        return (true, rest.trim().to_string());
    }
    if trimmed.starts_with("[sudo]") {
        return (true, trimmed.to_string());
    }
    (false, trimmed.to_string())
}

fn format_prompt_heading(prompt: &str) -> (&'static str, &str) {
    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        (
            "Autenticación SSH",
            "Ingresa la contraseña o frase de paso:",
        )
    } else {
        ("Autenticación SSH", trimmed)
    }
}

pub fn run_main() {
    let args: Vec<String> = core_arena::applet_args().collect();
    if args.first().is_some_and(|a| a == "--self-test") {
        let (h, m) =
            format_prompt_heading("Enter passphrase for key '/home/user/.ssh/id_ed25519':");
        assert_eq!(h, "Autenticación SSH");
        assert!(m.contains("passphrase"));
        let (is_sudo, msg) = parse_askpass_mode(&["sudo: Ingresá tu contraseña".into()]);
        assert!(is_sudo);
        assert_eq!(msg, "Ingresá tu contraseña");
        println!("rx-askpass self-test ok");
        return;
    }
    if args.first().is_some_and(|a| a == "-h" || a == "--help") {
        println!("Uso: SSH_ASKPASS=rx-askpass ssh ...");
        return;
    }

    let (sudo, prompt) = parse_askpass_mode(&args);
    let (heading, message) = if sudo {
        (
            "Autenticación de administrador",
            if prompt.is_empty() {
                "Ingresá tu contraseña"
            } else {
                prompt.as_str()
            },
        )
    } else {
        format_prompt_heading(&prompt)
    };
    let cfg = PasswordPromptConfig {
        app_id: "rx-askpass",
        window_title: if sudo {
            "Autenticación — ArenaDE"
        } else {
            "SSH AskPass — ArenaDE"
        },
        heading,
        message,
        subtitle: if sudo {
            ""
        } else {
            "Solicitado vía SSH_ASKPASS"
        },
        placeholder: if sudo {
            "Contraseña"
        } else {
            "Contraseña / frase de paso"
        },
        confirm_label: "Aceptar",
    };

    let result = if sudo {
        prompt_password_xdg_with_mask::<'*'>(&cfg)
    } else {
        prompt_password_xdg(&cfg)
    };
    match result {
        Ok(Some(mut pw)) => {
            let mut out = std::io::stdout().lock();
            let result = writeln!(out, "{}", pw.as_str()).and_then(|()| out.flush());
            wipe_inline_secret(&mut pw);
            if result.is_err() {
                std::process::exit(1);
            }
        }
        Ok(None) => std::process::exit(1),
        Err(err) => {
            eprintln!("rx-askpass: error Wayland: {err}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_prompt_when_empty() {
        let (h, m) = format_prompt_heading("  ");
        assert_eq!(h, "Autenticación SSH");
        assert!(!m.is_empty());
    }

    #[test]
    fn detects_sudo_and_ssh_modes() {
        assert_eq!(
            parse_askpass_mode(&["--sudo".into(), "Ingresá clave".into()]),
            (true, "Ingresá clave".into())
        );
        assert_eq!(
            parse_askpass_mode(&["sudo: Contraseña para instalar".into()]),
            (true, "Contraseña para instalar".into())
        );
        assert_eq!(
            parse_askpass_mode(&["[sudo] password for user:".into()]),
            (true, "[sudo] password for user:".into())
        );
        assert_eq!(
            parse_askpass_mode(&["Enter passphrase for key".into()]),
            (false, "Enter passphrase for key".into())
        );
    }
}
