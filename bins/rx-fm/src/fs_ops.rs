//! Filesystem CRUD, XDG Trash, GTK bookmarks, and file properties helpers for `rx-fm`.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use core_arena::{Bump, CycleArena, FixedSlotArena, InlineStr};
pub use core_ui::icons::icon_name_for_entry;

use crate::model::{DirEntrySlot, GalleryItem, GroupBy, RecentEntry, VolumeInfo};
use crate::udisks::UDisksDevice;

#[derive(Copy, Clone, Debug)]
pub struct BookmarkSlot {
    pub label: InlineStr<32>,
    pub path: InlineStr<192>,
    pub icon: &'static str,
    pub is_bookmark: bool,
}

#[derive(Clone, Debug)]
pub struct FileProperties {
    pub name: InlineStr<96>,
    pub path: InlineStr<192>,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub perms_str: InlineStr<16>,
    pub octal_mode: u32,
    pub child_count: Option<usize>,
    pub modified_secs: u64,
    pub created_secs: u64,
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub fn trash_root() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("Trash");
        }
    }
    home_dir().join(".local/share/Trash")
}

pub fn trash_files_dir() -> PathBuf {
    trash_root().join("files")
}

pub fn trash_info_dir() -> PathBuf {
    trash_root().join("info")
}

pub fn read_pcmanfm_show_hidden() -> bool {
    let path = home_dir().join(".config/pcmanfm-qt/lxqt/settings.conf");
    let Ok(raw) = std::fs::read_to_string(path) else {
        return false;
    };
    let mut in_folder_view = false;
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            in_folder_view = t == "[FolderView]";
            continue;
        }
        if in_folder_view {
            if let Some((k, v)) = t.split_once('=') {
                if k.trim() == "ShowHidden" {
                    return v.trim().eq_ignore_ascii_case("true");
                }
            }
        }
    }
    false
}

pub fn percent_encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for &b in path.as_bytes() {
        let safe = b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(b as char);
        } else {
            out.push('%');
            let hi = b >> 4;
            let lo = b & 0x0f;
            let hex = |n: u8| -> char {
                if n < 10 {
                    (b'0' + n) as char
                } else {
                    (b'A' + (n - 10)) as char
                }
            };
            out.push(hex(hi));
            out.push(hex(lo));
        }
    }
    out
}

pub fn percent_decode_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn format_iso8601_utc(secs: u64) -> String {
    // Civil-from-days algorithm (Howard Hinnant) for compact UTC timestamp.
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}")
}

pub fn icon_name_for_dir_path(path: &Path, home: &Path, trash: &Path) -> &'static str {
    if path == home {
        "user-home"
    } else if path == trash {
        "user-trash"
    } else if path == Path::new("/") {
        "computer"
    } else if path == home.join("Desktop") || path == home.join("Escritorio") {
        "user-desktop"
    } else if path == home.join("Documents") || path == home.join("Documentos") {
        "folder-documents"
    } else if path == home.join("Downloads") || path == home.join("Descargas") {
        "folder-download"
    } else if path == home.join("Music") || path == home.join("Música") {
        "folder-music"
    } else if path == home.join("Pictures") || path == home.join("Imágenes") {
        "folder-pictures"
    } else if path == home.join("Videos") || path == home.join("Vídeos") {
        "folder-videos"
    } else {
        "folder"
    }
}

fn bookmark_icon_for_path(path: &Path, home: &Path, trash: &Path) -> &'static str {
    icon_name_for_dir_path(path, home, trash)
}

fn visit_places_and_bookmarks(
    home: &Path,
    trash: &Path,
    mut visit: impl FnMut(&str, &Path, &'static str, bool),
) {
    let mut seen: Vec<PathBuf> = Vec::new();
    let places: [(&str, PathBuf, &str, bool); 4] = [
        ("Inicio", home.to_path_buf(), "user-home", false),
        ("Escritorio", home.join("Desktop"), "user-desktop", false),
        ("Papelera", trash.to_path_buf(), "user-trash", true),
        ("Equipo", PathBuf::from("/"), "computer", false),
    ];
    for (label, path, icon, is_trash) in places {
        if (is_trash || path.is_dir()) && !seen.iter().any(|s| s == &path) {
            seen.push(path.clone());
            visit(label, &path, icon, false);
        }
    }

    let bm_file = home.join(".config/gtk-3.0/bookmarks");
    if let Ok(raw) = std::fs::read_to_string(&bm_file) {
        for line in raw.lines() {
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            let (uri, custom_label) = match t.split_once(' ') {
                Some((u, l)) => (u.trim(), Some(l.trim())),
                None => (t, None),
            };
            let Some(raw_path) = uri.strip_prefix("file://") else {
                continue;
            };
            let decoded = percent_decode_path(raw_path);
            let p = PathBuf::from(&decoded);
            if seen.iter().any(|s| s == &p) || !p.is_dir() {
                continue;
            }
            seen.push(p.clone());
            let label_str = custom_label
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    p.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| decoded.clone())
                });
            let icon = bookmark_icon_for_path(&p, home, trash);
            visit(&label_str, &p, icon, true);
        }
    }

    let std_bookmarks: [(&str, PathBuf, &str); 5] = [
        ("Documentos", home.join("Documents"), "folder-documents"),
        ("Descargas", home.join("Downloads"), "folder-download"),
        ("Música", home.join("Music"), "folder-music"),
        ("Imágenes", home.join("Pictures"), "folder-pictures"),
        ("Vídeos", home.join("Videos"), "folder-videos"),
    ];
    for (label, path, icon) in std_bookmarks {
        if path.is_dir() && !seen.iter().any(|s| s == &path) {
            seen.push(path.clone());
            visit(label, &path, icon, true);
        }
    }
}

pub(crate) fn load_places_and_bookmarks_for(
    home: &Path,
    trash: &Path,
    out: &mut FixedSlotArena<BookmarkSlot, 48>,
) {
    out.clear();
    let hidden = std::fs::read_to_string(home.join(".config/arenade/fm-hidden-quick-access"))
        .unwrap_or_default();
    visit_places_and_bookmarks(home, trash, |label, path, icon, is_bookmark| {
        let encoded = percent_encode_path(&path.to_string_lossy());
        if hidden.lines().any(|line| line == encoded) {
            return;
        }
        let p_str = path.to_string_lossy();
        let _ = out.insert(BookmarkSlot {
            label: InlineStr::from_str_truncate(label),
            path: InlineStr::from_str_truncate(p_str.as_ref()),
            icon,
            is_bookmark,
        });
    });
}

pub fn load_places_and_bookmarks(out: &mut FixedSlotArena<BookmarkSlot, 48>) {
    let home = home_dir();
    let trash = trash_files_dir();
    let _ = std::fs::create_dir_all(&trash);
    let _ = std::fs::create_dir_all(trash_info_dir());
    load_places_and_bookmarks_for(&home, &trash, out);
}

fn read_effective_gtk_bookmarks_at(home: &Path, trash: &Path) -> Vec<(PathBuf, String)> {
    let mut items = Vec::new();
    visit_places_and_bookmarks(home, trash, |label, path, _icon, is_bookmark| {
        if is_bookmark {
            items.push((path.to_path_buf(), label.to_string()));
        }
    });
    items
}

fn write_gtk_bookmarks_slice_at(bm_file: &Path, items: &[(PathBuf, String)]) -> Result<(), String> {
    if let Some(parent) = bm_file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut out = String::new();
    for (path, label) in items {
        let encoded = format!("file://{}", percent_encode_path(&path.to_string_lossy()));
        let lbl = label.trim();
        if lbl.is_empty() {
            out.push_str(&format!("{encoded}\n"));
        } else {
            out.push_str(&format!("{encoded} {lbl}\n"));
        }
    }
    std::fs::write(bm_file, out).map_err(|e| format!("Error guardando marcadores: {e}"))
}

fn write_gtk_bookmarks_slice(items: &[(PathBuf, String)]) -> Result<(), String> {
    let bm_file = home_dir().join(".config/gtk-3.0/bookmarks");
    write_gtk_bookmarks_slice_at(&bm_file, items)
}

pub fn reorder_gtk_bookmark(
    bookmarks: &FixedSlotArena<BookmarkSlot, 48>,
    src: &Path,
    dst_bm_idx: usize,
) -> Result<(), String> {
    let mut items: Vec<(PathBuf, String)> = bookmarks
        .iter()
        .filter(|(_, b)| b.is_bookmark)
        .map(|(_, b)| (PathBuf::from(b.path.as_str()), b.label.as_str().to_string()))
        .collect();
    let Some(src_idx) = items.iter().position(|(p, _)| p == src) else {
        return Ok(());
    };
    if items.len() <= 1 {
        return Ok(());
    }
    let item = items.remove(src_idx);
    let target = if src_idx < dst_bm_idx {
        dst_bm_idx - 1
    } else {
        dst_bm_idx
    }
    .min(items.len());
    items.insert(target, item);
    write_gtk_bookmarks_slice(&items)
}

pub fn move_gtk_bookmark(
    bookmarks: &FixedSlotArena<BookmarkSlot, 48>,
    target: &Path,
    delta: isize,
) -> Result<(), String> {
    let mut items: Vec<(PathBuf, String)> = bookmarks
        .iter()
        .filter(|(_, b)| b.is_bookmark)
        .map(|(_, b)| (PathBuf::from(b.path.as_str()), b.label.as_str().to_string()))
        .collect();
    let Some(idx) = items.iter().position(|(p, _)| p == target) else {
        return Ok(());
    };
    let next = (idx as isize + delta).clamp(0, items.len().saturating_sub(1) as isize) as usize;
    if next != idx {
        items.swap(idx, next);
        write_gtk_bookmarks_slice(&items)?;
    }
    Ok(())
}

pub(crate) fn add_gtk_bookmark_in(
    home: &Path,
    trash: &Path,
    dir: &Path,
    index: usize,
) -> Result<(), String> {
    let bm_file = home.join(".config/gtk-3.0/bookmarks");
    let mut items = read_effective_gtk_bookmarks_at(home, trash);
    if let Some(existing_idx) = items.iter().position(|(p, _)| p == dir) {
        if index == usize::MAX {
            return Ok(());
        }
        let item = items.remove(existing_idx);
        let target = if existing_idx < index {
            index - 1
        } else {
            index
        }
        .min(items.len());
        items.insert(target, item);
    } else {
        let label = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Marcador".to_string());
        items.insert(index.min(items.len()), (dir.to_path_buf(), label));
    }
    write_gtk_bookmarks_slice_at(&bm_file, &items)
}

pub fn add_gtk_bookmark(dir: &Path, index: usize) -> Result<(), String> {
    set_quick_access_pinned_at(&home_dir(), dir, true)?;
    add_gtk_bookmark_in(&home_dir(), &trash_files_dir(), dir, index)
}

pub(crate) fn set_quick_access_pinned_at(
    home: &Path,
    path: &Path,
    pinned: bool,
) -> Result<(), String> {
    let config = home.join(".config/arenade/fm-hidden-quick-access");
    let previous = std::fs::read_to_string(&config).unwrap_or_default();
    let encoded = percent_encode_path(&path.to_string_lossy());
    let present = previous.lines().any(|line| line == encoded);
    if present != pinned {
        return Ok(());
    }
    let mut updated = previous
        .lines()
        .filter(|line| *line != encoded)
        .map(|line| format!("{line}\n"))
        .collect::<String>();
    if !pinned {
        updated.push_str(&encoded);
        updated.push('\n');
    }
    if let Some(parent) = config.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(config, updated).map_err(|e| e.to_string())
}

pub(crate) fn load_favorite_files_at(home: &Path) -> Vec<PathBuf> {
    let config = home.join(".config/arenade/fm-favorites");
    let Ok(raw) = std::fs::read_to_string(config) else {
        return Vec::new();
    };
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| PathBuf::from(percent_decode_path(line)))
        .collect()
}

pub(crate) fn toggle_favorite_file_at(home: &Path, path: &Path) -> Result<bool, String> {
    let config = home.join(".config/arenade/fm-favorites");
    let previous = std::fs::read_to_string(&config).unwrap_or_default();
    let encoded = percent_encode_path(&path.to_string_lossy());
    let present = previous.lines().any(|line| line.trim() == encoded);
    let mut updated = previous
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && *line != encoded)
        .map(|line| format!("{line}\n"))
        .collect::<String>();
    if !present {
        updated.push_str(&encoded);
        updated.push('\n');
    }
    if let Some(parent) = config.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(config, updated).map_err(|e| e.to_string())?;
    Ok(!present)
}

pub fn remove_gtk_bookmark(dir: &Path) -> Result<(), String> {
    let bm_file = home_dir().join(".config/gtk-3.0/bookmarks");
    let existing = std::fs::read_to_string(&bm_file).unwrap_or_default();
    let encoded = format!("file://{}", percent_encode_path(&dir.to_string_lossy()));
    let mut out = String::new();
    for line in existing.lines() {
        let t = line.trim();
        let uri = t.split_once(' ').map(|(u, _)| u).unwrap_or(t);
        if uri == encoded
            || uri
                .strip_prefix("file://")
                .map(percent_decode_path)
                .as_deref()
                == Some(dir.to_string_lossy().as_ref())
        {
            continue;
        }
        if !t.is_empty() {
            out.push_str(line);
            out.push('\n');
        }
    }
    std::fs::write(&bm_file, out).map_err(|e| format!("Error quitando marcador: {e}"))
}

pub fn rename_gtk_bookmark(dir: &Path, new_label: &str) -> Result<(), String> {
    let label = new_label.trim();
    if label.is_empty() {
        return Err("Nombre de marcador vacío".to_string());
    }
    let bm_file = home_dir().join(".config/gtk-3.0/bookmarks");
    if let Some(parent) = bm_file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let existing = std::fs::read_to_string(&bm_file).unwrap_or_default();
    let encoded = format!("file://{}", percent_encode_path(&dir.to_string_lossy()));
    let mut out = String::new();
    let mut found = false;
    for line in existing.lines() {
        let t = line.trim();
        let uri = t.split_once(' ').map(|(u, _)| u).unwrap_or(t);
        if uri == encoded
            || uri
                .strip_prefix("file://")
                .map(percent_decode_path)
                .as_deref()
                == Some(dir.to_string_lossy().as_ref())
        {
            out.push_str(&format!("{encoded} {label}\n"));
            found = true;
        } else if !t.is_empty() {
            out.push_str(line);
            out.push('\n');
        }
    }
    if !found {
        out.push_str(&format!("{encoded} {label}\n"));
    }
    std::fs::write(&bm_file, out).map_err(|e| format!("Error renombrando marcador: {e}"))
}

pub fn unique_dest_path(dest_dir: &Path, file_name: &str) -> PathBuf {
    let candidate = dest_dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }
    let p = Path::new(file_name);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(file_name);
    let ext = p.extension().and_then(|e| e.to_str());
    for i in 1..10_000 {
        let next_name = match ext {
            Some(e) if !e.is_empty() => format!("{stem} ({i}).{e}"),
            _ => format!("{stem} ({i})"),
        };
        let next = dest_dir.join(next_name);
        if !next.exists() {
            return next;
        }
    }
    dest_dir.join(format!("{file_name}.copy"))
}

pub fn paste_path(src: &Path, dir: &Path, cut: bool) -> Result<PathBuf, String> {
    let name = src
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "Nombre de archivo no válido".to_owned())?;
    let source = src
        .canonicalize()
        .map_err(|e| format!("Error abriendo origen: {e}"))?;
    let dest_dir = dir
        .canonicalize()
        .map_err(|e| format!("Error abriendo destino: {e}"))?;
    if dest_dir.starts_with(&source) {
        return Err("No se puede pegar una carpeta dentro de sí misma".to_owned());
    }
    if cut
        && src
            .parent()
            .and_then(|parent| parent.canonicalize().ok())
            .as_ref()
            == Some(&dest_dir)
    {
        return Ok(src.to_path_buf());
    }
    let dst = unique_dest_path(dir, name);
    if cut {
        move_path(src, &dst)?;
    } else {
        copy_recursive(src, &dst)?;
    }
    Ok(dst)
}

pub fn copy_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(src).map_err(|e| format!("stat error: {e}"))?;
    if meta.is_dir() {
        std::fs::create_dir_all(dst).map_err(|e| format!("mkdir error: {e}"))?;
        let entries = std::fs::read_dir(src).map_err(|e| format!("readdir error: {e}"))?;
        for entry in entries.flatten() {
            let name = entry.file_name();
            copy_recursive(&entry.path(), &dst.join(name))?;
        }
        Ok(())
    } else {
        std::fs::copy(src, dst)
            .map(|_| ())
            .map_err(|e| format!("copy error: {e}"))
    }
}

pub fn move_path(src: &Path, dst: &Path) -> Result<(), String> {
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    copy_recursive(src, dst)?;
    if src.is_dir() {
        std::fs::remove_dir_all(src).map_err(|e| format!("rmdir error: {e}"))
    } else {
        std::fs::remove_file(src).map_err(|e| format!("rm error: {e}"))
    }
}

pub fn move_to_trash(path: &Path) -> Result<(), String> {
    let files_dir = trash_files_dir();
    let info_dir = trash_info_dir();
    std::fs::create_dir_all(&files_dir).map_err(|e| format!("trash mkdir files: {e}"))?;
    std::fs::create_dir_all(&info_dir).map_err(|e| format!("trash mkdir info: {e}"))?;

    let base_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "item".to_string());
    let mut trash_name = base_name.clone();
    let mut counter = 1usize;
    while files_dir.join(&trash_name).exists()
        || info_dir.join(format!("{trash_name}.trashinfo")).exists()
    {
        trash_name = format!("{base_name}.{counter}");
        counter += 1;
    }

    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let info_content = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        percent_encode_path(&path.to_string_lossy()),
        format_iso8601_utc(secs),
    );
    let info_path = info_dir.join(format!("{trash_name}.trashinfo"));
    std::fs::write(&info_path, info_content).map_err(|e| format!("trashinfo write: {e}"))?;
    if let Err(err) = move_path(path, &files_dir.join(&trash_name)) {
        let _ = std::fs::remove_file(&info_path);
        return Err(err);
    }
    Ok(())
}

pub fn restore_from_trash(trash_item: &Path) -> Result<(), String> {
    let Some(name) = trash_item
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
    else {
        return Err("Nombre inválido".to_string());
    };
    let info_path = trash_info_dir().join(format!("{name}.trashinfo"));
    let info = std::fs::read_to_string(&info_path)
        .map_err(|e| format!("No se encontró .trashinfo: {e}"))?;
    let mut orig_raw = None;
    for line in info.lines() {
        if let Some(rest) = line.strip_prefix("Path=") {
            orig_raw = Some(rest.trim());
            break;
        }
    }
    let Some(raw) = orig_raw else {
        return Err("trashinfo sin Path=".to_string());
    };
    let orig_path = PathBuf::from(percent_decode_path(raw));
    if let Some(parent) = orig_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let final_dst = if orig_path.exists() {
        let parent = orig_path.parent().unwrap_or_else(|| Path::new("/"));
        let fname = orig_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| name.clone());
        unique_dest_path(parent, &fname)
    } else {
        orig_path
    };
    move_path(trash_item, &final_dst)?;
    let _ = std::fs::remove_file(info_path);
    Ok(())
}

pub fn empty_trash() -> Result<(), String> {
    for dir in [trash_files_dir(), trash_info_dir()] {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    let _ = std::fs::remove_dir_all(p);
                } else {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    }
    Ok(())
}

pub fn format_permissions(mode: u32, is_dir: bool, is_symlink: bool) -> InlineStr<16> {
    let mut s = InlineStr::<16>::new();
    let kind = if is_symlink {
        'l'
    } else if is_dir {
        'd'
    } else {
        '-'
    };
    let _ = s.push_char(kind);
    let bits = [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ];
    for (mask, ch) in bits {
        let _ = s.push_char(if mode & mask != 0 { ch } else { '-' });
    }
    s
}

pub fn inspect_properties(path: &Path) -> Option<FileProperties> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let is_symlink = meta.file_type().is_symlink();
    let is_dir = meta.is_dir();
    let mode = meta.permissions().mode();
    let child_count = if is_dir {
        std::fs::read_dir(path).ok().map(|rd| rd.count())
    } else {
        None
    };
    let modified_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let created_secs = meta
        .created()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(modified_secs);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    Some(FileProperties {
        name: InlineStr::from_str_truncate(&name),
        path: InlineStr::from_str_truncate(&path.to_string_lossy()),
        is_dir,
        size_bytes: meta.len(),
        perms_str: format_permissions(mode, is_dir, is_symlink),
        octal_mode: mode & 0o7777,
        child_count,
        modified_secs,
        created_secs,
    })
}

pub fn is_archive_path(path: &Path) -> bool {
    let bytes = path.as_os_str().as_encoded_bytes();
    [
        ".zip", ".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.bz2", ".tar.zst",
    ]
    .iter()
    .any(|ext| {
        bytes.len() >= ext.len()
            && bytes[bytes.len() - ext.len()..].eq_ignore_ascii_case(ext.as_bytes())
    })
}

pub fn type_label_for_entry<'a>(name: &str, is_dir: bool, bump: &'a Bump) -> &'a str {
    if is_dir {
        return "Carpeta de archivos";
    }
    let Some(ext) = Path::new(name).extension().and_then(|e| e.to_str()) else {
        return "Archivo";
    };
    match ext.to_ascii_lowercase().as_str() {
        "txt" | "log" => "Documento de texto",
        "md" => "Archivo MD",
        "pdf" => "Documento PDF",
        "doc" | "docx" => "Documento Word",
        "xls" | "xlsx" | "csv" => "Hoja de cálculo",
        "ppt" | "pptx" => "Presentación",
        "png" => "Imagen PNG",
        "jpg" | "jpeg" => "Imagen JPEG",
        "webp" => "Imagen WebP",
        "gif" => "Imagen GIF",
        "bmp" => "Mapa de bits",
        "svg" => "Gráfico SVG",
        "mp4" | "mkv" | "webm" | "avi" | "mov" => "Archivo de vídeo",
        "mp3" | "wav" | "flac" | "ogg" | "opus" | "m4a" => "Archivo de audio",
        "zip" | "tar" | "gz" | "tgz" | "xz" | "7z" | "rar" => "Carpeta comprimida",
        "rs" => "Código fuente Rust",
        "py" => "Script Python",
        "sh" | "bash" | "zsh" => "Script de shell",
        "json" => "Archivo JSON",
        "toml" => "Archivo TOML",
        "exe" | "appimage" | "bin" | "run" => "Aplicación",
        _ => {
            let mut upper = InlineStr::<16>::new();
            for ch in ext.chars().take(10) {
                for u in ch.to_uppercase() {
                    let _ = upper.push_char(u);
                }
            }
            CycleArena::alloc_fmt(bump, format_args!("Archivo {}", upper.as_str()))
        }
    }
}

pub fn format_size_win11(bytes: u64, is_dir: bool, bump: &Bump) -> &str {
    if is_dir {
        return "";
    }
    let kb = if bytes == 0 { 0 } else { bytes.div_ceil(1024) };
    if kb >= 1000 {
        let thousands = kb / 1000;
        let rem = kb % 1000;
        CycleArena::alloc_fmt(bump, format_args!("{thousands}.{rem:03} KB"))
    } else {
        CycleArena::alloc_fmt(bump, format_args!("{kb} KB"))
    }
}

pub fn format_size_human(bytes: u64, bump: &Bump) -> &str {
    if bytes >= 1024 * 1024 * 1024 {
        let gb_tenths = (bytes * 10) / (1024 * 1024 * 1024);
        CycleArena::alloc_fmt(
            bump,
            format_args!("{},{} GB", gb_tenths / 10, gb_tenths % 10),
        )
    } else if bytes >= 1024 * 1024 {
        let mb_tenths = (bytes * 10) / (1024 * 1024);
        CycleArena::alloc_fmt(
            bump,
            format_args!("{},{} MB", mb_tenths / 10, mb_tenths % 10),
        )
    } else if bytes >= 1024 {
        let kb_tenths = (bytes * 10) / 1024;
        CycleArena::alloc_fmt(
            bump,
            format_args!("{},{} KB", kb_tenths / 10, kb_tenths % 10),
        )
    } else {
        CycleArena::alloc_fmt(bump, format_args!("{bytes} bytes"))
    }
}

pub fn format_bytes_gb(bytes: u64, bump: &Bump) -> &str {
    let gib = 1024 * 1024 * 1024;
    if bytes >= gib {
        let tenths = (bytes * 10) / gib;
        if tenths.is_multiple_of(10) {
            CycleArena::alloc_fmt(bump, format_args!("{} GB", tenths / 10))
        } else {
            CycleArena::alloc_fmt(bump, format_args!("{},{} GB", tenths / 10, tenths % 10))
        }
    } else if bytes >= 1024 * 1024 {
        CycleArena::alloc_fmt(bump, format_args!("{} MB", bytes / (1024 * 1024)))
    } else {
        CycleArena::alloc_fmt(bump, format_args!("{} KB", bytes / 1024))
    }
}

pub fn format_date_win11(secs: u64, bump: &Bump) -> &str {
    if secs == 0 {
        return "-";
    }
    let (yr, mo, dy, hr, mn) = format_epoch_ymd_hm(secs);
    CycleArena::alloc_fmt(
        bump,
        format_args!("{dy:02}/{mo:02}/{yr:04} {hr:02}:{mn:02}"),
    )
}

pub fn group_label_for_entry<'a>(
    entry: &DirEntrySlot,
    group_by: GroupBy,
    now_secs: u64,
    bump: &'a Bump,
) -> &'a str {
    match group_by {
        GroupBy::None => "",
        GroupBy::Name => {
            let first = entry
                .name
                .as_str()
                .chars()
                .next()
                .and_then(|c| c.to_uppercase().next())
                .unwrap_or(' ');
            match first {
                '0'..='9' => "0 - 9",
                'A'..='H' => "A - H",
                'I'..='P' => "I - P",
                'Q'..='Z' => "Q - Z",
                _ => "Otros",
            }
        }
        GroupBy::Modified => {
            let age = now_secs.saturating_sub(entry.modified_secs);
            if age < 86_400 {
                "Hoy"
            } else if age < 2 * 86_400 {
                "Ayer"
            } else if age < 7 * 86_400 {
                "Esta semana"
            } else if age < 14 * 86_400 {
                "La semana pasada"
            } else if age < 30 * 86_400 {
                "El mes pasado"
            } else {
                "Hace mucho tiempo"
            }
        }
        GroupBy::Kind => type_label_for_entry(entry.name.as_str(), entry.is_dir, bump),
        GroupBy::Size => {
            if entry.is_dir {
                "Carpetas"
            } else if entry.size_bytes == 0 {
                "Vacío (0 KB)"
            } else if entry.size_bytes <= 100 * 1024 {
                "Pequeño (0 - 100 KB)"
            } else if entry.size_bytes <= 1024 * 1024 {
                "Mediano (100 KB - 1 MB)"
            } else if entry.size_bytes <= 128 * 1024 * 1024 {
                "Grande (1 - 128 MB)"
            } else {
                "Enorme (> 128 MB)"
            }
        }
    }
}

pub fn create_unique_folder(dir: &Path) -> Result<PathBuf, String> {
    let dst = unique_dest_path(dir, "Nueva carpeta");
    std::fs::create_dir(&dst).map_err(|e| format!("Error creando carpeta: {e}"))?;
    Ok(dst)
}

pub fn create_unique_text_file(dir: &Path) -> Result<PathBuf, String> {
    let dst = unique_dest_path(dir, "Nuevo documento de texto.txt");
    std::fs::File::create_new(&dst).map_err(|e| format!("Error creando archivo: {e}"))?;
    Ok(dst)
}

pub fn create_unique_bmp(dir: &Path) -> Result<PathBuf, String> {
    let dst = unique_dest_path(dir, "Nueva imagen de mapa de bits.bmp");
    let img = image::RgbImage::from_pixel(64, 64, image::Rgb([255, 255, 255]));
    img.save_with_format(&dst, image::ImageFormat::Bmp)
        .map_err(|e| format!("Error creando BMP: {e}"))?;
    Ok(dst)
}

pub(crate) fn compress_quick_access_folder(path: &Path, format: u8) -> Result<PathBuf, String> {
    let parent = path
        .parent()
        .ok_or("La carpeta no tiene directorio padre")?;
    let name = path.file_name().ok_or("Nombre de carpeta inválido")?;
    let extension = match format {
        0 => "zip",
        1 => "7z",
        _ => "tar",
    };
    let dest = unique_dest_path(parent, &format!("{}.{}", name.to_string_lossy(), extension));
    let mut command = match format {
        0 => {
            let mut c = Command::new("zip");
            c.arg("-r").arg(&dest).arg("--").arg(name);
            c
        }
        1 => {
            let mut c = Command::new("7z");
            c.arg("a").arg("-t7z").arg(&dest).arg("--").arg(name);
            c
        }
        _ => {
            let mut c = Command::new("tar");
            c.arg("-cf").arg(&dest).arg("--").arg(name);
            c
        }
    };
    let output = command
        .current_dir(parent)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
        .map_err(|error| format!("No se pudo ejecutar {extension}: {error}"))?;
    if !output.status.success() {
        let _ = std::fs::remove_file(&dest);
        return Err(format!(
            "Error al comprimir: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(dest)
}

pub fn create_unique_zip(dir: &Path, selected: &[PathBuf]) -> Result<PathBuf, String> {
    let base_name = if selected.len() == 1 {
        let stem = selected[0]
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Archivo");
        format!("{stem}.zip")
    } else {
        "Nueva carpeta comprimida.zip".to_string()
    };
    let dst = unique_dest_path(dir, &base_name);
    if !selected.is_empty() {
        let mut cmd = Command::new("zip");
        cmd.arg("-r").arg(&dst);
        for p in selected {
            if let Some(fname) = p.file_name() {
                cmd.arg(fname);
            }
        }
        cmd.current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Ok(st) = cmd.status() {
            if st.success() && dst.exists() {
                return Ok(dst);
            }
        }
    }
    // Valid empty ZIP End-of-Central-Directory (22 bytes).
    let empty_zip: [u8; 22] = [
        0x50, 0x4B, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    std::fs::write(&dst, empty_zip).map_err(|e| format!("Error creando ZIP: {e}"))?;
    Ok(dst)
}

pub fn create_symlink(target: &Path, link_dir: &Path, link_name: &str) -> Result<PathBuf, String> {
    let trimmed = link_name.trim();
    if trimmed.is_empty() {
        return Err("Nombre de enlace vacío".to_string());
    }
    let dst = unique_dest_path(link_dir, trimmed);
    std::os::unix::fs::symlink(target, &dst).map_err(|e| format!("Error creando enlace: {e}"))?;
    Ok(dst)
}

pub fn remove_recent_file(target: &Path) -> Result<(), String> {
    use std::io::Write;
    let xbel = home_dir().join(".local/share/recently-used.xbel");
    let raw = std::fs::read_to_string(&xbel).map_err(|e| e.to_string())?;
    let mut out = String::with_capacity(raw.len());
    let mut pos = 0usize;
    while let Some(rel_start) = raw[pos..].find("<bookmark ") {
        let start = pos + rel_start;
        out.push_str(&raw[pos..start]);
        let Some(rel_end) = raw[start..].find("</bookmark>") else {
            out.push_str(&raw[start..]);
            pos = raw.len();
            break;
        };
        let end = start + rel_end + "</bookmark>".len();
        let chunk = &raw[start..end];
        let matches_target = chunk
            .find("href=\"file://")
            .and_then(|hs| {
                let rest = &chunk[hs + 13..];
                rest.find('"').map(|he| percent_decode_path(&rest[..he]))
            })
            .is_some_and(|decoded| Path::new(&decoded) == target);
        if !matches_target {
            out.push_str(chunk);
        } else if raw[end..].starts_with('\n') {
            pos = end + 1;
            continue;
        }
        pos = end;
    }
    if pos < raw.len() {
        out.push_str(&raw[pos..]);
    }
    let parent = xbel.parent().ok_or("Ruta sin directorio")?;
    let mut pending = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    pending
        .write_all(out.as_bytes())
        .map_err(|e| e.to_string())?;
    pending.persist(&xbel).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn load_recent_files(max: usize) -> Vec<RecentEntry> {
    let mut items: Vec<RecentEntry> = Vec::new();
    let xbel = home_dir().join(".local/share/recently-used.xbel");
    let Ok(raw) = std::fs::read_to_string(xbel) else {
        return items;
    };
    let home = home_dir();
    for chunk in raw.split("<bookmark ").skip(1) {
        let Some(href_start) = chunk.find("href=\"file://") else {
            continue;
        };
        let rest = &chunk[href_start + 13..];
        let Some(href_end) = rest.find('"') else {
            continue;
        };
        let decoded = percent_decode_path(&rest[..href_end]);
        let path = PathBuf::from(&decoded);
        if !path.exists() {
            continue;
        }
        let meta = std::fs::metadata(&path).ok();
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        let accessed_secs = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| decoded.clone());
        let parent_str = path
            .parent()
            .map(|p| {
                if let Ok(rel) = p.strip_prefix(&home) {
                    if rel.as_os_str().is_empty() {
                        "Inicio".to_string()
                    } else {
                        rel.to_string_lossy().into_owned()
                    }
                } else {
                    p.to_string_lossy().into_owned()
                }
            })
            .unwrap_or_default();
        if !items.iter().any(|r| r.path == path) {
            items.push(RecentEntry {
                name: InlineStr::from_str_truncate(&name),
                path,
                parent_label: InlineStr::from_str_truncate(&parent_str),
                accessed_secs,
                is_dir,
            });
        }
    }
    items.sort_by_key(|a| std::cmp::Reverse(a.accessed_secs));
    items.truncate(max);
    items
}

pub fn load_gallery_images(max: usize) -> Vec<GalleryItem> {
    let home = home_dir();
    let roots = [home.join("Pictures"), home.join("Imágenes")];
    let mut items = Vec::new();
    let mut stack: Vec<PathBuf> = roots.into_iter().filter(|p| p.is_dir()).collect();
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for ent in rd.flatten() {
            if items.len() >= max {
                break;
            }
            let p = ent.path();
            let name_os = ent.file_name();
            let name = name_os.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let is_img = p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                matches!(
                    e.to_ascii_lowercase().as_str(),
                    "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tiff" | "tif"
                )
            });
            if !is_img {
                continue;
            }
            let meta = ent.metadata().ok();
            let mtime = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let (yr, mo, _, _, _) = format_epoch_ymd_hm(mtime);
            let month_name = match mo {
                1 => "Enero",
                2 => "Febrero",
                3 => "Marzo",
                4 => "Abril",
                5 => "Mayo",
                6 => "Junio",
                7 => "Julio",
                8 => "Agosto",
                9 => "Septiembre",
                10 => "Octubre",
                11 => "Noviembre",
                _ => "Diciembre",
            };
            items.push(GalleryItem {
                name: InlineStr::from_str_truncate(&name),
                path: InlineStr::from_str_truncate(&p.to_string_lossy()),
                modified_secs: mtime,
                month_label: InlineStr::from_str_truncate(&format!("{month_name} {yr}")),
            });
        }
    }
    items.sort_by_key(|a| std::cmp::Reverse(a.modified_secs));
    items
}

pub fn discover_mounted_volumes(udisks: &FixedSlotArena<UDisksDevice, 16>) -> Vec<VolumeInfo> {
    let mut vols: Vec<VolumeInfo> = Vec::new();
    let mut seen_mounts: Vec<String> = Vec::new();

    if let Ok(mounts) = std::fs::read_to_string("/proc/mounts") {
        for line in mounts.lines() {
            let mut parts = line.split_whitespace();
            let Some(dev) = parts.next() else { continue };
            let Some(mp_raw) = parts.next() else { continue };
            let Some(fstype) = parts.next() else { continue };
            let mp = mp_raw.replace("\\040", " ");
            let is_network = matches!(
                fstype,
                "cifs" | "smb3" | "nfs" | "nfs4" | "sshfs" | "fuse.sshfs" | "fuse.gvfsd-fuse"
            );
            let is_local_fs = matches!(
                fstype,
                "ext2"
                    | "ext3"
                    | "ext4"
                    | "btrfs"
                    | "xfs"
                    | "zfs"
                    | "ntfs"
                    | "ntfs3"
                    | "vfat"
                    | "exfat"
                    | "f2fs"
                    | "fuseblk"
                    | "iso9660"
                    | "udf"
            );
            let is_user_mount = mp == "/"
                || mp == "/home"
                || mp.starts_with("/mnt/")
                || mp.starts_with("/media/")
                || mp.starts_with("/run/media/");
            if !(is_network || (is_local_fs && is_user_mount)) {
                continue;
            }
            if seen_mounts.iter().any(|s| s == &mp) {
                continue;
            }
            if !Path::new(&mp).is_dir() {
                continue;
            }
            seen_mounts.push(mp.clone());
            let (avail, total) = core_ui::filesystem_space(Path::new(&mp)).unwrap_or((0, 0));
            let is_optical = matches!(fstype, "iso9660" | "udf") || dev.contains("/sr");
            let is_removable = mp.starts_with("/media/") || mp.starts_with("/run/media/");
            let label = if mp == "/" {
                "Sistema (/)".to_string()
            } else if mp == "/home" {
                "Datos (/home)".to_string()
            } else {
                Path::new(&mp)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&mp)
                    .to_string()
            };
            vols.push(VolumeInfo {
                label: InlineStr::from_str_truncate(&label),
                mount_point: InlineStr::from_str_truncate(&mp),
                avail_bytes: avail,
                total_bytes: total,
                is_removable,
                is_network,
                is_optical,
                mounted: true,
                udisks_idx: None,
            });
        }
    }

    for (idx, (_, dev)) in udisks.iter().enumerate() {
        let mp = dev.mount_point.as_str();
        if dev.mounted && !mp.is_empty() {
            if let Some(existing) = vols.iter_mut().find(|v| v.mount_point.as_str() == mp) {
                existing.udisks_idx = Some(idx);
                if !dev.label.is_empty() {
                    existing.label = InlineStr::from_str_truncate(dev.label.as_str());
                }
                existing.is_removable = true;
                continue;
            }
            let (avail, total) =
                core_ui::filesystem_space(Path::new(mp)).unwrap_or((0, dev.size_bytes));
            vols.push(VolumeInfo {
                label: InlineStr::from_str_truncate(dev.label.as_str()),
                mount_point: InlineStr::from_str_truncate(mp),
                avail_bytes: avail,
                total_bytes: total,
                is_removable: true,
                is_network: false,
                is_optical: dev.device_path.as_str().contains("sr"),
                mounted: true,
                udisks_idx: Some(idx),
            });
        } else {
            vols.push(VolumeInfo {
                label: InlineStr::from_str_truncate(dev.label.as_str()),
                mount_point: InlineStr::new(),
                avail_bytes: 0,
                total_bytes: dev.size_bytes,
                is_removable: true,
                is_network: false,
                is_optical: dev.device_path.as_str().contains("sr"),
                mounted: false,
                udisks_idx: Some(idx),
            });
        }
    }

    vols
}

pub fn extract_archive_here(archive: &Path, dest_dir: &Path) -> Result<(), String> {
    let lower = archive.to_string_lossy().to_lowercase();
    let status = if lower.ends_with(".zip") {
        Command::new("unzip")
            .args(["-o"])
            .arg(archive)
            .arg("-d")
            .arg(dest_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
    } else {
        Command::new("tar")
            .arg("-xf")
            .arg(archive)
            .arg("-C")
            .arg(dest_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
    };
    match status {
        Ok(st) if st.success() => Ok(()),
        Ok(st) => Err(format!("Extractor salió con {st}")),
        Err(e) => Err(format!("No se pudo ejecutar extractor: {e}")),
    }
}

#[derive(Clone, Debug, Default)]
pub struct SearchFilter {
    pub name_needle: String,
    pub content_needle: String,
    pub min_bytes: Option<u64>,
    pub max_age_days: Option<u64>,
}

pub fn parse_search_query(raw: &str) -> SearchFilter {
    let mut filter = SearchFilter::default();
    let mut name_parts: Vec<&str> = Vec::new();
    for tok in raw.split_whitespace() {
        if let Some(rest) = tok.strip_prefix("size>") {
            let low = rest.to_lowercase();
            let mult = if low.ends_with("mb") {
                1024 * 1024
            } else if low.ends_with("kb") {
                1024
            } else {
                1
            };
            let digits: String = low.chars().filter(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse::<u64>() {
                filter.min_bytes = Some(n.saturating_mul(mult));
                continue;
            }
        } else if let Some(rest) = tok.strip_prefix("days<") {
            let digits: String = rest.chars().filter(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse::<u64>() {
                filter.max_age_days = Some(n);
                continue;
            }
        } else if let Some(rest) = tok.strip_prefix("text:") {
            filter.content_needle = rest.to_string();
            continue;
        }
        name_parts.push(tok);
    }
    filter.name_needle = name_parts.join(" ");
    filter
}

pub(crate) fn scan_search(
    root: &Path,
    raw_query: &str,
    limit: usize,
    show_hidden: bool,
    cancelled: impl Fn() -> bool,
) -> Vec<(String, PathBuf, bool, u64, u64)> {
    let filter = parse_search_query(raw_query);
    let mut results = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let name_low = filter.name_needle.to_lowercase();
    let content_low = filter.content_needle.to_lowercase();
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    while let Some(dir) = stack.pop() {
        if cancelled() {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for item in rd.flatten() {
            if cancelled() || results.len() >= limit {
                return results;
            }
            let file_name = item.file_name();
            let name = file_name.to_string_lossy();
            if !show_hidden && name.starts_with('.') {
                continue;
            }
            let path = item.path();
            let meta = item.metadata().ok();
            let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
            let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let mtime = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);

            let mut matched = name_low.is_empty() || name.to_lowercase().contains(&name_low);
            if matched {
                if let Some(min_b) = filter.min_bytes {
                    if is_dir || size < min_b {
                        matched = false;
                    }
                }
            }
            if matched {
                if let Some(days) = filter.max_age_days {
                    let max_age_secs = days.saturating_mul(86_400);
                    if now_secs.saturating_sub(mtime) > max_age_secs {
                        matched = false;
                    }
                }
            }
            if matched && !content_low.is_empty() {
                if is_dir || size > 2 * 1024 * 1024 {
                    matched = false;
                } else if let Ok(bytes) = std::fs::read(&path) {
                    let text = String::from_utf8_lossy(&bytes).to_lowercase();
                    if !text.contains(&content_low) {
                        matched = false;
                    }
                } else {
                    matched = false;
                }
            }
            if matched {
                let rel = path
                    .strip_prefix(root)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| name.into_owned());
                results.push((rel, path.clone(), is_dir, size, mtime));
            }
            if is_dir {
                stack.push(path);
            }
        }
    }
    results
}

fn is_video_thumb_ext(ext: &str) -> bool {
    [
        "mp4", "mkv", "webm", "avi", "mov", "m4v", "flv", "wmv", "ts", "mpg", "mpeg",
    ]
    .iter()
    .any(|e| ext.eq_ignore_ascii_case(e))
}

pub fn is_image_thumb_candidate(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    [
        "png", "jpg", "jpeg", "webp", "gif", "bmp", "ico", "tiff", "tif",
    ]
    .iter()
    .any(|e| ext.eq_ignore_ascii_case(e))
        || is_video_thumb_ext(ext)
}

fn thumb_debug_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("RX_FM_THUMB_DEBUG")
            .ok()
            .is_some_and(|v| !v.is_empty() && v != "0")
    })
}

fn ffmpeg_decode_frame(
    path: &Path,
    target_px: u32,
    seek_one_sec: bool,
) -> Option<tiny_skia::Pixmap> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-nostdin", "-threads", "1", "-v", "error"]);
    if seek_one_sec {
        cmd.args(["-ss", "00:00:01"]);
    }
    let out = match cmd
        .arg("-i")
        .arg(path)
        .args([
            "-vframes",
            "1",
            "-vf",
            &format!("scale={target_px}:{target_px}:force_original_aspect_ratio=decrease"),
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "-",
        ])
        .stdin(Stdio::null())
        .output()
    {
        Ok(out) => out,
        Err(err) => {
            if thumb_debug_enabled() {
                eprintln!(
                    "rx-fm thumb ffmpeg spawn error for {}: {err}",
                    path.display()
                );
            }
            return None;
        }
    };
    if !out.status.success() || out.stdout.is_empty() {
        if thumb_debug_enabled() {
            let msg = String::from_utf8_lossy(&out.stderr);
            eprintln!(
                "rx-fm thumb ffmpeg error for {} (status {}): {}",
                path.display(),
                out.status,
                msg.trim()
            );
        }
        return None;
    }
    match tiny_skia::Pixmap::decode_png(&out.stdout) {
        Ok(pm) => Some(pm),
        Err(err) => {
            if thumb_debug_enabled() {
                eprintln!(
                    "rx-fm thumb ffmpeg PNG decode error for {}: {err}",
                    path.display()
                );
            }
            None
        }
    }
}

fn decode_native_image_thumbnail(path: &Path, target_px: u32) -> Option<tiny_skia::Pixmap> {
    let reader = match image::ImageReader::open(path) {
        Ok(r) => r,
        Err(err) => {
            if thumb_debug_enabled() {
                eprintln!("rx-fm thumb open error for {}: {err}", path.display());
            }
            return None;
        }
    };
    let reader = match reader.with_guessed_format() {
        Ok(r) => r,
        Err(err) => {
            if thumb_debug_enabled() {
                eprintln!(
                    "rx-fm thumb format sniff error for {}: {err}",
                    path.display()
                );
            }
            return None;
        }
    };
    let img = match reader.decode() {
        Ok(img) => img,
        Err(err) => {
            if thumb_debug_enabled() {
                eprintln!("rx-fm thumb decode error for {}: {err}", path.display());
            }
            return None;
        }
    };

    let target = target_px.max(1);
    let resized = if img.width() > target || img.height() > target {
        img.resize(target, target, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = resized.to_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    if w == 0 || h == 0 {
        return None;
    }
    let mut pm = tiny_skia::Pixmap::new(w, h)?;
    let src = rgba.as_raw();
    let dst = pm.data_mut();
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0.iter_mut())
    {
        let a = s[3];
        if a == 255 {
            d[0] = s[0];
            d[1] = s[1];
            d[2] = s[2];
            d[3] = 255;
        } else if a == 0 {
            d[0] = 0;
            d[1] = 0;
            d[2] = 0;
            d[3] = 0;
        } else {
            let a16 = a as u16;
            d[0] = ((s[0] as u16 * a16 + 127) / 255) as u8;
            d[1] = ((s[1] as u16 * a16 + 127) / 255) as u8;
            d[2] = ((s[2] as u16 * a16 + 127) / 255) as u8;
            d[3] = a;
        }
    }
    Some(pm)
}

pub fn decode_thumbnail_pixmap(path: &Path, target_px: u32) -> Option<tiny_skia::Pixmap> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if is_video_thumb_ext(ext) {
        let raw_pm = ffmpeg_decode_frame(path, target_px, true)
            .or_else(|| ffmpeg_decode_frame(path, target_px, false))?;
        if raw_pm.width() <= target_px && raw_pm.height() <= target_px {
            return Some(raw_pm);
        }
        let scale = (target_px as f32 / raw_pm.width().max(1) as f32)
            .min(target_px as f32 / raw_pm.height().max(1) as f32);
        let nw = ((raw_pm.width() as f32 * scale).round() as u32).max(1);
        let nh = ((raw_pm.height() as f32 * scale).round() as u32).max(1);
        let mut dst = tiny_skia::Pixmap::new(nw, nh)?;
        let paint = tiny_skia::PixmapPaint {
            quality: tiny_skia::FilterQuality::Bilinear,
            ..tiny_skia::PixmapPaint::default()
        };
        let ts = tiny_skia::Transform::from_scale(scale, scale);
        dst.draw_pixmap(0, 0, raw_pm.as_ref(), &paint, ts, None);
        Some(dst)
    } else {
        decode_native_image_thumbnail(path, target_px)
    }
}

pub fn format_epoch_ymd_hm(secs: u64) -> (i32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = (rem / 3600) as u32;
    let min = ((rem % 3600) / 60) as u32;
    // Howard Hinnant civil-from-days algorithm
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
    (year, m as u32, d as u32, hour, min)
}

#[cfg(test)]
mod thumb_decode_tests {
    use super::*;

    #[test]
    fn native_decode_thumbnail_pixmap_handles_png_jpeg_misnamed_alpha_and_corrupt() {
        let base = std::env::temp_dir().join(format!("arenade_thumb_dec_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        let png_path = base.join("sample.png");
        let img_png = image::RgbaImage::from_pixel(120, 60, image::Rgba([0, 255, 0, 255]));
        img_png
            .save_with_format(&png_path, image::ImageFormat::Png)
            .unwrap();
        let pm = decode_thumbnail_pixmap(&png_path, 56).expect("png thumb");
        assert_eq!((pm.width(), pm.height()), (56, 28));

        let jpg_path = base.join("photo.JPG");
        let img_jpg = image::RgbImage::from_pixel(120, 60, image::Rgb([0, 64, 255]));
        img_jpg
            .save_with_format(&jpg_path, image::ImageFormat::Jpeg)
            .unwrap();
        assert!(is_image_thumb_candidate(&jpg_path));
        let pm_jpg = decode_thumbnail_pixmap(&jpg_path, 56).expect("jpg thumb");
        assert_eq!((pm_jpg.width(), pm_jpg.height()), (56, 28));

        // Misnamed JPEG carrying .PNG extension must still sniff and decode natively.
        let misnamed = base.join("misnamed.PNG");
        img_jpg
            .save_with_format(&misnamed, image::ImageFormat::Jpeg)
            .unwrap();
        assert!(is_image_thumb_candidate(&misnamed));
        let pm_mis = decode_thumbnail_pixmap(&misnamed, 56).expect("misnamed jpeg-as-png thumb");
        assert_eq!((pm_mis.width(), pm_mis.height()), (56, 28));

        // Translucent PNG pixels must be premultiplied for tiny-skia.
        let alpha_path = base.join("alpha.webp");
        let img_alpha = image::RgbaImage::from_pixel(16, 16, image::Rgba([200, 100, 50, 128]));
        img_alpha
            .save_with_format(&alpha_path, image::ImageFormat::Png)
            .unwrap();
        let pm_alpha = decode_thumbnail_pixmap(&alpha_path, 56).expect("alpha thumb");
        let px = pm_alpha.pixel(8, 8).unwrap();
        assert_eq!(px.alpha(), 128);
        assert_eq!(px.red(), ((200u16 * 128 + 127) / 255) as u8);
        assert_eq!(px.green(), ((100u16 * 128 + 127) / 255) as u8);

        // 0-byte empty file must fail cleanly as None.
        let empty_path = base.join("empty.png");
        std::fs::write(&empty_path, b"").unwrap();
        assert!(decode_thumbnail_pixmap(&empty_path, 56).is_none());

        assert!(!is_image_thumb_candidate(&base.join("vector.svg")));
        assert!(!is_image_thumb_candidate(&base.join("notes.txt")));

        let _ = std::fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod quick_access_tests {
    use super::*;

    #[test]
    fn default_folder_unpin_survives_reload_and_can_be_pinned_again() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let desktop = home.join("Desktop");
        std::fs::create_dir(&desktop).unwrap();
        let trash = home.join("trash");
        let mut bookmarks = FixedSlotArena::new();
        load_places_and_bookmarks_for(home, &trash, &mut bookmarks);
        assert!(bookmarks
            .iter()
            .any(|(_, b)| Path::new(b.path.as_str()) == desktop));
        set_quick_access_pinned_at(home, &desktop, false).unwrap();
        load_places_and_bookmarks_for(home, &trash, &mut bookmarks);
        assert!(!bookmarks
            .iter()
            .any(|(_, b)| Path::new(b.path.as_str()) == desktop));
        set_quick_access_pinned_at(home, &desktop, true).unwrap();
        load_places_and_bookmarks_for(home, &trash, &mut bookmarks);
        assert!(bookmarks
            .iter()
            .any(|(_, b)| Path::new(b.path.as_str()) == desktop));
    }

    #[test]
    fn quick_folder_archives_round_trip_contents_without_overwriting() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("-carpeta con espacios");
        std::fs::create_dir(&source).unwrap();
        std::fs::write(source.join("dato.txt"), b"contenido de prueba").unwrap();
        for format in 0..3 {
            let archive = compress_quick_access_folder(&source, format).unwrap();
            let original = std::fs::read(&archive).unwrap();
            let second = compress_quick_access_folder(&source, format).unwrap();
            assert_ne!(archive, second);
            assert_eq!(std::fs::read(&archive).unwrap(), original);
            let extracted = temp.path().join(format!("extraido-{format}"));
            std::fs::create_dir(&extracted).unwrap();
            let status = match format {
                0 => Command::new("unzip")
                    .arg("-q")
                    .arg(&archive)
                    .arg("-d")
                    .arg(&extracted)
                    .status(),
                1 => Command::new("7z")
                    .arg("x")
                    .arg(&archive)
                    .arg(format!("-o{}", extracted.display()))
                    .stdout(Stdio::null())
                    .status(),
                _ => Command::new("tar")
                    .arg("-xf")
                    .arg(&archive)
                    .arg("-C")
                    .arg(&extracted)
                    .status(),
            }
            .unwrap();
            assert!(status.success());
            assert_eq!(
                std::fs::read(extracted.join("-carpeta con espacios/dato.txt")).unwrap(),
                b"contenido de prueba"
            );
        }
    }
}
