//! File access, confined to the automation roots (craft-contrib RFC-0015) when they are given.
//!
//! The path checks are those of `craft_mcp::roots`. On top of them, only regular files are used
//! and hard-linked ones are refused. A path is checked and then opened, so the confinement holds
//! against the client's arguments, not against another program changing folders meanwhile.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use atlascraft_core::{Document, ProjectError};
use craft_mcp::roots::{Access, AccessError, Roots};

/// Largest project file that is read.
pub const MAX_PROJECT_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error(transparent)]
    Access(#[from] AccessError),
    #[error("{0} is not a regular file")]
    NotAFile(PathBuf),
    #[error("{0} has more than one hard link, so it may reach outside the roots")]
    HardLink(PathBuf),
    #[error("{0}: project files must end in .atlas")]
    Extension(PathBuf),
    #[error("{0} is too large")]
    TooLarge(PathBuf),
    #[error("cannot access {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path}: {source}")]
    Project { path: PathBuf, source: ProjectError },
    #[error("{0} is not empty; choose another folder or allow overwriting")]
    NotEmpty(PathBuf),
    #[error("no path was given and the map has none yet")]
    NoPath,
}

#[derive(Clone, Debug)]
pub struct Files {
    roots: Option<Roots>,
}

impl Files {
    /// Access to any file, for a person's own command line.
    pub fn unconfined() -> Self {
        Self { roots: None }
    }

    /// Access to the roots only. Both kinds are required; write roots can also be read.
    pub fn confined(read: &[PathBuf], write: &[PathBuf]) -> Result<Self, FileError> {
        Roots::required(read, write)?;
        let readable: Vec<PathBuf> = read.iter().chain(write).cloned().collect();
        Ok(Self {
            roots: Some(Roots::required(&readable, write)?),
        })
    }

    /// The roots in words, for the agent.
    pub fn describe(&self) -> String {
        self.roots.as_ref().map_or_else(
            || "unrestricted file access".to_owned(),
            |roots| roots.describe(),
        )
    }

    /// The real path behind `path`, if it may be used. Relative paths start at the first write
    /// root when confined.
    fn resolve(&self, path: &Path, access: Access) -> Result<PathBuf, FileError> {
        let Some(roots) = &self.roots else {
            return Ok(path.to_path_buf());
        };
        let path = match roots.write().first() {
            Some(base) if path.is_relative() && !path.as_os_str().is_empty() => base.join(path),
            _ => path.to_path_buf(),
        };
        Ok(roots.check(&path, access)?)
    }

    /// The real path of a file that may be read.
    pub(crate) fn readable(&self, path: &Path) -> Result<PathBuf, FileError> {
        self.resolve(path, Access::Read)
    }

    /// Whether both paths lead to the same writable file.
    pub(crate) fn same_target(&self, a: &Path, b: &Path) -> bool {
        match (
            self.resolve(a, Access::Write),
            self.resolve(b, Access::Write),
        ) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        }
    }

    /// Whether something is at `path`, which must be writable.
    pub fn exists(&self, path: &Path) -> Result<bool, FileError> {
        let path = self.resolve(path, Access::Write)?;
        path.try_exists()
            .map_err(|source| FileError::Io { path, source })
    }

    /// The real path of a folder an export may be written into. A folder with something in it is
    /// refused unless `overwrite` is set.
    pub fn export_folder(&self, path: &Path, overwrite: bool) -> Result<PathBuf, FileError> {
        let path = self.resolve(path, Access::Write)?;
        match std::fs::read_dir(&path) {
            Ok(mut entries) => match !overwrite && entries.next().is_some() {
                true => Err(FileError::NotEmpty(path)),
                false => Ok(path),
            },
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(path),
            Err(source) => Err(FileError::Io { path, source }),
        }
    }

    /// Writes one file of an export, creating its folders. Every path is checked on its own, so a
    /// link inside the export folder cannot lead outside the roots.
    pub fn write(&self, path: &Path, bytes: &[u8]) -> Result<(), FileError> {
        let path = self.resolve(path, Access::Write)?;
        let io = |source| FileError::Io {
            path: path.clone(),
            source,
        };
        match std::fs::metadata(&path) {
            Ok(found) if !found.is_file() => return Err(FileError::NotAFile(path)),
            Ok(found) => self.refuse_hard_link(&found, &path)?,
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => return Err(io(source)),
        }
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        craft_atomic::atomic_write(&path, bytes).map_err(io)
    }

    /// The contents of a file of at most `limit` bytes.
    pub fn read(&self, path: &Path, limit: u64) -> Result<Vec<u8>, FileError> {
        let path = self.resolve(path, Access::Read)?;
        let io = |source| FileError::Io {
            path: path.clone(),
            source,
        };
        // Checked before opening, because opening a pipe would wait for a writer.
        if !std::fs::metadata(&path).map_err(io)?.is_file() {
            return Err(FileError::NotAFile(path));
        }
        let file = std::fs::File::open(&path).map_err(io)?;
        let metadata = file.metadata().map_err(io)?;
        self.refuse_hard_link(&metadata, &path)?;
        if metadata.len() > limit {
            return Err(FileError::TooLarge(path));
        }
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        file.take(limit + 1).read_to_end(&mut bytes).map_err(io)?;
        if bytes.len() as u64 > limit {
            return Err(FileError::TooLarge(path));
        }
        Ok(bytes)
    }

    pub fn load(&self, path: &Path) -> Result<Document, FileError> {
        let bytes = self.read(path, MAX_PROJECT_BYTES)?;
        Document::from_bytes(&bytes).map_err(|source| FileError::Project {
            path: path.to_path_buf(),
            source,
        })
    }

    /// Saves a project and returns the path written.
    pub fn save(&self, document: &Document, path: &Path) -> Result<PathBuf, FileError> {
        let path = self.resolve(path, Access::Write)?;
        if path.extension().is_none_or(|e| e != "atlas") {
            return Err(FileError::Extension(path));
        }
        match std::fs::metadata(&path) {
            Ok(found) if !found.is_file() => return Err(FileError::NotAFile(path)),
            Ok(found) => self.refuse_hard_link(&found, &path)?,
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => return Err(FileError::Io { path, source }),
        }
        match document.save(&path) {
            Ok(()) => Ok(path),
            Err(source) => Err(FileError::Project { path, source }),
        }
    }

    #[cfg(unix)]
    fn refuse_hard_link(&self, found: &std::fs::Metadata, path: &Path) -> Result<(), FileError> {
        use std::os::unix::fs::MetadataExt as _;
        match self.roots.is_some() && found.nlink() > 1 {
            true => Err(FileError::HardLink(path.to_path_buf())),
            false => Ok(()),
        }
    }

    /// Link counts are not available from the standard library on this platform.
    #[cfg(not(unix))]
    fn refuse_hard_link(&self, _: &std::fs::Metadata, _: &Path) -> Result<(), FileError> {
        Ok(())
    }
}
