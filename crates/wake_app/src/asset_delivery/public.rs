//! Index the final staged bytes, including Docs' original public paths.
//! A lookup needs one small table. Neither the startup bundle nor the worker
//! contains file names or a list of content versions.
use super::{LIMIT, hash, hex, version};
use crate::{OutputFile, OutputFileKind, WakeError};
use ring::digest::{Context, SHA256};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

fn eligible(path: &str) -> bool {
    if path.starts_with("assets/chunks/")
        || path.starts_with("assets/startup/")
        || path.starts_with("assets/.wake-cache/")
        || path.split('/').any(|part| part.starts_with('.'))
    {
        return false;
    }
    let Some((_, ext)) = path.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "js" | "mjs"
            | "css"
            | "json"
            | "wasm"
            | "svg"
            | "ico"
            | "png"
            | "apng"
            | "jpg"
            | "jpeg"
            | "webp"
            | "avif"
            | "gif"
            | "bmp"
            | "ttf"
            | "otf"
            | "woff"
            | "woff2"
            | "eot"
            | "pdf"
            | "txt"
            | "xml"
            | "csv"
            | "webmanifest"
            | "bin"
            | "mp4"
            | "webm"
            | "mp3"
            | "wav"
            | "ogg"
            | "m4a"
            | "flac"
            | "mov"
            | "zip"
    )
}

// Match policyTag's UTF-16 FNV-1a. This filter only rejects definite misses;
// the full 128-bit path digest in the shard decides membership.
fn tag(path: &str) -> usize {
    path.encode_utf16().fold(2166136261u32, |h, c| {
        (h ^ u32::from(c)).wrapping_mul(16777619)
    }) as usize
}

const ROW: usize = 40;

pub(crate) fn publish(
    stage: &Path,
    files: &[OutputFile],
    budget: u64,
) -> Result<(Vec<OutputFile>, usize), WakeError> {
    let mut rows = Vec::new();
    let mut tags = Vec::new();
    let mut buf = [0; 32768];
    for file in files {
        if file.bytes as u64 > budget || !eligible(&file.path) {
            continue;
        }
        let path = stage.join(&file.path);
        let io = |e: std::io::Error| WakeError::new("WAKE_IO", e.to_string()).at(&path);
        let mut src = fs::File::open(&path).map_err(io)?;
        let mut digest = Context::new(&SHA256);
        loop {
            let n = src.read(&mut buf).map_err(io)?;
            if n == 0 {
                break;
            }
            digest.update(&buf[..n]);
        }
        let mut row = [0u8; ROW];
        row[..16].copy_from_slice(&hash(file.path.as_bytes()));
        row[16..32].copy_from_slice(&digest.finish().as_ref()[..16]);
        row[32..].copy_from_slice(&(file.bytes as u64).to_le_bytes());
        rows.push(row);
        tags.push(tag(&file.path));
    }
    if rows.is_empty() {
        return Ok((Vec::new(), 0));
    }
    rows.sort_unstable();
    let mut filter = vec![0u8; tags.len().next_power_of_two().clamp(8, 8192)];
    for tag in tags {
        let byte = (tag >> 3) % filter.len();
        filter[byte] |= 1 << (tag & 7);
    }
    let mut tables = Vec::new();
    let mut routes = Vec::new();
    for chunk in rows.chunks(LIMIT / ROW) {
        let bytes = chunk.as_flattened();
        let digest = version(bytes);
        let name = format!("assets/chunks/public/{digest}.bin");
        let path = stage.join(&name);
        let io = |e: std::io::Error| WakeError::new("WAKE_IO", e.to_string()).at(&path);
        fs::create_dir_all(path.parent().unwrap()).map_err(io)?;
        fs::File::create_new(&path)
            .and_then(|mut f| f.write_all(bytes))
            .map_err(io)?;
        tables.push(OutputFile {
            path: name,
            kind: OutputFileKind::Asset,
            bytes: bytes.len(),
        });
        routes.push((hex(&chunk.last().unwrap()[..16]), digest));
    }
    let code = format!(
        "\nconst publicFilter = \"{}\";\nconst publicRoutes = {};\n{}",
        hex(&filter),
        serde_json::to_string(&routes).unwrap(),
        include_str!("public.js")
    );
    let worker = stage.join("wake-sw.js");
    fs::OpenOptions::new()
        .append(true)
        .open(&worker)
        .and_then(|mut f| f.write_all(code.as_bytes()))
        .map_err(|e| WakeError::new("WAKE_IO", e.to_string()).at(&worker))?;
    Ok((tables, code.len()))
}
