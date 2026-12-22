//! Opaque, handle-relative storage capabilities for the managed catalog.
//!
//! A capability is issued only from an already-open directory handle. The public
//! operations accept validated single components and never expose the underlying
//! directory, an ambient root, or a path derived from it.

use cap_std::fs::{Dir, File, OpenOptions};
use std::{
    fmt,
    io::{self, Read, Write},
    path::Path,
    sync::{Arc, atomic::{AtomicU64, Ordering}},
};

/// Maximum encoded length of a single storage component or managed selector.
pub const MAX_STORAGE_COMPONENT_BYTES: usize = 128;
/// A conservative default for callers that need a bounded file read.
pub const DEFAULT_MAX_READ_BYTES: usize = 4 * 1024 * 1024;
/// A conservative default for callers that need a bounded file write.
pub const DEFAULT_MAX_WRITE_BYTES: usize = 4 * 1024 * 1024;
/// A conservative default for callers that need a bounded directory listing.
pub const DEFAULT_MAX_ENTRIES: usize = 4096;

/// Why a caller-supplied storage component was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageNameError {
    Empty,
    TooLong,
    Nul,
    Separator,
    DotComponent,
    InvalidIdentifierCharacter,
}

impl fmt::Display for StorageNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::Empty => "storage name must not be empty",
            Self::TooLong => "storage name exceeds the component byte limit",
            Self::Nul => "storage name must not contain NUL",
            Self::Separator => "storage name must be one path component",
            Self::DotComponent => "storage name must not be . or ..",
            Self::InvalidIdentifierCharacter => "identifier contains an unsupported character",
        };
        f.write_str(message)
    }
}

impl std::error::Error for StorageNameError {}

/// A validated, single-component name relative to an already-bound directory.
///
/// This type intentionally has no conversion to `Path`; the path used by the
/// implementation remains private to this module.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct StorageName(String);

impl StorageName {
    pub fn new(value: impl AsRef<str>) -> Result<Self, StorageNameError> {
        let value = value.as_ref();
        if value.is_empty() {
            return Err(StorageNameError::Empty);
        }
        if value.len() > MAX_STORAGE_COMPONENT_BYTES {
            return Err(StorageNameError::TooLong);
        }
        if value.as_bytes().contains(&0) {
            return Err(StorageNameError::Nul);
        }
        if value == "." || value == ".." {
            return Err(StorageNameError::DotComponent);
        }
        if value
            .bytes()
            .any(|byte| byte == b'/' || byte == b'\\' || byte == b':')
        {
            return Err(StorageNameError::Separator);
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }
}

impl TryFrom<&str> for StorageName {
    type Error = StorageNameError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl TryFrom<String> for StorageName {
    type Error = StorageNameError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl fmt::Display for StorageName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

macro_rules! selector_type {
    ($name:ident, $description:literal) => {
        #[doc = $description]
        #[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        pub struct $name(StorageName);

        impl $name {
            pub fn new(value: impl AsRef<str>) -> Result<Self, StorageNameError> {
                let name = StorageName::new(value)?;
                if name
                    .as_str()
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
                {
                    Ok(Self(name))
                } else {
                    Err(StorageNameError::InvalidIdentifierCharacter)
                }
            }

            pub fn as_str(&self) -> &str {
                self.0.as_str()
            }

            fn name(&self) -> &StorageName {
                &self.0
            }
        }

        impl TryFrom<&str> for $name {
            type Error = StorageNameError;

            fn try_from(value: &str) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl TryFrom<String> for $name {
            type Error = StorageNameError;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

selector_type!(SessionId, "A validated selector for a member of the bound sessions directory.");
selector_type!(SubagentId, "A validated selector for a member of the bound subagents directory.");
selector_type!(RunId, "A validated selector for a member of the bound runs directory.");

/// An explicit upper bound for bytes admitted by a read or write operation.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ByteLimit(usize);

impl ByteLimit {
    pub const fn new(bytes: usize) -> Self {
        Self(bytes)
    }

    pub const fn bytes(self) -> usize {
        self.0
    }
}

/// An explicit upper bound for entries returned by a directory listing.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct EntryLimit(usize);

impl EntryLimit {
    pub const fn new(entries: usize) -> Self {
        Self(entries)
    }

    pub const fn entries(self) -> usize {
        self.0
    }
}

/// Metadata returned without exposing a path or a filesystem handle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StorageMetadata {
    len: u64,
    is_file: bool,
    is_dir: bool,
    is_symlink: bool,
}

impl StorageMetadata {
    pub const fn len(self) -> u64 {
        self.len
    }

    pub const fn is_file(self) -> bool {
        self.is_file
    }

    pub const fn is_dir(self) -> bool {
        self.is_dir
    }

    pub const fn is_symlink(self) -> bool {
        self.is_symlink
    }
}

/// A read-only file handle whose reads cannot exceed the admitted byte limit.
///
/// The underlying capability file is deliberately kept private. Callers may use
/// `Read`, but cannot turn this value into a path or an unbounded filesystem API.
pub struct BoundedReader {
    file: File,
    remaining: u64,
}

impl fmt::Debug for BoundedReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BoundedReader")
            .field("remaining", &self.remaining)
            .finish_non_exhaustive()
    }
}

impl Read for BoundedReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 || buffer.is_empty() {
            return Ok(0);
        }
        let amount = self.remaining.min(buffer.len() as u64) as usize;
        let read = self.file.read(&mut buffer[..amount])?;
        self.remaining -= read as u64;
        Ok(read)
    }
}

#[derive(Clone)]
struct StorageDirectory {
    dir: Arc<Dir>,
}

impl fmt::Debug for StorageDirectory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StorageDirectory").finish_non_exhaustive()
    }
}

impl StorageDirectory {
    fn from_dir(dir: Dir) -> Self {
        Self { dir: Arc::new(dir) }
    }

    fn exists(&self, name: &StorageName) -> io::Result<bool> {
        match self.dir.symlink_metadata(name.as_path()) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn metadata(&self, name: &StorageName) -> io::Result<StorageMetadata> {
        let metadata = self.dir.symlink_metadata(name.as_path())?;
        Ok(StorageMetadata {
            len: metadata.len(),
            is_file: metadata.is_file(),
            is_dir: metadata.is_dir(),
            is_symlink: metadata.is_symlink(),
        })
    }

    fn ordinary_file_metadata(&self, name: &StorageName) -> io::Result<cap_std::fs::Metadata> {
        let metadata = self.dir.symlink_metadata(name.as_path())?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "storage entry is not an ordinary file",
            ));
        }
        Ok(metadata)
    }

    fn open_existing(&self, name: &StorageName, limit: ByteLimit) -> io::Result<BoundedReader> {
        let metadata = self.ordinary_file_metadata(name)?;
        if metadata.len() > limit.bytes() as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "storage file exceeds the {}-byte read limit",
                    limit.bytes()
                ),
            ));
        }
        let file = self.dir.open(name.as_path())?;
        Ok(BoundedReader {
            file,
            remaining: limit.bytes() as u64,
        })
    }

    fn read(&self, name: &StorageName, limit: ByteLimit) -> io::Result<Vec<u8>> {
        let mut reader = self.open_existing(name, limit)?;
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    fn create_new(
        &self,
        name: &StorageName,
        contents: &[u8],
        limit: ByteLimit,
    ) -> io::Result<()> {
        if contents.len() > limit.bytes() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("storage write exceeds the {}-byte limit", limit.bytes()),
            ));
        }

        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        let mut file = self.dir.open_with(name.as_path(), &options)?;
        if let Err(error) = file.write_all(contents).and_then(|()| file.sync_all()) {
            drop(file);
            return Err(self.cleanup_after_failure(name, "create-new storage write", error));
        }
        Ok(())
    }

    fn cleanup_after_failure(
        &self,
        name: &StorageName,
        operation: &str,
        error: io::Error,
    ) -> io::Error {
        let original_kind = error.kind();
        match self.dir.remove_file(name.as_path()) {
            Ok(()) => error,
            Err(cleanup_error) if cleanup_error.kind() == io::ErrorKind::NotFound => error,
            Err(cleanup_error) => io::Error::new(
                original_kind,
                format!("{operation} failed: {error}; cleanup also failed: {cleanup_error}"),
            ),
        }
    }

    fn atomic_replace(
        &self,
        name: &StorageName,
        contents: &[u8],
        limit: ByteLimit,
    ) -> io::Result<()> {
        for _ in 0..128 {
            let temporary = temporary_name();
            match self.create_new(&temporary, contents, limit) {
                Ok(()) => {
                    let result = self.dir.rename(
                        temporary.as_path(),
                        self.dir.as_ref(),
                        name.as_path(),
                    );
                    if let Err(error) = result {
                        return Err(self.cleanup_after_failure(
                            &temporary,
                            "atomic replace publication",
                            error,
                        ));
                    }
                    // The replacement is published after the temporary file is synced.
                    // Directory sync remains an explicit operation because its platform
                    // semantics are dependency/platform-specific.
                    return Ok(());
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a temporary storage name",
        ))
    }

    fn rename(&self, from: &StorageName, to: &StorageName) -> io::Result<()> {
        self.dir
            .rename(from.as_path(), self.dir.as_ref(), to.as_path())
    }

    fn remove(&self, name: &StorageName) -> io::Result<()> {
        self.dir.remove_file(name.as_path())
    }

    fn list(&self, limit: EntryLimit) -> io::Result<Vec<StorageName>> {
        let mut entries = self.dir.entries()?;
        let mut names = Vec::new();
        while let Some(entry) = entries.next() {
            if names.len() >= limit.entries() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "storage directory exceeds the {}-entry listing limit",
                        limit.entries()
                    ),
                ));
            }
            let entry = entry?;
            let file_name = entry.file_name();
            let file_name = file_name.to_str().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "storage directory contains a non-UTF-8 entry name",
                )
            })?;
            let name = StorageName::new(file_name).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("storage directory contains an invalid entry name: {error}"),
                )
            })?;
            names.push(name);
        }
        names.sort_unstable();
        Ok(names)
    }

    fn sync(&self) -> io::Result<()> {
        self.dir.try_clone()?.into_std_file().sync_all()
    }

    fn open_child(&self, root: &'static str, selector: &StorageName) -> io::Result<Self> {
        let root = self.dir.open_dir(Path::new(root))?;
        let child = root.open_dir(selector.as_path())?;
        Ok(Self::from_dir(child))
    }
}

static NEXT_TEMPORARY: AtomicU64 = AtomicU64::new(1);

fn temporary_name() -> StorageName {
    let sequence = NEXT_TEMPORARY.fetch_add(1, Ordering::Relaxed);
    StorageName::new(format!(
        ".mercury-capability-{}-{sequence}",
        std::process::id()
    ))
    .expect("the internal temporary storage name is valid")
}

macro_rules! storage_methods {
    ($type:ident) => {
        impl $type {
            pub fn exists(&self, name: &StorageName) -> io::Result<bool> {
                self.directory.exists(name)
            }

            pub fn open_existing(
                &self,
                name: &StorageName,
                limit: ByteLimit,
            ) -> io::Result<BoundedReader> {
                self.directory.open_existing(name, limit)
            }

            pub fn read(&self, name: &StorageName, limit: ByteLimit) -> io::Result<Vec<u8>> {
                self.directory.read(name, limit)
            }

            pub fn create_new(
                &self,
                name: &StorageName,
                contents: &[u8],
                limit: ByteLimit,
            ) -> io::Result<()> {
                self.directory.create_new(name, contents, limit)
            }

            pub fn atomic_replace(
                &self,
                name: &StorageName,
                contents: &[u8],
                limit: ByteLimit,
            ) -> io::Result<()> {
                self.directory.atomic_replace(name, contents, limit)
            }

            pub fn rename(&self, from: &StorageName, to: &StorageName) -> io::Result<()> {
                self.directory.rename(from, to)
            }

            pub fn remove(&self, name: &StorageName) -> io::Result<()> {
                self.directory.remove(name)
            }

            pub fn metadata(&self, name: &StorageName) -> io::Result<StorageMetadata> {
                self.directory.metadata(name)
            }

            pub fn list(&self, limit: EntryLimit) -> io::Result<Vec<StorageName>> {
                self.directory.list(limit)
            }

            pub fn sync(&self) -> io::Result<()> {
                self.directory.sync()
            }
        }
    };
}

/// The capability for a profile directory already admitted by the Library owner.
#[derive(Clone, Debug)]
pub struct ProfileStorageCapability {
    directory: StorageDirectory,
}

impl ProfileStorageCapability {
    /// Wrap an authority-scoped directory obtained by the Library owner.
    ///
    /// This is crate-scoped deliberately: a caller-supplied path cannot mint a
    /// profile authority through this milestone's public API.
    pub(crate) fn from_dir(dir: Dir) -> Self {
        Self {
            directory: StorageDirectory::from_dir(dir),
        }
    }

    pub fn open_session(&self, id: &SessionId) -> io::Result<SessionStorage> {
        Ok(SessionStorage {
            directory: self.directory.open_child("sessions", id.name())?,
        })
    }

    pub fn open_subagent(&self, id: &SubagentId) -> io::Result<SubagentStorage> {
        Ok(SubagentStorage {
            directory: self.directory.open_child("subagents", id.name())?,
        })
    }

    pub fn open_run(&self, id: &RunId) -> io::Result<RunStorage> {
        Ok(RunStorage {
            directory: self.directory.open_child("runs", id.name())?,
        })
    }
}

/// A capability for one already-open native session directory.
#[derive(Clone, Debug)]
pub struct SessionStorage {
    directory: StorageDirectory,
}

/// A capability for one already-open subagent directory.
#[derive(Clone, Debug)]
pub struct SubagentStorage {
    directory: StorageDirectory,
}

/// A capability for one already-open scheduled-run directory.
#[derive(Clone, Debug)]
pub struct RunStorage {
    directory: StorageDirectory,
}

storage_methods!(ProfileStorageCapability);
storage_methods!(SessionStorage);
storage_methods!(SubagentStorage);
storage_methods!(RunStorage);

#[cfg(test)]
mod tests;
