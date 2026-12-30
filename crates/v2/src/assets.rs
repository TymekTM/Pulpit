//! Content-addressed asset store (`docs/protocol-v2.md` §7): board images are
//! `<sha256>.<ext>` files in the root, indexed unread at open and checked against
//! their name on first use; producer covers never leave memory.

use std::collections::{HashMap, HashSet};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use sha2::{Digest, Sha256};

/// Marks a store that keeps covers out of its root (see [`AssetStore::open`]).
const COVERS_DIR: &str = "covers";
/// Distinct data URLs remembered between board builds.
const URL_CACHE_CAP: usize = 512;

#[derive(Clone)]
enum Entry {
    /// Board image at `<dir>/<hash>.<ext>`. A file found at open is indexed with
    /// `verified: false` and hashed against its name on first use.
    File { ext: String, verified: bool },
    /// Producer cover (SMTC thumbnail, Spotify art): memory only, never on disk.
    Cover { ext: String, bytes: Arc<[u8]> },
}

impl Entry {
    fn ext(&self) -> &str {
        match self {
            Entry::File { ext, .. } | Entry::Cover { ext, .. } => ext,
        }
    }
}

/// data-URL fingerprint -> hash, least-recently-used first out at `URL_CACHE_CAP`.
/// Board builds re-import the same URL strings on every generation bump; the
/// fingerprint (not the URL) is the key so multi-MB base64 strings stay out of it.
#[derive(Default)]
struct UrlCache {
    entries: HashMap<[u8; 16], (u64, String)>,
    clock: u64,
}

impl UrlCache {
    fn tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    fn get(&mut self, fp: &[u8; 16]) -> Option<String> {
        let now = self.tick();
        let (used, hash) = self.entries.get_mut(fp)?;
        *used = now;
        Some(hash.clone())
    }

    fn insert(&mut self, fp: [u8; 16], hash: String) {
        if !self.entries.contains_key(&fp) && self.entries.len() >= URL_CACHE_CAP {
            if let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(fp, _)| *fp)
            {
                self.entries.remove(&oldest);
            }
        }
        let used = self.tick();
        self.entries.insert(fp, (used, hash));
    }
}

pub struct AssetStore {
    dir: PathBuf,
    exts: Mutex<HashMap<String, Entry>>,
    url_hashes: Mutex<UrlCache>,
    /// Hashes some board image resolved to (every board image goes through
    /// [`AssetStore::import_data_url`]). [`AssetStore::remove`] refuses them: the
    /// store is content-addressed, so a cover the art LRU imported can be
    /// byte-identical to a board image, in either order. Never shrinks - at worst
    /// one stale pin keeps a file that would otherwise have been evicted.
    pinned: Mutex<HashSet<String>>,
    /// Keeps the temp files of concurrent imports apart.
    tmp_seq: AtomicU64,
}

impl AssetStore {
    pub fn open(dir: PathBuf) -> std::io::Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let covers = dir.join(COVERS_DIR);
        // No `covers/` dir: a store from before covers were split out, whose root
        // mixes board images with accumulated covers and nothing tells them apart.
        // Board images are re-imported from the DB by every board build, so that
        // root is purged unread, once - the dir created below is the marker.
        let legacy = !covers.exists();
        let mut exts = HashMap::new();
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with('.') && name.ends_with(".tmp") {
                    let _ = std::fs::remove_file(entry.path());
                    continue;
                }
                let Some((hash, ext)) = split_stem(&name) else {
                    continue;
                };
                if legacy {
                    let _ = std::fs::remove_file(entry.path());
                    continue;
                }
                // Indexed by name alone, so startup is O(entries) however much the
                // store weighs; the bytes are checked on first use.
                exts.insert(
                    hash.into(),
                    Entry::File {
                        ext: ext.into(),
                        verified: false,
                    },
                );
            }
        }
        // Covers are memory-only: a `covers/` dir left by an older build goes unread.
        if let Err(e) = std::fs::remove_dir_all(&covers) {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(error = %e, "could not wipe the cover cache");
            }
        }
        std::fs::create_dir_all(&covers)?;
        Ok(Self {
            dir,
            exts: Mutex::new(exts),
            url_hashes: Mutex::new(UrlCache::default()),
            pinned: Mutex::new(HashSet::new()),
            tmp_seq: AtomicU64::new(0),
        })
    }

    fn path_of(&self, hash: &str, ext: &str) -> PathBuf {
        self.dir.join(format!("{hash}.{ext}"))
    }

    fn entry(&self, hash: &str) -> Option<Entry> {
        self.exts
            .lock()
            .expect("asset store poisoned")
            .get(hash)
            .cloned()
    }

    /// Stores a board image under its sha-256 and returns the hex hash. Bytes
    /// already on disk as a checked file are left alone; an in-memory cover with
    /// the same bytes gives way to the file.
    pub fn import_bytes(&self, bytes: &[u8], ext: &str) -> std::io::Result<String> {
        let (ext, hash) = (normalize_ext(ext), hex::encode(Sha256::digest(bytes)));
        if self.disk_entry(&hash).is_none_or(|e| e != ext) {
            self.write(&self.path_of(&hash, &ext), bytes)?;
        }
        self.exts.lock().expect("asset store poisoned").insert(
            hash.clone(),
            Entry::File {
                ext,
                verified: true,
            },
        );
        Ok(hash)
    }

    /// Stores a producer cover (SMTC thumbnail, Spotify art) in memory and returns
    /// its hex hash - nothing is written to disk. Bytes already stored as a board
    /// image are served from there instead of being duplicated.
    pub fn import_cover_bytes(&self, bytes: &[u8], ext: &str) -> std::io::Result<String> {
        let (ext, hash) = (normalize_ext(ext), hex::encode(Sha256::digest(bytes)));
        if self.disk_entry(&hash).is_none() {
            self.exts.lock().expect("asset store poisoned").insert(
                hash.clone(),
                Entry::Cover {
                    ext,
                    bytes: bytes.into(),
                },
            );
        }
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
            return Some(hash);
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
        self.url_hashes
            .lock()
            .expect("asset store poisoned")
            .insert(fp, hash.clone());
        Some(hash)
    }

    pub fn get(&self, hash: &str) -> Option<Vec<u8>> {
        match self.entry(hash)? {
            Entry::Cover { bytes, .. } => Some(bytes.to_vec()),
            Entry::File { ext, verified } => self.file_bytes(hash, &ext, verified),
        }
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
        let Entry::File { ext, .. } = entry else {
            return true;
        };
        match std::fs::remove_file(self.path_of(hash, &ext)) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
            Err(e) => {
                tracing::warn!(hash, error = %e, "could not delete asset file");
                false
            }
        }
    }

    pub fn read_for_serving(&self, hash: &str, range: Option<&str>) -> std::io::Result<AssetBody> {
        let missing = || std::io::Error::new(std::io::ErrorKind::NotFound, "unknown hash");
        match self.entry(hash).ok_or_else(missing)? {
            Entry::Cover { bytes, .. } => Ok(from_memory(&bytes, range)),
            // First use of a file indexed at open: read it whole once to check the hash.
            Entry::File {
                ext,
                verified: false,
            } => self
                .file_bytes(hash, &ext, false)
                .map(|bytes| from_memory(&bytes, range))
                .ok_or_else(missing),
            Entry::File { ext, .. } => {
                let mut file = std::fs::File::open(self.path_of(hash, &ext))?;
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
        }
    }

    /// An in-memory producer cover, or `None` when `hash` is a file on disk or
    /// unknown: the HTTP handler answers covers without a blocking thread.
    pub(crate) fn read_cover(&self, hash: &str, range: Option<&str>) -> Option<AssetBody> {
        match self.entry(hash)? {
            Entry::Cover { bytes, .. } => Some(from_memory(&bytes, range)),
            Entry::File { .. } => None,
        }
    }

    pub fn content_type(&self, hash: &str) -> Option<&'static str> {
        Some(content_type(self.entry(hash)?.ext()))
    }

    /// Unique temp file + rename, no fsync: concurrent imports of the same bytes
    /// never share a temp file, and a file torn by a power loss fails its hash
    /// check on first use after the restart, so the next board build imports it
    /// again. Nothing durable depends on the write landing.
    fn write(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let seq = self.tmp_seq.fetch_add(1, Ordering::Relaxed);
        let tmp = self
            .dir
            .join(format!(".{name}.{}-{seq}.tmp", std::process::id()));
        let res = (|| {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(bytes)?;
            drop(f);
            std::fs::rename(&tmp, path)
        })();
        if res.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        res
    }

    /// Extension of the board image stored under `hash`, when its file is usable:
    /// a checked one as is, an unchecked one (indexed at open) once its bytes have
    /// been read and hashed here.
    fn disk_entry(&self, hash: &str) -> Option<String> {
        match self.entry(hash)? {
            Entry::File {
                ext,
                verified: true,
            } => Some(ext),
            Entry::File { ext, .. } => self.file_bytes(hash, &ext, false).map(|_| ext),
            Entry::Cover { .. } => None,
        }
    }

    /// Bytes of the board image `hash`.`ext`. An unchecked file (indexed at open)
    /// is hashed against its name here: a mismatch is deleted with its entry, and
    /// a failed read drops the entry too, so a later import writes it fresh.
    fn file_bytes(&self, hash: &str, ext: &str, verified: bool) -> Option<Vec<u8>> {
        let name = format!("{hash}.{ext}");
        let bytes = match std::fs::read(self.dir.join(&name)) {
            Ok(bytes) => bytes,
            Err(_) => {
                if !verified {
                    self.forget(hash, ext);
                }
                return None;
            }
        };
        if verified {
            return Some(bytes);
        }
        if hex::encode(Sha256::digest(&bytes)) != hash {
            tracing::warn!(file = %name, "asset content does not match its hash name - dropping it");
            let _ = std::fs::remove_file(self.dir.join(&name));
            self.forget(hash, ext);
            return None;
        }
        if let Some(Entry::File {
            ext: current,
            verified,
        }) = self
            .exts
            .lock()
            .expect("asset store poisoned")
            .get_mut(hash)
        {
            if *current == ext {
                *verified = true;
            }
        }
        Some(bytes)
    }

    /// Drops the unchecked entry for `hash`.`ext`; a re-imported or re-checked one is not ours to drop.
    fn forget(&self, hash: &str, ext: &str) {
        self.exts
            .lock()
            .expect("asset store poisoned")
            .retain(|h, e| {
                !(h.as_str() == hash
                    && matches!(e, Entry::File { ext: x, verified: false } if *x == ext))
            });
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

/// Cache key of a data URL: one SHA-256 pass over a possibly multi-MB string,
/// truncated - no collision risk between different URLs sharing a key.
fn url_fingerprint(url: &str) -> [u8; 16] {
    Sha256::digest(url.as_bytes())[..16].try_into().unwrap()
}

/// In-memory content as a whole body or the requested byte window of it.
fn from_memory(bytes: &[u8], range: Option<&str>) -> AssetBody {
    let total = bytes.len() as u64;
    let Some(spec) = range else {
        return AssetBody::Full(bytes.to_vec());
    };
    match parse_byte_range(spec, total) {
        Some((start, end_incl)) => AssetBody::Window {
            start,
            end_incl,
            total,
            bytes: bytes[start as usize..=end_incl as usize].to_vec(),
        },
        None => AssetBody::Unsatisfiable(total),
    }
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

    fn sha(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    fn full(bytes: &[u8]) -> AssetBody {
        AssetBody::Full(bytes.to_vec())
    }

    fn window(start: u64, end_incl: u64, total: u64, bytes: &[u8]) -> AssetBody {
        AssetBody::Window {
            start,
            end_incl,
            total,
            bytes: bytes.to_vec(),
        }
    }

    fn cover_files(dir: &Path) -> usize {
        std::fs::read_dir(dir.join(COVERS_DIR))
            .map(|d| d.count())
            .unwrap_or(0)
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
            .entries
            .contains_key(&url_fingerprint("data:image/tiff;base64,Zm9v")));
        let before = store.url_hashes.lock().unwrap().entries.len();
        assert_eq!(store.import_data_url(&u1).unwrap(), uh);
        assert_eq!(store.url_hashes.lock().unwrap().entries.len(), before);

        // The same bytes as a cover and as a board image are one asset, whichever came first.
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
            full(b"0123456789")
        );
        assert_eq!(
            store.read_for_serving(&cover, Some("bytes=2-4")).unwrap(),
            window(2, 4, 10, b"234")
        );
        assert_eq!(cover_files(dir.path()), 0);
        // A stray cover file from an older build is wiped at the next open.
        let stray = dir
            .path()
            .join(COVERS_DIR)
            .join(format!("{}.jpg", "a".repeat(64)));
        std::fs::write(&stray, b"bad").unwrap();
        drop(store);

        let reopened = AssetStore::open(dir.path().to_path_buf()).unwrap();
        assert!(reopened.get(&h).as_deref() == Some(b"hello".as_slice()));
        // The pinned board images survived the restart, the cover did not.
        assert!(
            reopened.get(&cover).is_none()
                && reopened.content_type(&cover).is_none()
                && !stray.exists()
        );
        assert_eq!(cover_files(dir.path()), 0);
        assert!(reopened.read_for_serving(&cover, None).is_err());
        assert_eq!(
            reopened.import_cover_bytes(b"0123456789", "png").unwrap(),
            cover
        );
        assert!(!dir
            .path()
            .join(COVERS_DIR)
            .join(format!("{cover}.png"))
            .exists());
        assert_eq!(
            reopened.get(&cover).as_deref(),
            Some(b"0123456789".as_slice())
        );

        let take = reopened.import_cover_bytes(b"same-bytes", "jpg").unwrap();
        assert_eq!(reopened.import_bytes(b"same-bytes", "jpg").unwrap(), take);
        assert!(!dir
            .path()
            .join(COVERS_DIR)
            .join(format!("{take}.jpg"))
            .exists());
        assert!(dir.path().join(format!("{take}.jpg")).exists());
        assert_eq!(
            reopened.get(&take).as_deref(),
            Some(b"same-bytes".as_slice())
        );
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

    #[test]
    fn open_indexes_unread_and_heals_lazily() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(COVERS_DIR)).unwrap();
        let (good, torn) = (sha(b"good"), sha(b"torn-bytes"));
        let (p_good, p_torn) = (
            dir.path().join(format!("{good}.png")),
            dir.path().join(format!("{torn}.png")),
        );
        std::fs::write(&p_good, b"good").unwrap();
        std::fs::write(&p_torn, b"tor").unwrap(); // torn by a power loss mid-write
        let stale = dir.path().join(format!(".{good}.png.1-1.tmp"));
        std::fs::write(&stale, b"crashed import").unwrap();

        // open indexes by name alone: nothing has been read, hashed or deleted yet
        let store = AssetStore::open(dir.path().to_path_buf()).unwrap();
        assert!(p_torn.exists() && store.content_type(&torn) == Some("image/png"));
        assert!(!stale.exists());

        // first use through a Range request checks the whole file, then serves the window
        assert_eq!(
            store.read_for_serving(&good, Some("bytes=1-2")).unwrap(),
            window(1, 2, 4, b"oo")
        );
        assert_eq!(store.read_for_serving(&good, None).unwrap(), full(b"good"));
        assert_eq!(
            store.read_for_serving(&good, Some("bytes=9-")).unwrap(),
            AssetBody::Unsatisfiable(4)
        );
        // a torn file fails that check: file and entry go, the client gets a 404
        let err = store
            .read_for_serving(&torn, Some("bytes=0-1"))
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        assert!(!p_torn.exists() && store.content_type(&torn).is_none());
        assert!(store.get(&torn).is_none() && !store.remove(&torn));
        // and the next board build imports the honest bytes
        assert_eq!(store.import_bytes(b"torn-bytes", "png").unwrap(), torn);
        assert_eq!(
            store.read_for_serving(&torn, Some("bytes=5-8")).unwrap(),
            window(5, 8, 10, b"byte")
        );

        // a board build reaching an unchecked-but-intact file checks it without rewriting
        let before = std::fs::metadata(&p_good).unwrap().modified().unwrap();
        assert_eq!(store.import_bytes(b"good", "png").unwrap(), good);
        assert_eq!(
            std::fs::metadata(&p_good).unwrap().modified().unwrap(),
            before
        );
    }

    #[test]
    fn covers_live_in_memory_and_promote_to_disk() {
        let dir = tempfile::tempdir().unwrap();
        // covers left on disk by an older build: wiped unread at open
        std::fs::create_dir_all(dir.path().join(COVERS_DIR)).unwrap();
        std::fs::write(dir.path().join(COVERS_DIR).join("old.jpg"), b"old").unwrap();
        let store = AssetStore::open(dir.path().to_path_buf()).unwrap();
        assert_eq!(cover_files(dir.path()), 0);

        let cover = store.import_cover_bytes(b"0123456789", "PNG").unwrap();
        assert_eq!(cover, sha(b"0123456789"));
        assert!(!dir.path().join(format!("{cover}.png")).exists());
        assert_eq!(cover_files(dir.path()), 0);
        assert_eq!(
            (store.content_type(&cover), store.get(&cover).as_deref()),
            (Some("image/png"), Some(b"0123456789".as_slice()))
        );
        for (spec, want) in [
            (None, full(b"0123456789")),
            (Some("bytes=2-4"), window(2, 4, 10, b"234")),
            (Some("bytes=-3"), window(7, 9, 10, b"789")),
            (Some("bytes=8-99"), window(8, 9, 10, b"89")),
            (Some("bytes=10-"), AssetBody::Unsatisfiable(10)),
            (Some("bytes=0-1,3-4"), AssetBody::Unsatisfiable(10)),
        ] {
            assert_eq!(
                store.read_for_serving(&cover, spec).unwrap(),
                want,
                "{spec:?}"
            );
            assert_eq!(store.read_cover(&cover, spec), Some(want), "{spec:?}");
        }
        assert_eq!(store.read_cover(&"0".repeat(64), None), None);

        // The same bytes as a board image: written once, the in-memory copy is gone.
        assert_eq!(store.import_bytes(b"0123456789", "png").unwrap(), cover);
        assert!(dir.path().join(format!("{cover}.png")).exists());
        assert!(store.read_cover(&cover, None).is_none());
        assert_eq!(
            store.read_for_serving(&cover, Some("bytes=2-4")).unwrap(),
            window(2, 4, 10, b"234")
        );
        // ...and a cover import of those bytes reuses the file instead of copying it.
        assert_eq!(
            store.import_cover_bytes(b"0123456789", "jpg").unwrap(),
            cover
        );
        assert!(
            store.read_cover(&cover, None).is_none()
                && store.content_type(&cover) == Some("image/png")
        );

        // A cover that stays a cover is evictable and leaves nothing behind.
        let gone = store.import_cover_bytes(b"gone", "jpg").unwrap();
        assert_eq!(store.read_cover(&gone, None), Some(full(b"gone")));
        assert!(store.remove(&gone) && store.read_cover(&gone, None).is_none());
        assert_eq!(cover_files(dir.path()), 0);

        drop(store);
        let reopened = AssetStore::open(dir.path().to_path_buf()).unwrap();
        assert!(reopened.get(&gone).is_none() && reopened.read_cover(&gone, None).is_none());
        assert_eq!(
            reopened
                .read_for_serving(&cover, Some("bytes=2-4"))
                .unwrap(),
            window(2, 4, 10, b"234")
        );
    }

    #[test]
    fn url_cache_evicts_the_oldest_entry_and_keeps_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let store = AssetStore::open(dir.path().to_path_buf()).unwrap();
        let url = |i: usize| data_url("image/png", format!("img-{i}").as_bytes());
        let cached = |i: usize| {
            store
                .url_hashes
                .lock()
                .unwrap()
                .entries
                .contains_key(&url_fingerprint(&url(i)))
        };
        assert_ne!(url_fingerprint(&url(0)), url_fingerprint(&url(1)));
        for i in 0..URL_CACHE_CAP {
            assert_eq!(
                store.import_data_url(&url(i)).unwrap(),
                sha(format!("img-{i}").as_bytes())
            );
        }
        assert_eq!(
            store.url_hashes.lock().unwrap().entries.len(),
            URL_CACHE_CAP
        );
        // A hit refreshes its entry; the next import past the cap evicts only the least recently used one.
        assert_eq!(store.import_data_url(&url(1)).unwrap(), sha(b"img-1"));
        assert_eq!(
            store.import_data_url(&url(URL_CACHE_CAP)).unwrap(),
            sha(format!("img-{URL_CACHE_CAP}").as_bytes())
        );
        assert_eq!(
            store.url_hashes.lock().unwrap().entries.len(),
            URL_CACHE_CAP
        );
        assert!(
            !cached(0)
                && cached(1)
                && cached(2)
                && cached(URL_CACHE_CAP - 1)
                && cached(URL_CACHE_CAP)
        );
        // Still a warm hit for everything that stayed.
        assert_eq!(store.import_data_url(&url(2)).unwrap(), sha(b"img-2"));
    }
}
