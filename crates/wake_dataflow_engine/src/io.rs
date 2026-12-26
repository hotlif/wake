//! Portable filesystem adapters. Blocking syscalls run on dedicated lanes.
//! A timed out in-flight operation may still modify the filesystem.
use crate::{Resource, Task};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub struct ReadFile;
impl Task for ReadFile {
    type Input = PathBuf;
    type Output = Vec<u8>;
    type Error = io::Error;
    const RESOURCE: Resource = Resource::Read;
    fn execute(&self, path: PathBuf) -> io::Result<Vec<u8>> {
        fs::read(path)
    }
}

/// A deterministic listing for a stable directory snapshot.
pub struct ReadDirectory;
impl Task for ReadDirectory {
    type Input = PathBuf;
    type Output = Vec<PathBuf>;
    type Error = io::Error;
    const RESOURCE: Resource = Resource::Read;
    fn execute(&self, path: PathBuf) -> io::Result<Self::Output> {
        let mut entries = fs::read_dir(path)?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<io::Result<Vec<_>>>()?;
        entries.sort_unstable();
        Ok(entries)
    }
}

pub struct ReadMetadata;
impl Task for ReadMetadata {
    type Input = PathBuf;
    type Output = fs::Metadata;
    type Error = io::Error;
    const RESOURCE: Resource = Resource::Read;
    fn execute(&self, path: PathBuf) -> io::Result<fs::Metadata> {
        fs::metadata(path)
    }
}

pub struct CreateDirectory;
impl Task for CreateDirectory {
    type Input = PathBuf;
    type Output = PathBuf;
    type Error = io::Error;
    const RESOURCE: Resource = Resource::Write;
    fn execute(&self, path: PathBuf) -> io::Result<PathBuf> {
        fs::create_dir_all(&path)?;
        Ok(path)
    }
}

#[derive(Clone, Debug)]
pub struct WriteRequest {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
}

/// Publish a complete file in an existing directory. Never replace an
/// existing destination. Versioned replacement is a caller-level decision.
pub struct WriteFile;
impl Task for WriteFile {
    type Input = WriteRequest;
    type Output = PathBuf;
    type Error = io::Error;
    const RESOURCE: Resource = Resource::Write;
    fn execute(&self, request: WriteRequest) -> io::Result<PathBuf> {
        let parent = request
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(&request.bytes)?;
        temp.flush()?;
        temp.persist_noclobber(&request.path).map_err(|e| e.error)?;
        Ok(request.path)
    }
}

pub(crate) mod service;
impl crate::task::private::Sealed for WriteRequest {}
impl crate::Frozen for WriteRequest {}
impl crate::task::private::Sealed for fs::Metadata {}
impl crate::Frozen for fs::Metadata {}
