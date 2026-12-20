#![forbid(unsafe_code)]

//! Bounded, validated startup rasters. No discovery or disk access during frames.
use super::{IconCache, IconSlot, MAX_ICON_SLOTS};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use tiny_skia::Pixmap;

const MAGIC: &[u8; 8] = b"ARICONS2";
const LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(super) struct Source {
    path: PathBuf,
    len: u64,
    modified: u128,
    directory_modified: u128,
}

fn modified(path: &Path) -> Option<u128> {
    std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|t| t.as_nanos())
}

impl Source {
    pub(super) fn capture(path: PathBuf) -> Option<Self> {
        let len = std::fs::metadata(&path).ok()?.len();
        let stamp = modified(&path)?;
        let directory_modified = modified(path.parent()?)?;
        Some(Self {
            path,
            len,
            modified: stamp,
            directory_modified,
        })
    }
    fn current(&self) -> bool {
        Self::capture(self.path.clone()).is_some_and(|s| {
            s.len == self.len
                && s.modified == self.modified
                && s.directory_modified == self.directory_modified
        })
    }
}

pub(super) fn path(theme: &str) -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
    let mut hash = DefaultHasher::new();
    theme.hash(&mut hash);
    Some(
        base.join("arenade")
            .join(format!("menu-icons-{:016x}.bin", hash.finish())),
    )
}

fn theme_stamp(theme: &str) -> u64 {
    let mut hash = DefaultHasher::new();
    theme.hash(&mut hash);
    let mut roots = vec![PathBuf::from("/usr/share/icons")];
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        roots.push(home.join(".local/share/icons"));
        roots.push(home.join(".icons"));
    }
    for root in roots {
        modified(&root).hash(&mut hash);
        for suffix in [
            "",
            "index.theme",
            "scalable/apps",
            "apps",
            "32x32/apps",
            "48x48/apps",
            "apps/scalable",
            "apps/32",
            "apps/48",
        ] {
            modified(&root.join(theme).join(suffix)).hash(&mut hash);
        }
    }
    hash.finish()
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        let result = self.0.get(..len)?;
        self.0 = &self.0[len..];
        Some(result)
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.bytes(2)?.try_into().ok()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.bytes(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.bytes(8)?.try_into().ok()?))
    }
    fn u128(&mut self) -> Option<u128> {
        Some(u128::from_le_bytes(self.bytes(16)?.try_into().ok()?))
    }
    fn text(&mut self, limit: usize) -> Option<&'a str> {
        let len = usize::from(self.u16()?);
        if len > limit {
            return None;
        }
        std::str::from_utf8(self.bytes(len)?).ok()
    }
}
fn text(out: &mut impl Write, s: &str) -> std::io::Result<()> {
    out.write_all(&(s.len() as u16).to_le_bytes())?;
    out.write_all(s.as_bytes())
}

pub(super) fn save(cache: &IconCache, path: &Path) -> std::io::Result<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    std::fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    let entries: Vec<_> = cache
        .slots
        .iter()
        .filter(|s| {
            s.occupied
                && s.pixmap.is_some()
                && s.source
                    .as_ref()
                    .is_some_and(|source| source.path.to_str().is_some_and(|p| p.len() <= 512))
        })
        .collect();
    if entries.is_empty() {
        return Ok(());
    }
    // The cache already bounds each raster to 128x128 and the slot count to 512.
    let mut bytes = 0;
    let entries: Vec<_> = entries
        .into_iter()
        .take_while(|s| {
            bytes += s.pixmap.as_ref().map_or(0, |p| p.data().len()) + 1024;
            bytes < LIMIT as usize - 1024
        })
        .collect();
    file.write_all(MAGIC)?;
    file.write_all(&theme_stamp(cache.theme_name.as_str()).to_le_bytes())?;
    text(&mut file, cache.theme_name.as_str())?;
    file.write_all(&(entries.len() as u16).to_le_bytes())?;
    for slot in entries {
        let source = slot.source.as_ref().expect("filtered source");
        let pixmap = slot.pixmap.as_ref().expect("filtered raster");
        text(&mut file, slot.key.as_str())?;
        text(&mut file, source.path.to_str().unwrap_or(""))?;
        file.write_all(&source.len.to_le_bytes())?;
        file.write_all(&source.modified.to_le_bytes())?;
        file.write_all(&source.directory_modified.to_le_bytes())?;
        file.write_all(&slot.size.to_le_bytes())?;
        file.write_all(&slot.tint_rgba.to_le_bytes())?;
        file.write_all(&(pixmap.width() as u16).to_le_bytes())?;
        file.write_all(&(pixmap.height() as u16).to_le_bytes())?;
        file.write_all(pixmap.data())?;
    }
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

pub(super) fn load(cache: &mut IconCache, path: &Path) {
    let Ok(file) = std::fs::File::open(path) else {
        return;
    };
    if file.metadata().map_or(true, |m| m.len() > LIMIT) {
        return;
    }
    let mut bytes = Vec::new();
    if file.take(LIMIT + 1).read_to_end(&mut bytes).is_err() || bytes.len() > LIMIT as usize {
        return;
    }
    let _ = decode(cache, &bytes);
}

fn decode(cache: &mut IconCache, bytes: &[u8]) -> Option<()> {
    let mut input = Reader(bytes);
    if input.bytes(8)? != MAGIC
        || input.u64()? != theme_stamp(cache.theme_name.as_str())
        || input.text(64)? != cache.theme_name.as_str()
    {
        return None;
    }
    let count = usize::from(input.u16()?);
    if count > MAX_ICON_SLOTS {
        return None;
    }
    // Decode fully before importing so a truncated snapshot never leaves partial state.
    let mut slots = Vec::with_capacity(count);
    for _ in 0..count {
        let key = super::IconRef::from_str_truncate(input.text(super::ICON_REF_CAPACITY)?);
        let path = PathBuf::from(input.text(512)?);
        let source = Source {
            path,
            len: input.u64()?,
            modified: input.u128()?,
            directory_modified: input.u128()?,
        };
        let size = input.u16()?;
        let tint_rgba = input.u32()?;
        let w = input.u16()?;
        let h = input.u16()?;
        if !(8..=128).contains(&size) || w == 0 || h == 0 || w > 128 || h > 128 {
            return None;
        }
        let pixels = input.bytes(usize::from(w) * usize::from(h) * 4)?;
        if !source.current() {
            continue;
        }
        let mut pixmap = Pixmap::new(u32::from(w), u32::from(h))?;
        pixmap.data_mut().copy_from_slice(pixels);
        slots.push(IconSlot {
            key,
            size,
            tint_rgba,
            pixmap: Some(pixmap),
            source: Some(Box::new(source)),
            last_used: 0,
            occupied: true,
        });
    }
    if !input.0.is_empty() {
        return None;
    }
    for (dst, src) in cache.slots.iter_mut().zip(slots) {
        *dst = src;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn startup_rasters_load_without_discovery_and_reject_changed_sources_or_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let sources = dir.path().join("sources");
        std::fs::create_dir(&sources).unwrap();
        let source = sources.join("icon.png");
        let snapshot = dir.path().join("snapshot");
        let mut image = Pixmap::new(32, 32).unwrap();
        image.fill(tiny_skia::Color::from_rgba8(10, 40, 80, 255));
        std::fs::write(&source, b"source").unwrap();
        let mut warm = IconCache::new("test-theme");
        warm.store_slot(
            "test-icon",
            32,
            0xffffffff,
            Some(image),
            Source::capture(source.clone()).map(Box::new),
        );
        save(&warm, &snapshot).unwrap();
        let bytes = std::fs::read(&snapshot).unwrap();
        let mut fresh = IconCache::new("test-theme");
        load(&mut fresh, &snapshot);
        assert!(fresh.path_index.is_none());
        assert!(fresh
            .slots
            .iter()
            .any(|s| s.key.as_str() == "test-icon" && s.pixmap.is_some()));
        std::fs::write(&source, b"changed source").unwrap();
        let mut changed = IconCache::new("test-theme");
        load(&mut changed, &snapshot);
        assert!(changed.slots.iter().all(|s| !s.occupied));
        for truncated in [0, 7, 20, bytes.len() - 1] {
            let mut broken = IconCache::new("test-theme");
            assert!(decode(&mut broken, &bytes[..truncated]).is_none());
            assert!(broken.slots.iter().all(|s| !s.occupied));
        }
    }

    #[test]
    fn startup_rasters_preserve_long_absolute_icon_keys_over_96_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir
            .path()
            .join("home/usuario_muy_largo_ubuntu/.local/share/icons/hicolor/256x256/apps");
        std::fs::create_dir_all(&nested).unwrap();
        let source = nested.join("antigravity.png");
        let long_key = source.to_str().unwrap();
        assert!(long_key.len() > 96, "expected key > 96 bytes: {long_key}");
        std::fs::write(&source, b"source").unwrap();
        let snapshot = dir.path().join("snapshot");
        let mut image = Pixmap::new(32, 32).unwrap();
        image.fill(tiny_skia::Color::from_rgba8(10, 40, 80, 255));

        let mut warm = IconCache::new("test-theme");
        warm.store_slot(
            long_key,
            32,
            0xffffffff,
            Some(image),
            Source::capture(source.clone()).map(Box::new),
        );
        save(&warm, &snapshot).unwrap();

        let mut fresh = IconCache::new("test-theme");
        load(&mut fresh, &snapshot);
        assert!(fresh
            .slots
            .iter()
            .any(|s| s.occupied && s.key.as_str() == long_key && s.pixmap.is_some()));
    }
}
