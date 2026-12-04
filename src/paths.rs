//! Filesystem path helpers shared by the editor and the binary.

use std::io;
use std::path::{Path, PathBuf};

/// `std::fs::canonicalize`, but without the verbatim `\\?\` prefix on
/// Windows when the plain form names the same file. Git, the recent-files
/// list, and anything shown to the user expect `C:\...`, and a verbatim path
/// never matches one (`strip_prefix` treats the two prefixes as different).
/// Paths that need the verbatim form, such as ones longer than `MAX_PATH`,
/// keep it. On every other platform this is exactly `std::fs::canonicalize`.
pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    #[cfg(windows)]
    {
        dunce::canonicalize(path)
    }
    #[cfg(not(windows))]
    {
        std::fs::canonicalize(path)
    }
}

#[cfg(test)]
mod tests {
    use super::canonicalize;

    #[test]
    fn canonicalize_resolves_an_existing_directory_to_an_absolute_path() {
        let dir = std::env::temp_dir();
        let canonical = canonicalize(&dir).expect("canonical temp dir");
        assert!(canonical.is_absolute());
        assert!(canonical.is_dir());

        #[cfg(not(windows))]
        assert_eq!(canonical, std::fs::canonicalize(&dir).unwrap());
        // Same file as the verbatim form, spelled the ordinary way.
        #[cfg(windows)]
        assert_eq!(
            std::fs::canonicalize(&canonical).unwrap(),
            std::fs::canonicalize(&dir).unwrap()
        );
    }

    #[cfg(windows)]
    #[test]
    fn canonicalize_drops_the_verbatim_prefix_on_windows() {
        let canonical = canonicalize(std::env::temp_dir()).expect("canonical temp dir");
        let text = canonical.to_string_lossy();
        assert!(!text.starts_with(r"\\?\"), "verbatim path: {text}");
        assert!(
            std::fs::canonicalize(std::env::temp_dir())
                .unwrap()
                .to_string_lossy()
                .starts_with(r"\\?\"),
            "std's canonicalize is verbatim here, so this test checks something"
        );
    }
}
