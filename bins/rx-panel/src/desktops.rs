//! labwc desktop creation runs only on explicit requests, outside drawing/input.
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc;

use core_ui::wayland::MAX_WINDOW_DESKTOPS;

pub(super) fn labwc_session() -> bool {
    std::env::var_os("LABWC_PID").is_some_and(|pid| !pid.is_empty())
}

// Ignore comments so example configurations cannot redirect the edit into a comment.
fn element(xml: &str, name: &str) -> Result<Option<(usize, usize, usize)>, String> {
    let mut offset = 0;
    while let Some(relative) = xml[offset..].find('<') {
        let start = offset + relative;
        if xml[start..].starts_with("<!--") {
            offset = start
                + xml[start..]
                    .find("-->")
                    .ok_or("Comentario XML incompleto")?
                + 3;
            continue;
        }
        let end = start + xml[start..].find('>').ok_or("Etiqueta XML incompleta")? + 1;
        let tag = xml[start + 1..end - 1].trim();
        if tag.trim_end_matches('/').split_whitespace().next() == Some(name) {
            if tag.ends_with('/') {
                return Ok(Some((start, end, end)));
            }
            let close = format!("</{name}>");
            let mut cursor = end;
            loop {
                let next = cursor + xml[cursor..].find('<').ok_or("Elemento XML incompleto")?;
                if xml[next..].starts_with("<!--") {
                    cursor = next + xml[next..].find("-->").ok_or("Comentario XML incompleto")? + 3;
                } else if xml[next..].starts_with(&close) {
                    return Ok(Some((start, end, next)));
                } else {
                    cursor = next + xml[next..].find('>').ok_or("Etiqueta XML incompleta")? + 1;
                }
            }
        }
        offset = end;
    }
    Ok(None)
}

fn with_desktop_count(xml: &str, count: usize) -> Result<String, String> {
    if !(2..=MAX_WINDOW_DESKTOPS).contains(&count) {
        return Err("Cantidad de escritorios fuera de rango".into());
    }
    let mut updated = xml.to_owned();
    if let Some((start, content, end)) = element(xml, "desktops")? {
        if content == end {
            updated.replace_range(
                start..end,
                &format!("<desktops><number>{count}</number></desktops>"),
            );
            return Ok(updated);
        }
        let body = &xml[content..end];
        if let Some((start, number_start, number_end)) = element(body, "number")? {
            if number_start == number_end {
                updated.replace_range(
                    content + start..content + number_end,
                    &format!("<number>{count}</number>"),
                );
            } else {
                updated.replace_range(
                    content + number_start..content + number_end,
                    &count.to_string(),
                );
            }
        } else {
            updated.insert_str(end, &format!("<number>{count}</number>"));
        }
    } else {
        let (_, _, end) = element(xml, "labwc_config")?
            .or(element(xml, "openbox_config")?)
            .ok_or("Falta la raíz de configuración de labwc")?;
        updated.insert_str(
            end,
            &format!("<desktops><number>{count}</number></desktops>\n"),
        );
    }
    Ok(updated)
}

fn create_desktop(count: usize) -> Result<(), String> {
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .ok_or("No se encontró el directorio de configuración")?;
    let path = config_home.join("labwc/rc.xml");
    let xml = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let updated = with_desktop_count(&xml, count)?;
    // Atomic replacement: the compositor never reads a partially written rc.xml.
    let temporary = path.with_extension(format!("xml.{}.tmp", std::process::id()));
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|e| e.to_string())?;
    let result = (|| {
        file.write_all(updated.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temporary, &path)
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&temporary);
        return Err(error.to_string());
    }
    let status = Command::new("labwc")
        .arg("--reconfigure")
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("labwc --reconfigure falló".into());
    }
    Ok(())
}

pub(super) fn run_labwc_worker(requests: mpsc::Receiver<usize>) {
    while let Ok(request) = requests.recv() {
        if (MAX_WINDOW_DESKTOPS + 2..=MAX_WINDOW_DESKTOPS * 2).contains(&request) {
            if let Err(error) = create_desktop(request - MAX_WINDOW_DESKTOPS) {
                eprintln!("rx-panel: no se pudo crear el escritorio labwc: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creation_preserves_theme_names_shortcuts_and_comments() {
        let xml = "<labwc_config><!-- <desktops><number>9</number></desktops> --><theme/><desktops><number>1</number><names><name>Trabajo</name></names></desktops><keyboard/></labwc_config>";
        let updated = with_desktop_count(xml, 2).unwrap();
        assert_eq!(
            updated,
            xml.replacen("<number>1</number>", "<number>2</number>", 1)
        );
        assert_eq!(with_desktop_count(&updated, 2).unwrap(), updated);
    }

    #[test]
    fn creation_handles_missing_desktops_or_number_and_rejects_invalid_root() {
        for xml in [
            "<labwc_config></labwc_config>",
            "<labwc_config><desktops/></labwc_config>",
            "<labwc_config><desktops><number/></desktops></labwc_config>",
            "<labwc_config><desktops><popupTime>600</popupTime></desktops></labwc_config>",
        ] {
            assert!(with_desktop_count(xml, 2)
                .unwrap()
                .contains("<number>2</number>"));
        }
        assert!(with_desktop_count("broken", 2).is_err());
        assert!(with_desktop_count("<labwc_config></labwc_config>", 9).is_err());
    }
}
