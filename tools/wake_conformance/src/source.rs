use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    repository: String,
    pub revision: String,
    sha256: String,
    paths: Vec<String>,
}

impl Source {
    pub fn extract(&self, cache: &Path, dest: &Path, offline: bool) {
        let rev = &self.revision;
        assert!(rev.len() == 40 && rev.bytes().all(|c| c.is_ascii_hexdigit()));
        let archive = cache.join(format!("{rev}.tar.gz"));
        let verify = |path: &Path| {
            let hash = Sha256::new().chain_update(fs::read(path).expect("read suite archive"));
            assert_eq!(
                crate::hex(hash),
                self.sha256,
                "checksum mismatch for {path:?}"
            );
        };
        if archive.exists() {
            verify(&archive);
        } else {
            assert!(!offline, "missing offline archive {archive:?}");
            let tmp = dest.join("download");
            let url = format!(
                "https://codeload.github.com/{}/tar.gz/{rev}",
                self.repository
            );
            assert!(
                Command::new("curl")
                    .args(["-fsSL", "--retry", "2", "--max-time", "180", "-o"])
                    .arg(&tmp)
                    .arg(url)
                    .status()
                    .expect("run curl")
                    .success()
            );
            verify(&tmp);
            fs::rename(tmp, &archive).unwrap();
        }
        let repo = self.repository.split('/').next_back().unwrap();
        assert!(
            Command::new("tar")
                .arg("-xzf")
                .arg(archive)
                .arg("-C")
                .arg(dest)
                .args(["--strip-components=1", "--"])
                .args(self.paths.iter().map(|p| format!("{repo}-{rev}/{p}")))
                .status()
                .expect("run tar")
                .success(),
            "extract {}",
            self.repository
        );
    }
}
