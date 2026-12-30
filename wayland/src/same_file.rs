//! Whether two paths name one file.

use std::{os::unix::fs::MetadataExt, path::Path};

/// Whether `first` and `second` name the same file: the same device and
/// inode. `false` when either cannot be read.
pub fn is_same_file(first: &Path, second: &Path) -> bool {
    let identity = |path: &Path| {
        std::fs::metadata(path)
            .ok()
            .map(|metadata| (metadata.dev(), metadata.ino()))
    };
    identity(first).is_some_and(|first| identity(second) == Some(first))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_names_the_file_it_points_to() -> std::io::Result<()> {
        let directory = tempfile::tempdir()?;
        let program = directory.path().join("program");
        let link = directory.path().join("link");
        std::fs::write(&program, b"program")?;
        std::os::unix::fs::symlink(&program, &link)?;
        assert!(is_same_file(&program, &program));
        assert!(is_same_file(&link, &program));
        Ok(())
    }

    #[test]
    fn a_copy_is_another_file() -> std::io::Result<()> {
        let directory = tempfile::tempdir()?;
        let program = directory.path().join("program");
        let copy = directory.path().join("copy");
        std::fs::write(&program, b"program")?;
        std::fs::copy(&program, &copy)?;
        assert!(!is_same_file(&copy, &program));
        assert!(!is_same_file(&program, &directory.path().join("missing")));
        Ok(())
    }
}
