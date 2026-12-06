//! Reading a small file a repository controls, as the hooks' other file reads do (lane C2.4 of
//! 0.11.2): what stands at the path is looked at by `lstat` first and read only when it is a
//! regular file; it is opened without following a link at its last name and without waiting on a
//! FIFO, the file opened must be the one looked at, and at most a bound of bytes is read. Nothing
//! here waits: a FIFO, a device, a link or a directory is refused before it is opened.

use std::path::Path;

/// Why [`read_regular`] read no file.
#[derive(Debug)]
pub enum NotRead {
    /// What stands there is a symbolic link, a FIFO, a socket, a device or a directory.
    NotRegular,
    /// The file opened is not the one looked at (it was replaced between the two).
    Replaced,
    /// The file holds more than the bound.
    OverCap(u64),
    /// The look, the open or the read failed.
    Io(std::io::Error),
}

impl std::fmt::Display for NotRead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotRegular => {
                f.write_str("is not a regular file (a symbolic link, a FIFO, a socket, a device or a directory)")
            }
            Self::Replaced => f.write_str("was replaced while it was read"),
            Self::OverCap(cap) => write!(f, "is over {cap} bytes"),
            Self::Io(error) => write!(f, "cannot be read: {error}"),
        }
    }
}

/// The bytes of the regular file at `path`, at most `cap` of them; `None` where nothing stands
/// there. What stands at `path` is looked at by `lstat` and must be a regular file before it is
/// opened; it is opened with `O_NOFOLLOW` and `O_NONBLOCK` (a link put there afterwards is not
/// followed, a FIFO put there afterwards does not hold the open), and the file opened must be a
/// regular file with the device and inode looked at. A directory on the way that is a link is
/// followed (only the last name is looked at).
///
/// # Errors
/// [`NotRead`]: what stands there is not a regular file, was replaced, holds more than `cap`
/// bytes, or could not be looked at, opened or read.
pub fn read_regular(path: &Path, cap: u64) -> Result<Option<Vec<u8>>, NotRead> {
    use std::io::Read as _;
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
    let looked = match std::fs::symlink_metadata(path) {
        Ok(looked) => looked,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(NotRead::Io(error)),
    };
    if !looked.file_type().is_file() {
        return Err(NotRead::NotRegular);
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| {
            // a link put there between the look and the open (ELOOP), or a file gone (ENOENT)
            if error.raw_os_error() == Some(nix::libc::ELOOP)
                || error.kind() == std::io::ErrorKind::NotFound
            {
                NotRead::Replaced
            } else {
                NotRead::Io(error)
            }
        })?;
    let opened = file.metadata().map_err(NotRead::Io)?;
    if !opened.is_file() || opened.dev() != looked.dev() || opened.ino() != looked.ino() {
        return Err(NotRead::Replaced);
    }
    let mut bytes = Vec::new();
    file.take(cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(NotRead::Io)?;
    if bytes.len() as u64 > cap {
        return Err(NotRead::OverCap(cap));
    }
    Ok(Some(bytes))
}
