//! One-shot, lossless migration of Brave's Linux frame preference.
//!
//! Restores browser-managed client-side decorations (`custom_chrome_frame: true`)
//! so Brave draws its own titlebar and minimize/maximize/close controls.
//! Never edit a running Chromium profile: it owns Preferences and may overwrite it.
use std::ops::Range;
use std::path::Path;

use crate::config::BrowserAppearance;

struct Json<'a> {
    text: &'a str,
    pos: usize,
}

impl Json<'_> {
    fn whitespace(&mut self) {
        while self
            .text
            .as_bytes()
            .get(self.pos)
            .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
        {
            self.pos += 1;
        }
    }

    fn take(&mut self, byte: u8) -> Result<(), String> {
        self.whitespace();
        if self.text.as_bytes().get(self.pos) != Some(&byte) {
            return Err("Preferences: invalid JSON".into());
        }
        self.pos += 1;
        Ok(())
    }

    fn string(&mut self) -> Result<String, String> {
        self.take(b'"')?;
        let mut name = String::new();
        loop {
            let byte = *self
                .text
                .as_bytes()
                .get(self.pos)
                .ok_or("unterminated JSON string")?;
            self.pos += 1;
            match byte {
                b'"' => return Ok(name),
                b'\\' => {
                    let escaped = *self
                        .text
                        .as_bytes()
                        .get(self.pos)
                        .ok_or("incomplete JSON escape")?;
                    self.pos += 1;
                    match escaped {
                        b'u' => {
                            let end = self.pos + 4;
                            let hex = self.text.get(self.pos..end).ok_or("invalid JSON unicode")?;
                            let code =
                                u16::from_str_radix(hex, 16).map_err(|_| "invalid JSON unicode")?;
                            name.push(char::from_u32(u32::from(code)).unwrap_or('\u{fffd}'));
                            self.pos = end;
                        }
                        b'"' | b'\\' | b'/' => name.push(char::from(escaped)),
                        b'b' | b'f' | b'n' | b'r' | b't' => name.push('\0'),
                        _ => return Err("invalid JSON escape".into()),
                    }
                }
                0..=31 => return Err("invalid JSON control character".into()),
                _ => {
                    let ch = self.text[self.pos - 1..]
                        .chars()
                        .next()
                        .ok_or("invalid JSON string")?;
                    self.pos += ch.len_utf8() - 1;
                    name.push(ch);
                }
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<(), String> {
        if depth > 128 {
            return Err("Preferences: JSON nesting exceeds 128".into());
        }
        self.whitespace();
        match self.text.as_bytes().get(self.pos) {
            Some(b'{') => {
                let _ = self.object(depth + 1)?;
            }
            Some(b'[') => {
                self.pos += 1;
                self.whitespace();
                if self.text.as_bytes().get(self.pos) != Some(&b']') {
                    loop {
                        self.value(depth + 1)?;
                        self.whitespace();
                        if self.text.as_bytes().get(self.pos) != Some(&b',') {
                            break;
                        }
                        self.pos += 1;
                    }
                }
                self.take(b']')?;
            }
            Some(b'"') => {
                let _ = self.string()?;
            }
            _ => {
                let start = self.pos;
                while self
                    .text
                    .as_bytes()
                    .get(self.pos)
                    .is_some_and(|b| !b.is_ascii_whitespace() && !b",]}".contains(b))
                {
                    self.pos += 1;
                }
                let token = &self.text[start..self.pos];
                if !matches!(token, "true" | "false" | "null") && !is_json_number(token) {
                    return Err("invalid JSON value".into());
                }
            }
        }
        Ok(())
    }

    fn object(&mut self, depth: usize) -> Result<Vec<(String, Range<usize>)>, String> {
        self.take(b'{')?;
        self.whitespace();
        let mut members = Vec::new();
        if self.text.as_bytes().get(self.pos) != Some(&b'}') {
            loop {
                let key = self.string()?;
                self.take(b':')?;
                self.whitespace();
                let start = self.pos;
                self.value(depth)?;
                members.push((key, start..self.pos));
                self.whitespace();
                if self.text.as_bytes().get(self.pos) != Some(&b',') {
                    break;
                }
                self.pos += 1;
            }
        }
        self.take(b'}')?;
        Ok(members)
    }
}

fn is_json_number(token: &str) -> bool {
    let bytes = token.as_bytes();
    let mut pos = usize::from(bytes.first() == Some(&b'-'));
    match bytes.get(pos) {
        Some(b'0') => pos += 1,
        Some(b'1'..=b'9') => {
            while bytes.get(pos).is_some_and(u8::is_ascii_digit) {
                pos += 1;
            }
        }
        _ => return false,
    }
    if bytes.get(pos) == Some(&b'.') {
        pos += 1;
        let start = pos;
        while bytes.get(pos).is_some_and(u8::is_ascii_digit) {
            pos += 1;
        }
        if start == pos {
            return false;
        }
    }
    if matches!(bytes.get(pos), Some(b'e' | b'E')) {
        pos += 1;
        if matches!(bytes.get(pos), Some(b'+' | b'-')) {
            pos += 1;
        }
        let start = pos;
        while bytes.get(pos).is_some_and(u8::is_ascii_digit) {
            pos += 1;
        }
        if start == pos {
            return false;
        }
    }
    pos == bytes.len()
}

fn set_member(text: &str, key: &str, value: &str) -> Result<String, String> {
    let mut json = Json { text, pos: 0 };
    let members = json.object(0)?;
    let close = json.pos - 1;
    json.whitespace();
    if json.pos != text.len() {
        return Err("trailing JSON data".into());
    }
    let matches: Vec<_> = members.iter().filter(|(name, _)| name == key).collect();
    if matches.len() > 1 {
        return Err(format!("duplicate Preferences key: {key}"));
    }
    let mut out = text.to_string();
    if let Some((_, span)) = matches.first() {
        out.replace_range(span.clone(), value);
    } else {
        let comma = if members.is_empty() { "" } else { "," };
        out.insert_str(close, &format!("{comma}\"{key}\":{value}"));
    }
    Ok(out)
}

fn browser_managed_frame(
    text: &str,
    mode: BrowserAppearance,
    migrating_legacy: bool,
) -> Result<String, String> {
    if mode == BrowserAppearance::Own && !migrating_legacy {
        return Ok(text.to_string());
    }
    let mut json = Json { text, pos: 0 };
    let members = json.object(0)?;
    let browsers: Vec<_> = members.iter().filter(|(key, _)| key == "browser").collect();
    if browsers.len() > 1 {
        return Err("duplicate browser Preferences key".into());
    }
    let browser = if let Some((_, span)) = browsers.first() {
        &text[span.clone()]
    } else {
        "{}"
    };
    if mode == BrowserAppearance::Automatic && !migrating_legacy {
        let mut json = Json {
            text: browser,
            pos: 0,
        };
        // Seed only absent preferences. Never change a frame or theme selected
        // in Brave, and never reinstall a theme during appearance sync.
        if json
            .object(0)?
            .iter()
            .any(|(key, _)| key == "custom_chrome_frame")
        {
            return Ok(text.to_string());
        }
    }
    let browser = set_member(browser, "custom_chrome_frame", "true")?;
    set_member(text, "browser", &browser)
}

pub(crate) fn sync_brave_frames(config_dir: &Path, mode: BrowserAppearance) -> Result<(), String> {
    for channel in [
        "Brave-Browser",
        "Brave-Browser-Beta",
        "Brave-Browser-Nightly",
    ] {
        let root = config_dir.join("BraveSoftware").join(channel);
        // A dangling SingletonLock can belong to another host. Skip conservatively.
        if root.join("SingletonLock").symlink_metadata().is_ok() {
            eprintln!("ArenaDE: Brave en uso; marco del navegador pendiente para {} (reinicia la sesión con Brave cerrado)", root.display());
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path().join("Preferences");
            if !path.is_file() {
                continue;
            }
            let csd_marker = entry.path().join(".arenade-browser-csd-v2");
            let legacy_marker = entry.path().join(".arenade-frame-initialized");
            let migrating_legacy = legacy_marker.exists() && !csd_marker.exists();
            if mode == BrowserAppearance::Own && !migrating_legacy {
                continue;
            }
            if mode == BrowserAppearance::Automatic && csd_marker.exists() {
                continue;
            }
            let previous = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            let next = browser_managed_frame(&previous, mode, migrating_legacy)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            if previous == next {
                if !csd_marker.exists() {
                    std::fs::write(
                        &csd_marker,
                        "Browser-managed CSD frame preference belongs to the user.\n",
                    )
                    .map_err(|e| e.to_string())?;
                }
                continue;
            }
            let backup = path.with_extension("arenade-frame.bak");
            if !backup.exists() {
                std::fs::copy(&path, backup).map_err(|e| e.to_string())?;
            }
            // Write atomically in the profile directory, preserving permissions.
            use std::io::Write;
            let mut temp =
                tempfile::NamedTempFile::new_in(entry.path()).map_err(|e| e.to_string())?;
            temp.as_file()
                .set_permissions(
                    std::fs::metadata(&path)
                        .map_err(|e| e.to_string())?
                        .permissions(),
                )
                .map_err(|e| e.to_string())?;
            temp.write_all(next.as_bytes()).map_err(|e| e.to_string())?;
            temp.persist(&path).map_err(|e| e.to_string())?;
            if !csd_marker.exists() {
                std::fs::write(
                    &csd_marker,
                    "Browser-managed CSD frame preference belongs to the user.\n",
                )
                .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_sync_does_not_reseed_after_a_user_resets_the_preference() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("BraveSoftware/Brave-Browser/Default");
        std::fs::create_dir_all(&profile).unwrap();
        let prefs = profile.join("Preferences");
        std::fs::write(&prefs, "{}").unwrap();
        sync_brave_frames(tmp.path(), BrowserAppearance::Automatic).unwrap();
        assert!(std::fs::read_to_string(&prefs)
            .unwrap()
            .contains("\"custom_chrome_frame\":true"));
        assert!(profile.join(".arenade-browser-csd-v2").is_file());
        std::fs::write(&prefs, r#"{"extensions":{"theme":{"id":"my-theme"}}}"#).unwrap();
        sync_brave_frames(tmp.path(), BrowserAppearance::Automatic).unwrap();
        assert_eq!(
            std::fs::read_to_string(&prefs).unwrap(),
            r#"{"extensions":{"theme":{"id":"my-theme"}}}"#
        );
    }

    #[test]
    fn legacy_initialized_profile_migrates_back_to_browser_csd_once() {
        for mode in [BrowserAppearance::Automatic, BrowserAppearance::Own] {
            let tmp = tempfile::tempdir().unwrap();
            let profile = tmp.path().join("BraveSoftware/Brave-Browser/Default");
            std::fs::create_dir_all(&profile).unwrap();
            let prefs = profile.join("Preferences");
            std::fs::write(profile.join(".arenade-frame-initialized"), "legacy\n").unwrap();
            std::fs::write(&prefs, r#"{"browser":{"custom_chrome_frame":false}}"#).unwrap();
            sync_brave_frames(tmp.path(), mode).unwrap();
            assert_eq!(
                std::fs::read_to_string(&prefs).unwrap(),
                r#"{"browser":{"custom_chrome_frame":true}}"#
            );
            assert!(profile.join(".arenade-browser-csd-v2").is_file());
            // Subsequent user choice is preserved.
            std::fs::write(&prefs, r#"{"browser":{"custom_chrome_frame":false}}"#).unwrap();
            sync_brave_frames(tmp.path(), mode).unwrap();
            assert_eq!(
                std::fs::read_to_string(&prefs).unwrap(),
                r#"{"browser":{"custom_chrome_frame":false}}"#
            );
        }
    }

    #[test]
    fn automatic_frame_never_changes_an_existing_user_selection_or_theme() {
        let original = r#"{"browser":{"custom_chrome_frame":false},"extensions":{"theme":{"id":"custom-theme"}}}"#;
        assert_eq!(
            browser_managed_frame(original, BrowserAppearance::Automatic, false).unwrap(),
            original
        );
        assert_eq!(
            browser_managed_frame(original, BrowserAppearance::Own, false).unwrap(),
            original
        );
        let absent = r#"{"extensions":{"theme":{"id":"custom-theme"}}}"#;
        let next = browser_managed_frame(absent, BrowserAppearance::Automatic, false).unwrap();
        assert!(next.contains("\"id\":\"custom-theme\""));
        assert!(next.contains("\"custom_chrome_frame\":true"));
        assert_eq!(
            browser_managed_frame(&next, BrowserAppearance::Automatic, false).unwrap(),
            next
        );
    }

    #[test]
    fn migrates_closed_profiles_but_never_writes_locked_or_broken_profiles() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("BraveSoftware/Brave-Browser-Nightly");
        let profile = root.join("Profile 2");
        std::fs::create_dir_all(&profile).unwrap();
        let path = profile.join("Preferences");
        let original = r#"{"browser":{"custom_chrome_frame":false},"homepage":"about:blank"}"#;
        std::fs::write(&path, original).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        symlink("another-host-123", root.join("SingletonLock")).unwrap();
        sync_brave_frames(tmp.path(), BrowserAppearance::Arena).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        std::fs::remove_file(root.join("SingletonLock")).unwrap();
        sync_brave_frames(tmp.path(), BrowserAppearance::Arena).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            original.replace("false", "true")
        );
        assert_eq!(
            std::fs::read_to_string(path.with_extension("arenade-frame.bak")).unwrap(),
            original
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        sync_brave_frames(tmp.path(), BrowserAppearance::Arena).unwrap();
        assert_eq!(
            std::fs::read_to_string(path.with_extension("arenade-frame.bak")).unwrap(),
            original
        );
        std::fs::write(&path, "{broken").unwrap();
        assert!(sync_brave_frames(tmp.path(), BrowserAppearance::Arena).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{broken");
    }

    #[test]
    fn changes_only_the_frame_and_preserves_unrelated_preferences() {
        let browser_frame =
            |text: &str| super::browser_managed_frame(text, BrowserAppearance::Arena, false);
        let original = r#"{ "other": ["browser", {"custom_chrome_frame":false}], "browser": {"custom_chrome_frame": false,"theme":"cobre"}, "unicode":"á" }"#;
        let expected = original.replacen("false,\"theme\"", "true,\"theme\"", 1);
        let next = browser_frame(original).unwrap();
        assert_eq!(next, expected);
        assert_eq!(browser_frame(&next).unwrap(), next);
        assert_eq!(
            browser_frame("{}").unwrap(),
            r#"{"browser":{"custom_chrome_frame":true}}"#
        );
        assert!(browser_frame(r#"{"browser":false}"#).is_err());
        assert!(browser_frame(r#"{"browser":{},"browser":{}}"#).is_err());
        assert!(browser_frame("{broken").is_err());
        for number in ["NaN", "+1", "01", "1.", "1e", "--1"] {
            assert!(browser_frame(&format!("{{\"other\":{number}}}")).is_err());
        }
        assert!(browser_frame(r#"{"number":-1.25e+3000}"#).is_ok());
        assert_eq!(
            browser_frame(r#"{"\u0062rowser":{"custom_chrome_frame":false}}"#).unwrap(),
            r#"{"\u0062rowser":{"custom_chrome_frame":true}}"#
        );
    }
}
