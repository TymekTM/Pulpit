//! Minimal read-only Electron ASAR archive reader.

use std::collections::HashMap;
use std::path::Path;

use thiserror::Error;

#[derive(Error, Debug)]
pub enum AsarError {
    #[error("not a valid asar archive: {0}")]
    Invalid(&'static str),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("file not found in archive: {0}")]
    NotFound(String),
}

#[derive(Debug)]
pub struct AsarArchive {
    bytes: Vec<u8>,
    content_offset: usize,
    files: HashMap<String, (u64, u64)>,
}

fn norm(rel: &str) -> String {
    rel.trim_start_matches(['/', '\\']).replace('\\', "/")
}

impl AsarArchive {
    pub fn open(path: &Path) -> Result<Self, AsarError> {
        Self::from_bytes(std::fs::read(path)?)
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, AsarError> {
        if bytes.len() < 16 {
            return Err(AsarError::Invalid("too small"));
        }
        let u32_at = |o| {
            bytes
                .get(o..o + 4)
                .map(|s| u32::from_le_bytes(s.try_into().unwrap()))
                .ok_or(AsarError::Invalid("truncated"))
        };
        if u32_at(0)? != 4 {
            return Err(AsarError::Invalid("bad pickle magic"));
        }
        let (header_size, json_len) = (u32_at(4)? as usize, u32_at(12)? as usize);
        if 16 + json_len > bytes.len() {
            return Err(AsarError::Invalid("header out of bounds"));
        }
        let header: serde_json::Value =
            serde_json::from_str(&String::from_utf8_lossy(&bytes[16..16 + json_len]))
                .map_err(|_| AsarError::Invalid("header json"))?;
        let content_offset = 8usize
            .checked_add(header_size)
            .ok_or(AsarError::Invalid("header out of bounds"))?;
        let mut files = HashMap::new();
        collect_files(header.get("files"), "", &mut files)?;
        Ok(Self {
            bytes,
            content_offset,
            files,
        })
    }

    pub fn read(&self, rel: &str) -> Result<Vec<u8>, AsarError> {
        let key = norm(rel);
        let (off, size) = self
            .files
            .get(&key)
            .copied()
            .ok_or(AsarError::NotFound(key))?;
        let start = usize::try_from(off)
            .ok()
            .and_then(|o| o.checked_add(self.content_offset))
            .ok_or(AsarError::Invalid("content out of bounds"))?;
        let end = usize::try_from(size)
            .ok()
            .and_then(|s| start.checked_add(s))
            .filter(|&e| e <= self.bytes.len())
            .ok_or(AsarError::Invalid("content out of bounds"))?;
        Ok(self.bytes[start..end].to_vec())
    }

    pub fn exists(&self, rel: &str) -> bool {
        self.files.contains_key(&norm(rel))
    }

    pub fn file_list(&self) -> Vec<String> {
        let mut list: Vec<_> = self.files.keys().cloned().collect();
        list.sort();
        list
    }
}

fn is_unsafe_component(name: &str) -> bool {
    name.is_empty()
        || matches!(name, "." | "..")
        || name.contains(['/', '\\', ':'])
        || name.bytes().any(|b| b < 0x20)
}

fn collect_files(
    node: Option<&serde_json::Value>,
    prefix: &str,
    out: &mut HashMap<String, (u64, u64)>,
) -> Result<(), AsarError> {
    let Some(map) = node.and_then(|v| v.as_object()) else {
        return Ok(());
    };
    for (name, val) in map {
        if is_unsafe_component(name) {
            return Err(AsarError::Invalid("unsafe entry name in header"));
        }
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if let Some(sub) = val.get("files") {
            collect_files(Some(sub), &path, out)?;
        } else if let (Some(off), Some(sz)) = (
            val.get("offset").and_then(|v| v.as_str()),
            val.get("size").and_then(|v| v.as_u64()),
        ) {
            out.insert(path, (off.parse().unwrap_or(0), sz));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn pack(json: &str, payload: &[u8]) -> Vec<u8> {
        let jb = json.as_bytes();
        let pad = (4 - (jb.len() % 4)) % 4;
        let hdr = (8 + jb.len() + pad) as u32;
        let mut out = Vec::new();
        for w in [4u32, hdr, 4, jb.len() as u32] {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out.extend_from_slice(jb);
        out.extend(std::iter::repeat_n(0, pad));
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn read_traversal_and_overflow_checks() {
        let json = r#"{"files":{"index.js":{"size":11,"offset":"0"},"lib":{"files":{"a.js":{"size":5,"offset":"11"}}}}}"#;
        let arch = AsarArchive::from_bytes(pack(json, b"hello worldchunk")).unwrap();
        assert_eq!(arch.read("index.js").unwrap(), b"hello world");
        assert_eq!(arch.read("lib/a.js").unwrap(), b"chunk");
        assert!(arch.exists("lib/a.js") && !arch.exists("nope.js"));
        assert!(matches!(arch.read("nope.js"), Err(AsarError::NotFound(_))));

        for evil in [
            r#"{"files":{"../evil.js":{"size":5,"offset":"0"}}}"#,
            r#"{"files":{"..\\evil.js":{"size":5,"offset":"0"}}}"#,
            r#"{"files":{"C:\\evil.js":{"size":5,"offset":"0"}}}"#,
            r#"{"files":{"a/../../evil.js":{"size":5,"offset":"0"}}}"#,
            r#"{"files":{"nested":{"files":{"..\\up.js":{"size":5,"offset":"0"}}}}}"#,
        ] {
            assert!(matches!(
                AsarArchive::from_bytes(pack(evil, b"bytes")),
                Err(AsarError::Invalid(_))
            ));
        }
        for ov in [
            r#"{"files":{"index.js":{"size":18446744073709551615,"offset":"0"}}}"#,
            r#"{"files":{"index.js":{"size":4,"offset":"18446744073709551615"}}}"#,
        ] {
            let a = AsarArchive::from_bytes(pack(ov, b"bytes")).unwrap();
            assert!(matches!(a.read("index.js"), Err(AsarError::Invalid(_))));
        }
    }
}
