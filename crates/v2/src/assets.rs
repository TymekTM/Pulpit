//! Content-addressed asset store (`<sha256>.<ext>` root for board images, `covers/` for disposable art).

use std::collections::{HashMap, HashSet};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::PathBuf;
use std::sync::Mutex;

use base64::Engine as _;
use sha2::{Digest, Sha256};

const COVERS_DIR: &str = "covers";

#[derive(Clone)]
struct Entry {
    ext: String,
    cover: bool,
}

pub struct AssetStore {
    dir: PathBuf,
    exts: Mutex<HashMap<String, Entry>>,
    url_hashes: Mutex<HashMap<[u8; 16], String>>,
    pinned: Mutex<HashSet<String>>,
}

impl AssetStore {
    pub fn open(dir: PathBuf) -> std::io::Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let covers = dir.join(COVERS_DIR);
        let legacy = !covers.exists();
        let mut exts = HashMap::new();
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                let Some((hash, ext)) = split_stem(&name) else {
                    continue;
                };
                if legacy {
                    let _ = std::fs::remove_file(entry.path());
                    continue;
                }
                match std::fs::read(entry.path()) {
                    Ok(bytes) if hash == hex::encode(Sha256::digest(&bytes)) => {
                        exts.insert(
                            hash.into(),
                            Entry {
                                ext: ext.into(),
                                cover: false,
                            },
                        );
                    }
                    _ => {
                        tracing::warn!(file = %name, "asset content does not match its hash name - dropping it");
                        let _ = std::fs::remove_file(entry.path());
                    }
                }
            }
        }
        if let Err(e) = std::fs::remove_dir_all(&covers) {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(error = %e, "could not wipe the cover cache");
            }
        }
        std::fs::create_dir_all(&covers)?;
        Ok(Self {
            dir,
            exts: Mutex::new(exts),
            url_hashes: Mutex::new(HashMap::new()),
            pinned: Mutex::new(HashSet::new()),
        })
    }

    fn path_of(&self, hash: &str, entry: &Entry) -> PathBuf {
        let name = format!("{hash}.{}", entry.ext);
        if entry.cover {
            self.dir.join(COVERS_DIR).join(name)
        } else {
            self.dir.join(name)
        }
    }

    pub fn import_bytes(&self, bytes: &[u8], ext: &str) -> std::io::Result<String> {
        let (ext, hash) = (normalize_ext(ext), hex::encode(Sha256::digest(bytes)));
        let entry = Entry { ext, cover: false };
        let path = self.path_of(&hash, &entry);
        if !path.exists() {
            pulpit_db::write_atomic(&path, bytes)?;
        }
        let prev = self
            .exts
            .lock()
            .expect("asset store poisoned")
            .insert(hash.clone(), entry);
        if let Some(p) = prev.filter(|p| p.cover) {
            let _ = std::fs::remove_file(self.path_of(&hash, &p));
        }
        Ok(hash)
    }

    pub fn import_cover_bytes(&self, bytes: &[u8], ext: &str) -> std::io::Result<String> {
        let (ext, hash) = (normalize_ext(ext), hex::encode(Sha256::digest(bytes)));
        let existing = self
            .exts
            .lock()
            .expect("asset store poisoned")
            .get(&hash)
            .cloned();
        if let Some(e) = existing.as_ref().filter(|e| !e.cover) {
            if self.path_of(&hash, e).exists() {
                return Ok(hash);
            }
        }
        let entry = Entry { ext, cover: true };
        let path = self.path_of(&hash, &entry);
        if !path.exists() {
            std::fs::create_dir_all(self.dir.join(COVERS_DIR))?;
            pulpit_db::write_atomic(&path, bytes)?;
        }
        self.exts
            .lock()
            .expect("asset store poisoned")
            .insert(hash.clone(), entry);
        Ok(hash)
    }

    pub fn import_data_url(&self, url: &str) -> Option<String> {
        let fp = url_fingerprint(url);
        if let Some(hash) = self
            .url_hashes
            .lock()
            .expect("asset store poisoned")
            .get(&fp)
        {
            return Some(hash.clone());
        }
        let (head, payload) = url.strip_prefix("data:")?.split_once(',')?;
        let ext = mime_to_ext(head.strip_suffix(";base64")?)?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(payload)
            .ok()?;
        let hash = self.import_bytes(&bytes, ext).ok()?;
        self.pinned
            .lock()
            .expect("asset store poisoned")
            .insert(hash.clone());
        let mut urls = self.url_hashes.lock().expect("asset store poisoned");
        if urls.len() >= 512 {
            urls.clear();
        }
        urls.insert(fp, hash.clone());
        Some(hash)
    }

    pub fn get(&self, hash: &str) -> Option<Vec<u8>> {
        let entry = self
            .exts
            .lock()
            .expect("asset store poisoned")
            .get(hash)
            .cloned()?;
        std::fs::read(self.path_of(hash, &entry)).ok()
    }

    pub fn remove(&self, hash: &str) -> bool {
        if self
            .pinned
            .lock()
            .expect("asset store poisoned")
            .contains(hash)
        {
            return false;
        }
        let Some(entry) = self.exts.lock().expect("asset store poisoned").remove(hash) else {
            return false;
        };
        match std::fs::remove_file(self.path_of(hash, &entry)) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
            Err(e) => {
                tracing::warn!(hash, error = %e, "could not delete asset file");
                false
            }
        }
    }

    pub fn read_for_serving(&self, hash: &str, range: Option<&str>) -> std::io::Result<AssetBody> {
        let entry = self
            .exts
            .lock()
            .expect("asset store poisoned")
            .get(hash)
            .cloned()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "unknown hash"))?;
        let mut file = std::fs::File::open(self.path_of(hash, &entry))?;
        let total = file.metadata()?.len();
        let Some(spec) = range else {
            let mut bytes = Vec::with_capacity(total as usize);
            file.read_to_end(&mut bytes)?;
            return Ok(AssetBody::Full(bytes));
        };
        let Some((start, end_incl)) = parse_byte_range(spec, total) else {
            return Ok(AssetBody::Unsatisfiable(total));
        };
        file.seek(SeekFrom::Start(start))?;
        let take = end_incl - start + 1;
        let mut bytes = Vec::with_capacity(take as usize);
        file.take(take).read_to_end(&mut bytes)?;
        if bytes.is_empty() {
            return Ok(AssetBody::Unsatisfiable(total));
        }
        Ok(AssetBody::Window {
            start,
            end_incl: start + bytes.len() as u64 - 1,
            total,
            bytes,
        })
    }

    pub fn content_type(&self, hash: &str) -> Option<&'static str> {
        let entry = self
            .exts
            .lock()
            .expect("asset store poisoned")
            .get(hash)
            .cloned()?;
        Some(content_type(&entry.ext))
    }
}

#[derive(Debug, PartialEq)]
pub enum AssetBody {
    Full(Vec<u8>),
    Window {
        start: u64,
        end_incl: u64,
        total: u64,
        bytes: Vec<u8>,
    },
    Unsatisfiable(u64),
}

pub fn parse_byte_range(spec: &str, total: u64) -> Option<(u64, u64)> {
    let rest = spec.trim().strip_prefix("bytes=")?;
    if rest.contains(',') {
        return None;
    }
    let (first, last) = rest.trim().split_once('-')?;
    if first.is_empty() {
        let n: u64 = last.trim().parse().ok().filter(|&n| n > 0)?;
        return Some((total.checked_sub(n)?, total - 1));
    }
    let start: u64 = first.trim().parse().ok().filter(|&s| s < total)?;
    let end = if last.trim().is_empty() {
        total - 1
    } else {
        last.trim().parse::<u64>().ok()?.min(total - 1)
    };
    (end >= start).then_some((start, end))
}

pub fn is_valid_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

fn url_fingerprint(url: &str) -> [u8; 16] {
    use std::hash::{Hash, Hasher};
    let seeded = |seed: u64| {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (seed, url).hash(&mut h);
        h.finish().to_be_bytes()
    };
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&seeded(1));
    out[8..].copy_from_slice(&seeded(2));
    out
}

fn split_stem(file_name: &str) -> Option<(&str, &str)> {
    let (hash, ext) = file_name.rsplit_once('.')?;
    is_valid_hash(hash).then_some((hash, ext))
}

fn normalize_ext(ext: &str) -> String {
    let cleaned: String = ext
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if cleaned.is_empty() {
        "bin".into()
    } else {
        cleaned
    }
}

const MIME_MAP: &[(&str, &str)] = &[
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("svg", "image/svg+xml"),
    ("mp4", "video/mp4"),
    ("webm", "video/webm"),
    ("ogg", "audio/ogg"),
];

fn mime_to_ext(mime: &str) -> Option<&'static str> {
    let m = mime.to_ascii_lowercase();
    if m == "image/jpg" {
        return Some("jpg");
    }
    MIME_MAP
        .iter()
        .find(|(_, ct)| *ct == m)
        .map(|(ext, _)| *ext)
}

pub fn content_type(ext: &str) -> &'static str {
    MIME_MAP
        .iter()
        .find(|(e, _)| *e == ext)
        .map_or("application/octet-stream", |(_, ct)| *ct)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data_url(mime: &str, bytes: &[u8]) -> String {
        format!(
            "data:{mime};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        )
    }

    #[test]
    fn imports_pins_cache_ranges_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let store = AssetStore::open(dir.path().to_path_buf()).unwrap();

        let h = store.import_bytes(b"hello", "png").unwrap();
        assert!(is_valid_hash(&h) && store.import_bytes(b"hello", "png").unwrap() == h);
        assert_eq!(
            (store.get(&h).as_deref(), store.content_type(&h)),
            (Some(b"hello".as_slice()), Some("image/png"))
        );
        assert!(store.get(&"0".repeat(64)).is_none() && store.get("bad").is_none());

        let u1 = data_url("image/png", b"png-bytes");
        let uh = store.import_data_url(&u1).unwrap();
        assert_eq!(
            store
                .import_data_url(&data_url("image/jpeg", b"png-bytes"))
                .unwrap(),
            uh
        );
        assert!(
            store.import_data_url("data:image/png,notb64").is_none()
                && store.import_data_url("https://x/y.png").is_none()
        );
        assert!(store
            .import_data_url("data:image/tiff;base64,Zm9v")
            .is_none());
        assert!(!store
            .url_hashes
            .lock()
            .unwrap()
            .contains_key(&url_fingerprint("data:image/tiff;base64,Zm9v")));
        let before = store.url_hashes.lock().unwrap().len();
        assert_eq!(store.import_data_url(&u1).unwrap(), uh);
        assert_eq!(store.url_hashes.lock().unwrap().len(), before);

        let b_a = store
            .import_data_url(&data_url("image/jpeg", b"cover-a"))
            .unwrap();
        assert_eq!(store.import_cover_bytes(b"cover-a", "jpg").unwrap(), b_a);
        assert!(!store.remove(&b_a) && store.get(&b_a).is_some());
        let c_b = store.import_cover_bytes(b"cover-b", "jpg").unwrap();
        assert_eq!(
            store
                .import_data_url(&data_url("image/jpeg", b"cover-b"))
                .unwrap(),
            c_b
        );
        assert!(!store.remove(&c_b) && store.get(&c_b).is_some());
        let own = store.import_cover_bytes(b"cover-c", "jpg").unwrap();
        assert!(store.remove(&own) && store.get(&own).is_none());

        for (spec, want) in [
            ("bytes=0-3", Some((0, 3))),
            ("bytes=4-", Some((4, 9))),
            ("bytes=-3", Some((7, 9))),
            ("bytes=8-99", Some((8, 9))),
            ("bytes=10-", None),
            ("bytes=-0", None),
            ("bytes=5-2", None),
            ("items=0-1", None),
            ("bytes=0-1,3-4", None),
        ] {
            assert_eq!(parse_byte_range(spec, 10), want, "{spec}");
        }

        let cover = store.import_cover_bytes(b"0123456789", "png").unwrap();
        assert_eq!(
            store.read_for_serving(&cover, None).unwrap(),
            AssetBody::Full(b"0123456789".to_vec())
        );
        assert_eq!(
            store.read_for_serving(&cover, Some("bytes=2-4")).unwrap(),
            AssetBody::Window {
                start: 2,
                end_incl: 4,
                total: 10,
                bytes: b"234".to_vec()
            }
        );
        let stray = dir
            .path()
            .join(COVERS_DIR)
            .join(format!("{}.jpg", "a".repeat(64)));
        std::fs::write(&stray, b"bad").unwrap();
        drop(store);

        let reopened = AssetStore::open(dir.path().to_path_buf()).unwrap();
        assert!(reopened.get(&h).as_deref() == Some(b"hello".as_slice()));
        assert!(reopened.get(&cover).is_none() && !stray.exists());
        assert_eq!(
            std::fs::read_dir(dir.path().join(COVERS_DIR))
                .unwrap()
                .count(),
            0
        );
        assert!(reopened.read_for_serving(&cover, None).is_err());
        assert_eq!(
            reopened.import_cover_bytes(b"0123456789", "png").unwrap(),
            cover
        );
        assert!(dir
            .path()
            .join(COVERS_DIR)
            .join(format!("{cover}.png"))
            .exists());

        let take = reopened.import_cover_bytes(b"same-bytes", "jpg").unwrap();
        let cp = dir.path().join(COVERS_DIR).join(format!("{take}.jpg"));
        assert!(cp.exists());
        assert_eq!(reopened.import_bytes(b"same-bytes", "jpg").unwrap(), take);
        assert!(!cp.exists() && reopened.get(&take).as_deref() == Some(b"same-bytes".as_slice()));
    }

    #[test]
    fn corrupt_and_legacy_stores_heal() {
        let dir = tempfile::tempdir().unwrap();
        let hash = hex::encode(Sha256::digest(b"good-bytes"));
        std::fs::create_dir(dir.path().join(COVERS_DIR)).unwrap();
        let p = dir.path().join(format!("{hash}.png"));
        std::fs::write(&p, b"tampered").unwrap();
        let store = AssetStore::open(dir.path().to_path_buf()).unwrap();
        assert!(store.get(&hash).is_none() && store.content_type(&hash).is_none() && !p.exists());
        assert_eq!(store.import_bytes(b"good-bytes", "png").unwrap(), hash);
        assert_eq!(store.get(&hash).as_deref(), Some(b"good-bytes".as_slice()));

        let leg = tempfile::tempdir().unwrap();
        let old = leg
            .path()
            .join(format!("{}.png", hex::encode(Sha256::digest(b"old"))));
        let note = leg.path().join("notes.txt");
        std::fs::write(&old, b"old").unwrap();
        std::fs::write(&note, b"keep").unwrap();
        let s = AssetStore::open(leg.path().to_path_buf()).unwrap();
        assert!(!old.exists() && note.exists());
        let b = s.import_bytes(b"new", "png").unwrap();
        drop(s);
        assert_eq!(
            AssetStore::open(leg.path().to_path_buf())
                .unwrap()
                .get(&b)
                .as_deref(),
            Some(b"new".as_slice())
        );
    }
}
