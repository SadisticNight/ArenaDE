//! A bounded startup snapshot; the discovery worker always refreshes it.
use super::{AppCategory, InlineStr, MenuEntrySlot};
use std::io::Write;
use std::path::{Path, PathBuf};

pub(super) fn path() -> Option<PathBuf> {
    Some(
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?
            .join("arenade/menu-applications-v1"),
    )
}

pub(super) fn load(path: &Path) -> Vec<MenuEntrySlot> {
    let Ok(raw) = core_ui::security::read_text(path, 8 * 1024 * 1024) else {
        return Vec::new();
    };
    let mut lines = raw.lines();
    if lines.next() != Some("ArenaDE menu applications 1") {
        return Vec::new();
    }
    lines
        .take(8192)
        .filter_map(|line| {
            let fields: Vec<_> = line.split('\t').collect();
            let [category, path, name, exec, comment, icon] = fields.as_slice() else {
                return None;
            };
            let category = *AppCategory::ALL_TABS.get(category.parse::<usize>().ok()?)?;
            if path.len() > 512
                || name.len() > 64
                || exec.len() > 128
                || comment.len() > 64
                || icon.len() > core_ui::ICON_REF_CAPACITY
                || name.is_empty()
                || exec.is_empty()
            {
                return None;
            }
            Some(MenuEntrySlot {
                path: InlineStr::from_str_truncate(path),
                name: InlineStr::from_str_truncate(name),
                exec: InlineStr::from_str_truncate(exec),
                comment: InlineStr::from_str_truncate(comment),
                icon: InlineStr::from_str_truncate(icon),
                category,
            })
        })
        .collect()
}

pub(super) fn save(path: &Path, entries: &[MenuEntrySlot]) -> std::io::Result<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    std::fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    writeln!(file, "ArenaDE menu applications 1")?;
    for entry in entries.iter().take(8192) {
        let fields = [
            entry.path.as_str(),
            entry.name.as_str(),
            entry.exec.as_str(),
            entry.comment.as_str(),
            entry.icon.as_str(),
        ];
        if fields.iter().any(|s| s.contains(['\t', '\n', '\r'])) {
            continue;
        }
        let category = AppCategory::ALL_TABS
            .iter()
            .position(|c| *c == entry.category)
            .unwrap_or(0);
        writeln!(
            file,
            "{}\t{}\t{}\t{}\t{}\t{}",
            category, fields[0], fields[1], fields[2], fields[3], fields[4]
        )?;
    }
    file.persist(path).map_err(|err| err.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_roundtrips_and_rejects_corrupt_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("apps");
        assert!(load(&path).is_empty());
        let entry = MenuEntrySlot {
            path: InlineStr::from_str_truncate("/tmp/app.desktop"),
            name: InlineStr::from_str_truncate("Aplicación"),
            exec: InlineStr::from_str_truncate("'terminal' '--title' 'Mi ventana'"),
            comment: InlineStr::new(),
            icon: InlineStr::from_str_truncate("terminal"),
            category: AppCategory::System,
        };
        save(&path, &[entry]).unwrap();
        assert_eq!(load(&path), vec![entry]);
        std::fs::write(
            &path,
            "ArenaDE menu applications 1\n99\tp\tn\te\tc\ti\n0\tp\tn\t\tc\ti\nbroken\n",
        )
        .unwrap();
        assert!(load(&path).is_empty());
        save(&path, &[]).unwrap();
        assert!(load(&path).is_empty());
    }

    #[test]
    fn snapshot_preserves_long_absolute_icon_paths_over_80_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("apps-long-icon");
        let long_icon = "/home/usuario_muy_largo_ubuntu/.local/share/icons/hicolor/256x256/apps/antigravity.png";
        assert!(long_icon.len() > 80);
        let entry = MenuEntrySlot {
            path: InlineStr::from_str_truncate("/tmp/antigravity.desktop"),
            name: InlineStr::from_str_truncate("Antigravity"),
            exec: InlineStr::from_str_truncate("'antigravity'"),
            comment: InlineStr::new(),
            icon: core_ui::IconRef::from_str_truncate(long_icon),
            category: AppCategory::Development,
        };
        save(&path, &[entry]).unwrap();
        assert_eq!(load(&path), vec![entry]);
    }
}
