//! Whether this program runs from an AppImage, and from which.
//!
//! The AppImage runtime names its file in `$APPIMAGE` and the folder it is mounted at in
//! `$APPDIR`. Every program started from an AppImage inherits both, so a FennecPace started from,
//! say, a file manager that is one finds the file manager's. They count only if this program lies
//! in that folder.

use std::path::{Path, PathBuf};

/// The AppImage this program runs from.
#[must_use]
pub fn own() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    own_of(
        var("APPIMAGE")?,
        &var("APPDIR")?,
        &std::env::current_exe().ok()?,
    )
}

/// `image`, if it is a file and `exe` lies in `mounted`.
fn own_of(image: PathBuf, mounted: &Path, exe: &Path) -> Option<PathBuf> {
    let mounted = mounted.canonicalize().ok()?;
    let exe = exe.canonicalize().ok()?;
    (image.is_absolute() && image.is_file() && mounted.is_absolute() && exe.starts_with(&mounted))
        .then_some(image)
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;

    #[test]
    fn only_the_image_this_program_lies_in_counts() {
        let dir = std::env::temp_dir().join(format!("fennecpace-appimage-{}", std::process::id()));
        let mounted = dir.join("mounted");
        std::fs::create_dir_all(&mounted).expect("folder");
        for file in ["Our.AppImage", "outside", "mounted/fennecpace"] {
            std::fs::write(dir.join(file), "x").expect("file");
        }
        let image = dir.join("Our.AppImage");
        let of = |image: &Path, exe: &str| own_of(image.to_owned(), &mounted, &dir.join(exe));
        assert_eq!(of(&image, "mounted/fennecpace"), Some(image.clone()));
        assert_eq!(of(&image, "outside"), None, "another program's image");
        assert_eq!(of(&dir.join("gone"), "mounted/fennecpace"), None);
        assert_eq!(of(&image, "gone"), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
