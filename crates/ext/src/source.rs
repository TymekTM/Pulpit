//! Extension package sources: plain directories or `.asar` archives extracted into a
//! persistent user-profile cache (falling back to a private temp dir on cache errors).

use std::fs;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::asar::AsarArchive;

const EXT_TEMP_PREFIX: &str = "pulpit-ext-";
const STAMP_FILE: &str = ".pulpit-extract-stamp";

#[derive(Error, Debug)]
pub enum SourceError {
    #[error("asar error: {0}")]
    Asar(#[from] crate::asar::AsarError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub struct PackageSource {
    pub package: String,
    pub root: PathBuf,
    keep: SourceKeep,
}

#[derive(Default)]
pub struct SourceKeep {
    _asar: Option<AsarArchive>,
    _tmp: Option<tempfile::TempDir>,
}

impl PackageSource {
    pub fn open(path: &Path, package: String) -> Result<Self, SourceError> {
        let root = dirs::cache_dir().map(|d| d.join("pulpit/ext-extract"));
        Self::open_with_cache_root(path, package, root.as_deref())
    }

    pub fn open_with_cache_root(
        path: &Path,
        package: String,
        cache_root: Option<&Path>,
    ) -> Result<Self, SourceError> {
        if path.is_dir() {
            return Ok(Self {
                package,
                root: path.to_path_buf(),
                keep: SourceKeep::default(),
            });
        }
        let mut opened_asar = None;
        if let Some((root, sig)) = cache_root.zip(extraction_signature(path)) {
            if let Some(dir) = cached_extraction(root, &package, sig) {
                tracing::debug!(package = %package, dir = %dir.display(), "asar reused from cache");
                return Ok(Self {
                    package,
                    root: dir,
                    keep: SourceKeep::default(),
                });
            }
            let arch = AsarArchive::open(path)?;
            if let Ok(dir) = extract_into_cache(&arch, root, &package, sig) {
                tracing::info!(package = %package, dir = %dir.display(), "asar extracted to cache");
                return Ok(Self {
                    package,
                    root: dir,
                    keep: SourceKeep::default(),
                });
            }
            opened_asar = Some(arch);
        }
        let arch = match opened_asar {
            Some(a) => a,
            None => AsarArchive::open(path)?,
        };
        let tmp = tempfile::Builder::new().prefix(EXT_TEMP_PREFIX).tempdir()?;
        extract_asar(&arch, tmp.path())?;
        Ok(Self {
            package,
            root: tmp.path().to_path_buf(),
            keep: SourceKeep {
                _asar: Some(arch),
                _tmp: Some(tmp),
            },
        })
    }

    pub fn into_root(self) -> (PathBuf, SourceKeep) {
        (self.root, self.keep)
    }
}

fn extraction_signature(path: &Path) -> Option<u64> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos() as u64;
    let mut x = (meta.len().wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ mtime)
        .wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    Some(x ^ (x >> 31))
}

fn safe_dir_name(package: &str) -> String {
    let cleaned: String = package
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.trim_matches(['.', '-']).is_empty() {
        "pkg".into()
    } else {
        cleaned
    }
}

fn cache_dir_for(root: &Path, package: &str, sig: u64) -> PathBuf {
    root.join(format!("{}-{sig:016x}", safe_dir_name(package)))
}

fn cached_extraction(root: &Path, package: &str, sig: u64) -> Option<PathBuf> {
    let dir = cache_dir_for(root, package, sig);
    let stamp = fs::read_to_string(dir.join(STAMP_FILE)).ok()?;
    (stamp.trim() == format!("{sig:016x}")).then_some(dir)
}

fn extract_into_cache(
    arch: &AsarArchive,
    root: &Path,
    package: &str,
    sig: u64,
) -> Result<PathBuf, SourceError> {
    fs::create_dir_all(root)?;
    let final_dir = cache_dir_for(root, package, sig);
    cleanup_stale_entries(root, package, sig);
    let staging = tempfile::Builder::new()
        .prefix(&format!(".{}-", safe_dir_name(package)))
        .tempdir_in(root)?;
    extract_asar(arch, staging.path())?;
    fs::write(staging.path().join(STAMP_FILE), format!("{sig:016x}"))?;
    let staged = staging.keep();
    match fs::rename(&staged, &final_dir) {
        Ok(()) => Ok(final_dir),
        Err(_) => {
            let _ = fs::remove_dir_all(&staged);
            cached_extraction(root, package, sig).ok_or_else(|| {
                SourceError::Io(std::io::Error::other("cache promotion lost the race"))
            })
        }
    }
}

fn cleanup_stale_entries(root: &Path, package: &str, sig: u64) {
    let prefix = format!("{}-", safe_dir_name(package));
    let cur = format!("{sig:016x}");
    let Ok(list) = fs::read_dir(root) else {
        return;
    };
    for entry in list.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with(&prefix) || name.len() != prefix.len() + 16 {
            continue;
        }
        let entry_sig = &name[prefix.len()..];
        if entry_sig.eq_ignore_ascii_case(&cur) {
            continue;
        }
        if fs::read_to_string(entry.path().join(STAMP_FILE))
            .is_ok_and(|s| s.trim().eq_ignore_ascii_case(entry_sig))
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn extract_asar(arch: &AsarArchive, target: &Path) -> Result<(), SourceError> {
    fs::create_dir_all(target)?;
    for rel in arch.file_list() {
        let dest = target.join(&rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dest, arch.read(&rel)?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn single_file_asar(body: &[u8]) -> Vec<u8> {
        let json = format!(
            r#"{{"files":{{"index.js":{{"size":{},"offset":"0"}}}}}}"#,
            body.len()
        );
        let jb = json.as_bytes();
        let pad = (4 - (jb.len() % 4)) % 4;
        let mut out = Vec::new();
        for w in [4u32, (8 + jb.len() + pad) as u32, 4, jb.len() as u32] {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out.extend_from_slice(jb);
        out.extend(std::iter::repeat_n(0, pad));
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn cache_reuse_invalidation_fallback_sanitization_and_dir() {
        let (dir, cache) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let asar = dir.path().join("pkg.asar");
        fs::write(&asar, single_file_asar(b"hello world")).unwrap();

        let s1 =
            PackageSource::open_with_cache_root(&asar, "pkg".into(), Some(cache.path())).unwrap();
        assert!(!s1
            .root
            .starts_with(std::env::temp_dir().join("pulpit-extensions")));
        assert_eq!(
            fs::read_to_string(s1.root.join("index.js")).unwrap(),
            "hello world"
        );
        let root1 = s1.root.clone();
        drop(s1);

        // Cache hit keeps marker
        fs::write(root1.join("marker.txt"), "kept").unwrap();
        let s2 =
            PackageSource::open_with_cache_root(&asar, "pkg".into(), Some(cache.path())).unwrap();
        assert_eq!(s2.root, root1);
        assert_eq!(
            fs::read_to_string(s2.root.join("marker.txt")).unwrap(),
            "kept"
        );
        drop(s2);

        // Signature change extracts fresh and cleans stale entry
        fs::write(&asar, single_file_asar(b"version")).unwrap();
        let t =
            fs::metadata(&asar).unwrap().modified().unwrap() + std::time::Duration::from_secs(1);
        let _ = fs::File::options()
            .write(true)
            .open(&asar)
            .unwrap()
            .set_modified(t);
        let s3 =
            PackageSource::open_with_cache_root(&asar, "pkg".into(), Some(cache.path())).unwrap();
        assert!(s3.root != root1 && !root1.exists());
        assert_eq!(
            fs::read_to_string(s3.root.join("index.js")).unwrap(),
            "version"
        );

        // Hostile name stays inside cache root
        let evil =
            PackageSource::open_with_cache_root(&asar, "..\\..\\evil".into(), Some(cache.path()))
                .unwrap();
        assert!(evil.root.starts_with(cache.path()));

        // Unusable cache falls back to disposable temp dir
        let blocker = dir.path().join("not-a-dir");
        fs::write(&blocker, b"x").unwrap();
        let fb =
            PackageSource::open_with_cache_root(&asar, "pkg".into(), Some(&blocker.join("ext")))
                .unwrap();
        assert!(!fb.root.starts_with(&blocker));
        let (fb_root, keep) = fb.into_root();
        drop(keep);
        assert!(!fb_root.exists());

        // Directory package keeps real path
        fs::create_dir_all(dir.path().join("pkgdir")).unwrap();
        let (dr, _) =
            PackageSource::open_with_cache_root(&dir.path().join("pkgdir"), "pkg".into(), None)
                .unwrap()
                .into_root();
        assert_eq!(dr, dir.path().join("pkgdir"));
    }
}
