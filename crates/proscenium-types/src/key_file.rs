//! Files that hold secret keys: written atomically with mode 0600, read as exactly 32
//! bytes. Shared by the node, which keeps its master and transport keys in such files, and
//! the discovery server, which keeps its endpoint key in one.

use std::io::Write;
use std::path::{Path, PathBuf};
use zeroize::Zeroize;

/// Suffix of the temporary files created by `write_secret_file`.
pub const TEMP_FILE_SUFFIX: &str = ".tmp";

/// Write `bytes` to `path` so that `path` holds either its previous content or all of
/// `bytes`.
///
/// Creates a temporary file `<name>.<random>.tmp` in the same directory (mode 0600 on
/// Unix), writes it, calls fsync, renames it over `path`, then calls fsync on the
/// directory (Unix).
pub fn write_secret_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("path has no parent directory"))?;
    let file_name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("path has no file name"))?;
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(std::io::Error::other)?;
    let mut tmp_name = file_name.to_os_string();
    tmp_name.push(format!(".{}{TEMP_FILE_SUFFIX}", hex::encode(random)));
    let tmp_path = dir.join(tmp_name);

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }

    let written = (|| {
        let mut file = options.open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp_path, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
        return written;
    }

    #[cfg(unix)]
    {
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// The temporary files in `dir` that `write_secret_file` left behind for a file named one
/// of `names` when the process ended between creating and renaming them. Such a file can
/// hold key material; the caller deletes it.
pub fn stale_temp_files(dir: &Path, names: &[&str]) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.ends_with(TEMP_FILE_SUFFIX)
                && names
                    .iter()
                    .any(|prefix| name.starts_with(&format!("{prefix}.")))
        })
        .map(|entry| entry.path())
        .collect()
}

/// Remove the permission bits of `path` that are not in `mode`.
#[cfg(unix)]
pub fn restrict_permissions(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let current = std::fs::metadata(path)?.permissions().mode() & 0o777;
    if current & !mode != 0 {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(current & mode))?;
    }
    Ok(())
}

/// Read a 32-byte key file. Returns `Ok(None)` if the file does not exist, and an error
/// of kind `InvalidData` if it does not hold exactly 32 bytes. On Unix the file loses its
/// group and other permission bits.
pub fn read_key_file(path: &Path) -> std::io::Result<Option<[u8; 32]>> {
    let mut bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let key: Result<[u8; 32], _> = bytes.as_slice().try_into();
    let len = bytes.len();
    bytes.zeroize();
    let key = key.map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{} holds {len} bytes, expected 32", path.display()),
        )
    })?;
    #[cfg(unix)]
    restrict_permissions(path, 0o600)?;
    Ok(Some(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new empty directory under the system temp directory, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let mut random = [0u8; 8];
            getrandom::fill(&mut random).unwrap();
            let path = std::env::temp_dir().join(format!("proscenium-key-{}", hex::encode(random)));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn write_secret_file_replaces_content_and_leaves_no_temp_file() {
        let dir = TempDir::new();
        let path = dir.0.join("a.key");
        write_secret_file(&path, &[1u8; 32]).unwrap();
        write_secret_file(&path, &[2u8; 32]).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), vec![2u8; 32]);
        let names: Vec<_> = std::fs::read_dir(&dir.0)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("a.key")]);
    }

    #[cfg(unix)]
    #[test]
    fn secret_file_is_owner_only_and_narrowed_when_read() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new();
        let path = dir.0.join("a.key");
        write_secret_file(&path, &[1u8; 32]).unwrap();
        let mode = || std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(), 0o600);

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(read_key_file(&path).unwrap(), Some([1u8; 32]));
        assert_eq!(mode(), 0o600);
    }

    #[test]
    fn key_file_with_wrong_length_is_an_error() {
        let dir = TempDir::new();
        let path = dir.0.join("a.key");
        assert!(read_key_file(&path).unwrap().is_none());
        std::fs::write(&path, [7u8; 31]).unwrap();
        let err = read_key_file(&path).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("31 bytes"), "{err}");
    }

    #[test]
    fn only_temp_files_of_the_named_files_are_stale() {
        let dir = TempDir::new();
        let stale = dir.0.join("a.key.0011223344556677.tmp");
        std::fs::write(&stale, [1u8; 32]).unwrap();
        std::fs::write(dir.0.join("notes.tmp"), b"x").unwrap();
        std::fs::write(dir.0.join("a.key"), [1u8; 32]).unwrap();
        assert_eq!(stale_temp_files(&dir.0, &["a.key"]), vec![stale]);
    }
}
