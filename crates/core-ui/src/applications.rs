use std::path::{Path, PathBuf};

/// Opens office documents with Artcraft first, then an installed LibreOffice launcher.
/// Returns false for other files or when no office application could be started.
pub fn open_office_document(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    if ![
        "docx", "doc", "odt", "rtf", "xlsx", "xls", "xlsm", "ods", "csv", "tsv", "pptx", "ppt",
        "odp",
    ]
    .iter()
    .any(|candidate| extension.eq_ignore_ascii_case(candidate))
    {
        return false;
    }
    for name in ["artcraft", "libreoffice", "libreoffice25.8", "soffice"] {
        if let Some(binary) = crate::config::find_executable(name) {
            if std::process::Command::new(binary)
                .arg(path)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .is_ok()
            {
                return true;
            }
        }
    }
    false
}

pub fn application_dirs() -> Vec<PathBuf> {
    let user = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    let system = std::env::var_os("XDG_DATA_DIRS")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    user.into_iter()
        .chain(std::env::split_paths(&system).filter(|p| p.is_absolute()))
        .map(|p| p.join("applications"))
        .collect()
}

pub fn installed_launcher(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "desktop")
        && !path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
        && application_dirs().iter().any(|dir| {
            path.starts_with(dir)
                && path
                    .parent()
                    .and_then(|p| p.canonicalize().ok())
                    .zip(dir.canonicalize().ok())
                    .is_some_and(|(parent, root)| parent.starts_with(root))
        })
        && path.is_file()
}

/// Parse an application's Exec line for a launch without file or URL inputs.
pub fn desktop_exec(raw: &str, name: &str, icon: &str, path: Option<&Path>) -> Option<Vec<String>> {
    // Desktop Entry string escapes are decoded before Exec quoting.
    let mut decoded = String::with_capacity(raw.len());
    let mut raw = raw.chars();
    while let Some(ch) = raw.next() {
        decoded.push(if ch == '\\' {
            match raw.next()? {
                's' => ' ',
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                '\\' => '\\',
                _ => return None,
            }
        } else {
            ch
        });
    }

    let mut words = Vec::new();
    let mut chars = decoded.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch.is_ascii_whitespace() {
            continue;
        }
        let mut word = String::new();
        let quoted = ch == '"';
        if quoted {
            loop {
                match chars.next()? {
                    '"' => break,
                    '\\' => match chars.next()? {
                        escaped @ ('"' | '\\' | '`' | '$') => word.push(escaped),
                        _ => return None,
                    },
                    ch => word.push(ch),
                }
            }
            if chars.peek().is_some_and(|c| !c.is_ascii_whitespace()) {
                return None;
            }
        } else {
            word.push(ch);
            while chars.peek().is_some_and(|c| !c.is_ascii_whitespace()) {
                word.push(chars.next()?);
            }
            if word.contains([
                '"', '\'', '\\', '>', '<', '~', '|', '&', ';', '$', '*', '?', '#', '(', ')', '`',
            ]) {
                return None;
            }
        }
        words.push((word, quoted));
    }

    let mut args = Vec::new();
    let mut file_field = false;
    for (index, (word, quoted)) in words.into_iter().enumerate() {
        if word == "%i" && !quoted && index > 0 {
            if !icon.is_empty() {
                args.extend(["--icon".into(), icon.into()]);
            }
            continue;
        }
        let mut expanded = String::new();
        let mut chars = word.chars();
        while let Some(ch) = chars.next() {
            if ch != '%' {
                expanded.push(ch);
                continue;
            }
            let code = chars.next()?;
            if code == '%' {
                expanded.push('%');
                continue;
            }
            if quoted || index == 0 {
                return None;
            }
            match code {
                'f' | 'F' | 'u' | 'U' => {
                    if file_field || (matches!(code, 'F' | 'U') && word.len() != 2) {
                        return None;
                    }
                    file_field = true;
                }
                'c' => expanded.push_str(name),
                'k' => {
                    if let Some(path) = path {
                        expanded.push_str(path.to_str()?);
                    }
                }
                'd' | 'D' | 'n' | 'N' | 'v' | 'm' => {}
                _ => return None,
            }
        }
        if index == 0 && (expanded.is_empty() || expanded.contains('=')) {
            return None;
        }
        if quoted || !expanded.is_empty() {
            args.push(expanded);
        }
    }
    (!args.is_empty()).then_some(args)
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DesktopFileInfo {
    pub name: core_arena::InlineStr<64>,
    pub icon: crate::IconRef,
}

pub fn desktop_file_info(path: &Path) -> Option<DesktopFileInfo> {
    let raw = crate::security::read_text(path, crate::security::DESKTOP_LIMIT).ok()?;
    let mut main_section = false;
    let mut name = core_arena::InlineStr::<64>::new();
    let mut icon = crate::IconRef::new();
    let mut has_exec = false;
    for line in raw.lines().map(str::trim) {
        if line.starts_with('[') && line.ends_with(']') {
            main_section = line == "[Desktop Entry]";
        } else if main_section {
            if let Some((key, value)) = line.split_once('=') {
                match key.trim() {
                    "Name" if name.is_empty() => {
                        name = core_arena::InlineStr::from_str_truncate(value.trim());
                    }
                    "Icon" if icon.is_empty() => {
                        icon = crate::IconRef::from_str_truncate(value.trim());
                    }
                    "Exec" if !value.trim().is_empty() => has_exec = true,
                    "Hidden" if value.trim().eq_ignore_ascii_case("true") => return None,
                    "Type" if value.trim() != "Application" => return None,
                    _ => {}
                }
            }
        }
    }
    if name.is_empty() || !has_exec {
        return None;
    }
    if icon.is_empty() {
        icon = crate::IconRef::from_str_truncate("application-x-executable");
    }
    Some(DesktopFileInfo { name, icon })
}

pub fn desktop_file_exec(path: &Path) -> Option<Vec<String>> {
    let raw = crate::security::read_text(path, crate::security::DESKTOP_LIMIT).ok()?;
    let mut main_section = false;
    let mut name = "";
    let mut icon = "";
    let mut exec = None;
    for line in raw.lines().map(str::trim) {
        if line.starts_with('[') && line.ends_with(']') {
            main_section = line == "[Desktop Entry]";
        } else if main_section {
            if let Some((key, value)) = line.split_once('=') {
                match key.trim() {
                    "Name" => name = value.trim(),
                    "Icon" => icon = value.trim(),
                    "Exec" if exec.is_none() => exec = Some(value.trim()),
                    "Hidden" if value.trim().eq_ignore_ascii_case("true") => return None,
                    "Type" if value.trim() != "Application" => return None,
                    _ => {}
                }
            }
        }
    }
    desktop_exec(exec?, name, icon, Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_expansion_preserves_argument_boundaries() {
        let args = desktop_exec(
            r#"app "two words; literal" "" %c %i %k %% %U"#,
            "A name; literal",
            "an icon",
            Some(Path::new("/a b/app.desktop")),
        )
        .unwrap();
        assert_eq!(
            args,
            [
                "app",
                "two words; literal",
                "",
                "A name; literal",
                "--icon",
                "an icon",
                "/a b/app.desktop",
                "%"
            ]
        );
        let encoded = crate::security::encode_command(&args).unwrap();
        assert_eq!(crate::security::split_command(&encoded), Some(args));
        assert!(desktop_exec("app %z", "", "", None).is_none());
        assert!(desktop_exec("app \"unterminated", "", "", None).is_none());
    }

    #[test]
    fn desktop_file_info_parses_application_and_rejects_hidden_or_non_app() {
        let dir = std::env::temp_dir().join(format!("arenade-appinfo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let app_path = dir.join("calc.desktop");
        std::fs::write(
            &app_path,
            "[Desktop Entry]\nType=Application\nName=Calculadora\nExec=rx-calc\nIcon=rx-calc\n",
        )
        .unwrap();
        let info = desktop_file_info(&app_path).unwrap();
        assert_eq!(info.name.as_str(), "Calculadora");
        assert_eq!(info.icon.as_str(), "rx-calc");

        let hidden_path = dir.join("hidden.desktop");
        std::fs::write(
            &hidden_path,
            "[Desktop Entry]\nType=Application\nName=Hidden\nExec=foo\nHidden=true\n",
        )
        .unwrap();
        assert!(desktop_file_info(&hidden_path).is_none());

        let link_path = dir.join("link.desktop");
        std::fs::write(
            &link_path,
            "[Desktop Entry]\nType=Link\nName=Web\nURL=https://example.com\n",
        )
        .unwrap();
        assert!(desktop_file_info(&link_path).is_none());

        let long_icon = "/home/usuario_con_un_nombre_muy_largo_para_la_regresion_de_iconos_ubuntu/.local/share/icons/hicolor/256x256/apps/antigravity.png";
        assert!(long_icon.len() > 96);
        let long_path = dir.join("antigravity.desktop");
        std::fs::write(
            &long_path,
            format!("[Desktop Entry]\nType=Application\nName=Antigravity\nExec=antigravity\nIcon={long_icon}\n"),
        )
        .unwrap();
        let long_info = desktop_file_info(&long_path).unwrap();
        assert_eq!(long_info.icon.as_str(), long_icon);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
