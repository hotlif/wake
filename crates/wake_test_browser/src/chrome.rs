//! Exact Chrome for Testing builds. No channel lookup or network on a cache hit.
use super::BrowserError;
use std::{
    env,
    fs::{self, File},
    io::{self, Seek},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

pub const DEFAULT_VERSION: &str = "159.0.8154.112";

fn platform() -> Result<(&'static str, &'static str), BrowserError> {
    match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => Ok(("linux64", "chrome")),
        ("macos", "x86_64") => Ok((
            "mac-x64",
            "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        )),
        ("macos", "aarch64") => Ok((
            "mac-arm64",
            "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        )),
        ("windows", "x86_64" | "aarch64") => Ok(("win64", "chrome.exe")),
        ("windows", "x86") => Ok(("win32", "chrome.exe")),
        (os, arch) => Err(BrowserError::new(format!(
            "Chrome for Testing unavailable for {os}/{arch}. Set --browser-path."
        ))),
    }
}

fn cache() -> Result<PathBuf, BrowserError> {
    let dir = |key| {
        env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(p) = dir("WAKE_BROWSER_CACHE") {
        return Ok(p);
    }
    let base = match env::consts::OS {
        "windows" => dir("LOCALAPPDATA"),
        "macos" => dir("HOME").map(|p| p.join("Library/Caches")),
        _ => dir("XDG_CACHE_HOME").or_else(|| dir("HOME").map(|p| p.join(".cache"))),
    };
    base.map(|p| p.join("wake/chrome-for-testing"))
        .ok_or_else(|| BrowserError::new("Set WAKE_BROWSER_CACHE or --browser-path"))
}

pub fn resolve(version: &str) -> Result<PathBuf, BrowserError> {
    let (platform, executable) = platform()?;
    let base = cache()?;
    let url = format!(
        "https://storage.googleapis.com/chrome-for-testing-public/{version}/{platform}/chrome-{platform}.zip"
    );
    install(&base, version, platform, executable, |file| download(&url, file))
        .map_err(|err| {
            BrowserError::new(format!(
                "Chrome for Testing {version} ({url}): {err}. Check network/cache or set --browser-path."
            )).at(base)
        })
}

fn download(url: &str, file: &mut File) -> io::Result<()> {
    #[allow(
        deprecated,
        reason = "Use the workspace ring provider on all release targets"
    )]
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    let config = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(600)))
        .max_redirects(0);
    #[cfg(test)]
    let config = if url.starts_with("http://127.0.0.1:") {
        config.proxy(None)
    } else {
        config
    };
    let mut response = config
        .build()
        .new_agent()
        .get(url)
        .call()
        .map_err(io::Error::other)?;
    if response.status() != 200 {
        return Err(io::Error::other(format!(
            "unexpected HTTP status {}",
            response.status()
        )));
    }
    io::copy(&mut response.body_mut().as_reader(), file)?;
    Ok(())
}

fn install(
    base: &Path,
    version: &str,
    platform: &str,
    executable: &str,
    download: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<PathBuf> {
    if version.split('.').count() != 4
        || !version
            .split('.')
            .all(|s| s.parse::<u32>().is_ok_and(|n| n.to_string() == s))
    {
        return Err(io::Error::other("invalid Chrome version"));
    }
    let key = format!("{version}-{platform}");
    let target = base.join(&key);
    let relative = PathBuf::from(format!("chrome-{platform}")).join(executable);
    let binary = target.join(&relative);
    if binary.is_file() {
        return Ok(binary);
    }
    fs::create_dir_all(base)?;
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(base.join(format!("{key}.lock")))?;
    lock.lock()?;
    if binary.is_file() {
        return Ok(binary);
    }
    let staging = tempfile::tempdir_in(base)?;
    let mut file = tempfile::tempfile_in(base)?;
    download(&mut file)?;
    file.rewind()?;
    let mut archive = zip::ZipArchive::new(file)?;
    archive.extract(staging.path())?;
    let path = staging.path().join(relative);
    if !path.is_file()
        || !path
            .canonicalize()?
            .starts_with(staging.path().canonicalize()?)
    {
        return Err(io::Error::other("missing Chrome executable in archive"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    }
    fs::rename(staging.path(), target)?;
    Ok(binary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    #[test]
    fn concurrent_installers_download_once() {
        use std::{
            io::{Cursor, Read},
            net::TcpListener,
            thread,
        };
        let cache = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/chrome.zip", listener.local_addr().unwrap());
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file(
            "chrome-linux64/chrome",
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated),
        )
        .unwrap();
        zip.write_all(b"chrome").unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        thread::scope(|scope| {
            scope.spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0; 4096];
                let count = stream.read(&mut buf).unwrap();
                assert!(buf[..count].starts_with(b"GET /chrome.zip "));
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.len()
                )
                .unwrap();
                stream.write_all(&bytes).unwrap();
            });
            for _ in 0..4 {
                scope.spawn(|| {
                    let binary = install(cache.path(), "1.2.3.4", "linux64", "chrome", |f| {
                        download(&url, f)
                    })
                    .unwrap();
                    assert_eq!(fs::read(binary).unwrap(), b"chrome");
                });
            }
        });
    }

    #[test]
    fn atomic_install_is_offline_on_reuse_and_retries_bad_downloads() {
        let tmp = tempfile::tempdir().unwrap();
        let resolve = |version, fetch: fn(&mut File) -> io::Result<()>| {
            install(tmp.path(), version, "linux64", "chrome", fetch)
        };
        assert!(resolve("../bad", |_| panic!()).is_err());
        assert!(resolve("1.2.3.4", |f| f.write_all(b"truncated")).is_err());
        let fetch = |f: &mut File| {
            let mut zip = zip::ZipWriter::new(f);
            zip.start_file(
                "chrome-linux64/chrome",
                zip::write::SimpleFileOptions::default(),
            )?;
            zip.write_all(b"chrome")?;
            zip.finish()?;
            Ok(())
        };
        let first = resolve("1.2.3.4", fetch).unwrap();
        assert_eq!(fs::read(&first).unwrap(), b"chrome");
        assert_eq!(first, resolve("1.2.3.4", |_| panic!()).unwrap());
        assert_ne!(first, resolve("1.2.3.5", fetch).unwrap());
    }
}
