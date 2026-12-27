//! Build-time dependency identities and immutable bytes. No resolver, filesystem,
//! execution environment or application owns the shared resource namespace.
#![forbid(unsafe_code)]

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use sha2::{Digest, Sha384};
use std::collections::BTreeMap;

#[derive(Debug, PartialEq, Eq)]
pub struct Request<'a> {
    pub name: &'a str,
    pub version: Option<&'a str>,
}

impl<'a> Request<'a> {
    pub fn parse(value: &'a str) -> Option<Self> {
        let (name, version) = match value.rsplit_once('@') {
            Some((name, version)) if !name.is_empty() => {
                semver::Version::parse(version).ok()?;
                (name, Some(version))
            }
            _ => (value, None),
        };
        let valid = |part: &str| {
            !part.is_empty()
                && !part.starts_with('.')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        };
        let package = match name.strip_prefix('@') {
            Some(scoped) => scoped
                .split_once('/')
                .is_some_and(|(scope, pkg)| valid(scope) && valid(pkg)),
            None => valid(name),
        };
        if !package {
            return None;
        }
        Some(Self { name, version })
    }
}

#[derive(Clone, Copy)]
pub enum Kind {
    JavaScript,
    Css,
    SourceMap,
}

#[derive(Default)]
pub struct DependencyCenter {
    files: BTreeMap<String, Vec<u8>>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Resource {
    pub path: String,
    pub hash: String,
    pub integrity: String,
    pub size: u64,
}

impl DependencyCenter {
    /// Compute the identity from the final bytes. The caller cannot supply a
    /// stale digest or use a package version as an alias for different bytes.
    pub fn register(&mut self, kind: Kind, bytes: Vec<u8>) -> Resource {
        let size = bytes.len() as u64;
        let (hash, integrity) = digest_bytes(&bytes);
        let extension = match kind {
            Kind::JavaScript => "mjs",
            Kind::Css => "css",
            Kind::SourceMap => "map",
        };
        let path = format!("dependencies/{hash}.{extension}");
        self.files.entry(path.clone()).or_insert(bytes);
        Resource {
            path,
            hash,
            integrity,
            size,
        }
    }

    pub fn into_files(self) -> BTreeMap<String, Vec<u8>> {
        self.files
    }
}

pub fn digest_bytes(bytes: &[u8]) -> (String, String) {
    let digest = Sha384::digest(bytes);
    let raw = digest.as_slice();
    let mut hex = String::with_capacity(raw.len() * 2);
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    for byte in raw {
        hex.push(char::from(DIGITS[usize::from(byte >> 4)]));
        hex.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    (hex, format!("sha384-{}", BASE64.encode(raw)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_coordinates_are_unambiguous() {
        assert_eq!(
            Request::parse("@acme/button@1.0.0-beta.1").unwrap().name,
            "@acme/button"
        );
        for key in ["dayjs", "@acme/button"] {
            assert_eq!(
                Request::parse(key),
                Some(Request {
                    name: key,
                    version: None
                })
            );
        }
        for key in [
            "@foo",
            "dayjs@",
            "dayjs@latest",
            "dayjs@^1.2.0",
            "../evil@1.0.0",
            "@x/y/z@1.0.0",
            "a@1.0.0@2.0.0",
        ] {
            assert!(Request::parse(key).is_none(), "{key}");
        }
    }

    #[test]
    fn identical_bytes_reuse_one_immutable_file_per_media_type() {
        let mut center = DependencyCenter::default();
        let first = center.register(Kind::JavaScript, b"one".to_vec());
        assert_eq!(first, center.register(Kind::JavaScript, b"one".to_vec()));
        let second = center.register(Kind::JavaScript, b"two".to_vec());
        assert_ne!(first.path, second.path);
        assert_ne!(first.path, center.register(Kind::Css, b"one".to_vec()).path);
        let files = center.into_files();
        assert_eq!(files.len(), 3);
        assert_eq!(files[&first.path], b"one");
    }
}
