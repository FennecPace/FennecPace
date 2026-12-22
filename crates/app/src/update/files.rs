//! Putting a checked update in place.
//!
//! The files of an archive are written next to the old ones as `<name>.new`, then each old
//! file is kept as `<name>.old` and the new one renamed into its place. If any step
//! fails, every file already swapped is renamed back and the `.new` files are removed: the old
//! program stays as it was and runs. Renaming works on a running program on Linux and on
//! Windows (where the running `.exe` cannot be overwritten or removed, only renamed); the
//! `.old` files are removed at once where possible and otherwise at the next start
//! ([`clean_up`]).
//!
//! Only the files of [`names`] are taken from an archive, by their exact path inside its one
//! folder; nothing else in it is written anywhere. Besides the programs these are the files of
//! the built-in voice in the folder `voice` ([`crate::speech::files`]); a missing `voice`
//! folder is made.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use fennecpace_update::Kind;
use fennecpace_update::checker::Failure;

/// Suffix of a new file before it is swapped in.
pub const NEW: &str = ".new";

/// Suffix of an old file after it was swapped out.
pub const OLD: &str = ".old";

/// The program file of the app in an archive of `kind`.
#[must_use]
pub const fn program(kind: Kind) -> &'static str {
    match kind {
        Kind::WindowsArchive | Kind::WindowsSetup => "fennecpace.exe",
        _ => "fennecpace",
    }
}

/// The files an archive of `kind` holds that are put in place, the app's program first.
#[must_use]
pub const fn names(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::WindowsArchive | Kind::WindowsSetup => &[
            "fennecpace.exe",
            "fennecpace-scan.exe",
            "fennecpace-dev.exe",
            "README.md",
            "LICENSE",
            "THIRD-PARTY-LICENSES.txt",
            "voice/voice.onnx",
            "voice/voice.onnx.json",
            "voice/onnxruntime.dll",
            "voice/NOTICE.txt",
            "voice/onnxruntime-ThirdPartyNotices.txt",
        ],
        _ => &[
            "fennecpace",
            "fennecpace-scan",
            "fennecpace-dev",
            "README.md",
            "LICENSE",
            "THIRD-PARTY-LICENSES.txt",
            "voice/voice.onnx",
            "voice/voice.onnx.json",
            "voice/libonnxruntime.so",
            "voice/NOTICE.txt",
            "voice/onnxruntime-ThirdPartyNotices.txt",
        ],
    }
}

fn with_suffix(dir: &Path, name: &str, suffix: &str) -> PathBuf {
    dir.join(format!("{name}{suffix}"))
}

/// Removes what an earlier update left in `dir`: the `.old` and `.new` files of `names`.
/// Missing files are fine; a file that cannot be removed (still running) stays for next time.
/// An update that was cut off between its two renames left only the `.old` file: that one is
/// put back instead.
pub fn clean_up(dir: &Path, names: &[&str]) {
    for name in names {
        settle_old(dir, name);
        let _ = fs::remove_file(with_suffix(dir, name, NEW));
    }
}

/// Removes the `.old` file of `name`, or puts it back if nothing is in its place.
fn settle_old(dir: &Path, name: &str) {
    let (target, old) = (dir.join(name), with_suffix(dir, name, OLD));
    if target.exists() {
        let _ = fs::remove_file(old);
    } else {
        let _ = fs::rename(old, target);
    }
}

/// Keeps the file at `target` as `old`. On Unix as a second name of the same file, so that
/// `target` is there at every moment and the new file replaces it in one step; elsewhere, and
/// on a file system without such names, it is renamed.
fn set_aside(
    target: &Path,
    old: &Path,
    rename: &mut dyn FnMut(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    if cfg!(unix) && fs::hard_link(target, old).is_ok() {
        return Ok(());
    }
    rename(target, old)
}

#[cfg(unix)]
fn make_runnable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
#[allow(clippy::unnecessary_wraps, reason = "the same signature as on Unix")]
fn make_runnable(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Writes `reader` to `path` (at most `max` bytes), synced to disk. Makes a missing parent
/// folder (`voice`).
fn write_file(path: &Path, reader: &mut dyn Read, max: u64) -> Result<(), Failure> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|_| Failure::Failed)?;
    }
    let mut file = File::create(path).map_err(|_| Failure::Failed)?;
    let copied = io::copy(&mut reader.take(max.saturating_add(1)), &mut file)
        .map_err(|_| Failure::Damaged)?;
    if copied > max {
        return Err(Failure::Damaged);
    }
    file.flush().map_err(|_| Failure::Failed)?;
    file.sync_all().map_err(|_| Failure::Failed)?;
    Ok(())
}

/// Writes the wanted files of the archive at `archive` into `dir` as `<name>.new`. Returns the
/// names written; the app's program is always among them.
///
/// # Errors
///
/// [`Failure::Damaged`] if the archive cannot be read or lacks the program,
/// [`Failure::Failed`] if `dir` cannot be written. The `.new` files are removed then.
pub fn unpack(
    archive: &Path,
    kind: Kind,
    label: &str,
    dir: &Path,
) -> Result<Vec<&'static str>, Failure> {
    let folder = kind.archive_folder(label).ok_or(Failure::Failed)?;
    let wanted = names(kind);
    let max = fennecpace_update::MAX_DOWNLOAD_BYTES;
    let mut written: Vec<&'static str> = Vec::new();
    let result = match kind {
        Kind::WindowsArchive => unpack_zip(archive, &folder, wanted, dir, max, &mut written),
        Kind::LinuxArchive => unpack_tar_gz(archive, &folder, wanted, dir, max, &mut written),
        _ => Err(Failure::Failed),
    }
    .and_then(|()| {
        if written.contains(&program(kind)) {
            Ok(())
        } else {
            Err(Failure::Damaged)
        }
    });
    match result {
        Ok(()) => Ok(written),
        Err(failure) => {
            for name in wanted {
                let _ = fs::remove_file(with_suffix(dir, name, NEW));
            }
            Err(failure)
        }
    }
}

fn unpack_zip(
    archive: &Path,
    folder: &str,
    wanted: &'static [&'static str],
    dir: &Path,
    max: u64,
    written: &mut Vec<&'static str>,
) -> Result<(), Failure> {
    let file = File::open(archive).map_err(|_| Failure::Failed)?;
    let mut zip = zip::ZipArchive::new(file).map_err(|_| Failure::Damaged)?;
    for name in wanted {
        let mut entry = match zip.by_name(&format!("{folder}/{name}")) {
            Ok(entry) => entry,
            Err(zip::result::ZipError::FileNotFound) => continue,
            // There, but unreadable: leaving it out would mix two versions.
            Err(_) => return Err(Failure::Damaged),
        };
        if !entry.is_file() || entry.size() > max {
            return Err(Failure::Damaged);
        }
        let path = with_suffix(dir, name, NEW);
        write_file(&path, &mut entry, max)?;
        written.push(name);
    }
    Ok(())
}

fn unpack_tar_gz(
    archive: &Path,
    folder: &str,
    wanted: &'static [&'static str],
    dir: &Path,
    max: u64,
    written: &mut Vec<&'static str>,
) -> Result<(), Failure> {
    let file = File::open(archive).map_err(|_| Failure::Failed)?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let entries = tar.entries().map_err(|_| Failure::Damaged)?;
    for entry in entries {
        let mut entry = entry.map_err(|_| Failure::Damaged)?;
        let path = entry.path().map_err(|_| Failure::Damaged)?.into_owned();
        let Some(name) = wanted
            .iter()
            .find(|name| path == Path::new(folder).join(name))
        else {
            continue;
        };
        if !entry.header().entry_type().is_file() || entry.size() > max {
            return Err(Failure::Damaged);
        }
        if written.contains(name) {
            // The same path twice: not an archive CI made.
            return Err(Failure::Damaged);
        }
        let target = with_suffix(dir, name, NEW);
        write_file(&target, &mut entry, max)?;
        if !name.contains('.') || name.ends_with(".exe") {
            make_runnable(&target).map_err(|_| Failure::Failed)?;
        }
        written.push(name);
    }
    Ok(())
}

/// Swaps each `<name>.new` in `dir` into place with `rename`, the old file going to
/// `<name>.old`. On a failure everything swapped so far goes back and the `.new` files are
/// removed. On success the `.old` files are removed where the system allows it.
///
/// # Errors
///
/// [`Failure::Failed`]: nothing was changed.
pub fn swap_in(
    dir: &Path,
    names: &[&str],
    rename: &mut dyn FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<(), Failure> {
    // Leftovers of an earlier update would block the renames aside.
    for name in names {
        settle_old(dir, name);
    }
    // Per name: whether an old file was moved aside, once swapped.
    let mut swapped: Vec<(&str, bool)> = Vec::new();
    let mut failed = false;
    for name in names {
        let target = dir.join(name);
        let old = with_suffix(dir, name, OLD);
        let new = with_suffix(dir, name, NEW);
        let had_old = target.exists();
        if had_old && set_aside(&target, &old, rename).is_err() {
            failed = true;
            break;
        }
        if rename(&new, &target).is_err() {
            if had_old {
                let _ = rename(&old, &target);
            }
            failed = true;
            break;
        }
        swapped.push((name, had_old));
    }
    if failed {
        for (name, had_old) in swapped.iter().rev() {
            let target = dir.join(name);
            if *had_old {
                let _ = rename(&with_suffix(dir, name, OLD), &target);
            } else {
                let _ = fs::remove_file(&target);
            }
        }
        clean_up(dir, names);
        return Err(Failure::Failed);
    }
    clean_up(dir, names);
    Ok(())
}

/// Puts the archive at `staged` in place of the program in `dir`.
///
/// # Errors
///
/// See [`unpack`] and [`swap_in`]: in every case the old program is left as it was.
pub fn apply_archive(staged: &Path, kind: Kind, label: &str, dir: &Path) -> Result<(), Failure> {
    let written = unpack(staged, kind, label, dir)?;
    swap_in(dir, &written, &mut |from, to| fs::rename(from, to))
}

/// Puts the file at `staged` in place of `target` (an AppImage), runnable.
///
/// # Errors
///
/// [`Failure::Failed`]: the old file is left as it was.
pub fn replace_file(staged: &Path, target: &Path) -> Result<(), Failure> {
    let dir = target.parent().ok_or(Failure::Failed)?;
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(Failure::Failed)?;
    let new = with_suffix(dir, name, NEW);
    let mut source = File::open(staged).map_err(|_| Failure::Failed)?;
    if let Err(failure) = write_file(&new, &mut source, fennecpace_update::MAX_DOWNLOAD_BYTES)
        .and_then(|()| make_runnable(&new).map_err(|_| Failure::Failed))
    {
        let _ = fs::remove_file(&new);
        return Err(failure);
    }
    swap_in(dir, &[name], &mut |from, to| fs::rename(from, to))
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::expect_used,
        clippy::unwrap_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;

    #[test]
    fn the_archives_voice_files_are_those_of_the_packages() {
        let list = include_str!("../../../../packaging/voice/files.txt");
        for (kind, platform) in [
            (Kind::WindowsArchive, "windows"),
            (Kind::LinuxArchive, "linux"),
        ] {
            let packed: Vec<String> = list
                .lines()
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .filter_map(|line| {
                    let mut words = line.split_whitespace();
                    let name = words.next()?;
                    words
                        .next()
                        .is_none_or(|only| only == platform)
                        .then(|| format!("voice/{name}"))
                })
                .collect();
            let updated: Vec<&str> = names(kind)
                .iter()
                .copied()
                .filter(|name| name.starts_with("voice/"))
                .collect();
            assert_eq!(updated, packed, "{platform}");
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        crate::test_dir::temp_dir(&format!("update-files-{tag}"))
    }

    /// A `.tar.gz` as CI makes it, with these files in its folder.
    fn tar_gz(path: &Path, folder: &str, files: &[(&str, &[u8])]) {
        let gz = flate2::write::GzEncoder::new(
            File::create(path).expect("archive"),
            flate2::Compression::fast(),
        );
        let mut tar = tar::Builder::new(gz);
        for (name, content) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, format!("{folder}/{name}"), *content)
                .expect("entry");
        }
        tar.into_inner().expect("tar").finish().expect("gz");
    }

    fn zip_file(path: &Path, folder: &str, files: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(File::create(path).expect("archive"));
        for (name, content) in files {
            zip.start_file(
                format!("{folder}/{name}"),
                zip::write::SimpleFileOptions::default(),
            )
            .expect("entry");
            zip.write_all(content).expect("content");
        }
        zip.finish().expect("zip");
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).expect("readable")
    }

    fn old_install(dir: &Path, names: &[&str]) {
        for name in names {
            fs::create_dir_all(dir.join(name).parent().expect("parent")).expect("folder");
            fs::write(dir.join(name), format!("old {name}")).expect("old file");
        }
    }

    #[test]
    fn a_linux_archive_replaces_the_programs() {
        let dir = temp_dir("tar-ok");
        let staged = dir.join("staged.tar.gz");
        let install = dir.join("install");
        fs::create_dir_all(&install).expect("install dir");
        old_install(&install, names(Kind::LinuxArchive));
        // A file the user put there stays untouched.
        fs::write(install.join("notes.txt"), "mine").expect("notes");
        tar_gz(
            &staged,
            "fennecpace-0.7.2-linux-x86_64",
            &[
                ("fennecpace", b"new app"),
                ("fennecpace-scan", b"new scan"),
                ("fennecpace-dev", b"new dev"),
                ("README.md", b"new readme"),
                ("LICENSE", b"new license"),
                ("other", b"never written"),
            ],
        );
        apply_archive(&staged, Kind::LinuxArchive, "0.7.2", &install).expect("applied");
        assert_eq!(read(&install.join("fennecpace")), "new app");
        assert_eq!(read(&install.join("fennecpace-dev")), "new dev");
        assert_eq!(read(&install.join("LICENSE")), "new license");
        assert_eq!(read(&install.join("notes.txt")), "mine");
        assert!(!install.join("other").exists());
        assert!(!install.join("fennecpace.old").exists());
        assert!(!install.join("fennecpace.new").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(install.join("fennecpace"))
                .expect("meta")
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0o111, "runnable");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_voice_folder_is_taken_too_and_made_when_missing() {
        let dir = temp_dir("voice");
        let staged = dir.join("staged.tar.gz");
        let install = dir.join("install");
        fs::create_dir_all(&install).expect("install dir");
        old_install(&install, &["fennecpace"]);
        tar_gz(
            &staged,
            "fennecpace-0.7.2-linux-x86_64",
            &[
                ("fennecpace", b"new app"),
                ("voice/voice.onnx", b"model"),
                ("voice/voice.onnx.json", b"settings"),
                ("voice/libonnxruntime.so", b"runtime"),
                ("voice/NOTICE.txt", b"notice"),
                ("voice/other.onnx", b"never written"),
            ],
        );
        apply_archive(&staged, Kind::LinuxArchive, "0.7.2", &install).expect("applied");
        assert_eq!(read(&install.join("voice/voice.onnx")), "model");
        assert_eq!(read(&install.join("voice/libonnxruntime.so")), "runtime");
        assert_eq!(read(&install.join("voice/NOTICE.txt")), "notice");
        assert!(!install.join("voice/other.onnx").exists());
        assert!(!install.join("voice/voice.onnx.new").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_windows_archive_replaces_the_programs() {
        let dir = temp_dir("zip-ok");
        let staged = dir.join("staged.zip");
        old_install(&dir, names(Kind::WindowsArchive));
        zip_file(
            &staged,
            "fennecpace-0.7.2-windows-x86_64",
            &[
                ("fennecpace.exe", b"new app"),
                ("fennecpace-scan.exe", b"new scan"),
                ("voice/onnxruntime.dll", b"new runtime"),
            ],
        );
        apply_archive(&staged, Kind::WindowsArchive, "0.7.2", &dir).expect("applied");
        assert_eq!(read(&dir.join("fennecpace.exe")), "new app");
        assert_eq!(read(&dir.join("voice/onnxruntime.dll")), "new runtime");
        assert_eq!(read(&dir.join("fennecpace-scan.exe")), "new scan");
        // Not in the archive: kept.
        assert_eq!(
            read(&dir.join("fennecpace-dev.exe")),
            "old fennecpace-dev.exe"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_archive_without_the_program_is_damaged_and_changes_nothing() {
        let dir = temp_dir("no-program");
        let staged = dir.join("staged.tar.gz");
        old_install(&dir, names(Kind::LinuxArchive));
        tar_gz(
            &staged,
            "fennecpace-0.7.2-linux-x86_64",
            &[("fennecpace-scan", b"new scan")],
        );
        assert_eq!(
            apply_archive(&staged, Kind::LinuxArchive, "0.7.2", &dir),
            Err(Failure::Damaged)
        );
        assert_eq!(read(&dir.join("fennecpace-scan")), "old fennecpace-scan");
        assert!(!dir.join("fennecpace-scan.new").exists());
        // The wrong folder (another version's archive) is the same.
        tar_gz(
            &staged,
            "fennecpace-0.7.1-linux-x86_64",
            &[("fennecpace", b"new app")],
        );
        assert_eq!(
            apply_archive(&staged, Kind::LinuxArchive, "0.7.2", &dir),
            Err(Failure::Damaged)
        );
        // Not an archive at all.
        fs::write(&staged, b"garbage").expect("garbage");
        assert_eq!(
            apply_archive(&staged, Kind::LinuxArchive, "0.7.2", &dir),
            Err(Failure::Damaged)
        );
        assert_eq!(read(&dir.join("fennecpace")), "old fennecpace");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failure_midway_puts_everything_back() {
        let dir = temp_dir("midway");
        let all = names(Kind::LinuxArchive);
        old_install(&dir, all);
        for name in all {
            fs::write(with_suffix(&dir, name, NEW), format!("new {name}")).expect("new");
        }
        // The third rename into place fails (a full disk, a lock).
        let result = swap_in(&dir, all, &mut |from, to| {
            if from == with_suffix(&dir, all[2], NEW) {
                return Err(io::Error::other("refused"));
            }
            fs::rename(from, to)
        });
        assert_eq!(result, Err(Failure::Failed));
        for name in all {
            assert_eq!(read(&dir.join(name)), format!("old {name}"), "{name}");
            assert!(!with_suffix(&dir, name, NEW).exists(), "{name}.new");
            assert!(!with_suffix(&dir, name, OLD).exists(), "{name}.old");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn leftovers_of_an_earlier_update_are_cleaned_up() {
        let dir = temp_dir("leftovers");
        fs::write(dir.join("fennecpace.exe"), "app").expect("app");
        fs::write(dir.join("fennecpace.exe.old"), "older app").expect("old");
        fs::write(dir.join("fennecpace-scan.exe.new"), "half").expect("new");
        fs::write(dir.join("keep.old"), "not ours").expect("other");
        clean_up(&dir, names(Kind::WindowsArchive));
        assert!(dir.join("fennecpace.exe").exists());
        assert!(!dir.join("fennecpace.exe.old").exists());
        assert!(!dir.join("fennecpace-scan.exe.new").exists());
        assert!(dir.join("keep.old").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_update_cut_off_between_the_renames_gets_the_old_file_back() {
        let dir = temp_dir("cut-off");
        fs::write(dir.join("fennecpace-scan.old"), "old scan").expect("old");
        fs::write(dir.join("fennecpace-scan.new"), "new scan").expect("new");
        clean_up(&dir, names(Kind::LinuxArchive));
        assert_eq!(read(&dir.join("fennecpace-scan")), "old scan");
        assert!(!dir.join("fennecpace-scan.old").exists());
        assert!(!dir.join("fennecpace-scan.new").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn the_program_is_there_at_every_step_of_the_swap() {
        let dir = temp_dir("in-place");
        fs::write(dir.join("fennecpace"), "old app").expect("old");
        fs::write(dir.join("fennecpace.new"), "new app").expect("new");
        swap_in(&dir, &["fennecpace"], &mut |from, to| {
            assert_eq!(read(&dir.join("fennecpace")), "old app");
            fs::rename(from, to)
        })
        .expect("swapped");
        assert_eq!(read(&dir.join("fennecpace")), "new app");
        assert!(!dir.join("fennecpace.old").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_zip_with_an_unreadable_file_is_damaged_and_changes_nothing() {
        let dir = temp_dir("zip-unreadable");
        let staged = dir.join("staged.zip");
        old_install(&dir, &["fennecpace.exe", "fennecpace-scan.exe"]);
        zip_file(
            &staged,
            "fennecpace-0.7.2-windows-x86_64",
            &[
                ("fennecpace.exe", b"new app"),
                ("fennecpace-scan.exe", b"new scan"),
            ],
        );
        // The second file's entry in the directory names a compression nobody knows.
        let mut bytes = fs::read(&staged).expect("zip");
        let second = bytes
            .windows(4)
            .rposition(|w| w == b"PK\x01\x02")
            .expect("an entry");
        bytes[second + 10] = 77;
        fs::write(&staged, bytes).expect("changed");
        assert_eq!(
            apply_archive(&staged, Kind::WindowsArchive, "0.7.2", &dir),
            Err(Failure::Damaged)
        );
        assert_eq!(read(&dir.join("fennecpace.exe")), "old fennecpace.exe");
        assert!(!dir.join("fennecpace.exe.new").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_appimage_is_replaced_runnable() {
        let dir = temp_dir("appimage");
        let target = dir.join("FennecPace.AppImage");
        fs::write(&target, "old image").expect("old");
        let staged = dir.join("staged");
        fs::write(&staged, "new image").expect("new");
        replace_file(&staged, &target).expect("replaced");
        assert_eq!(read(&target), "new image");
        assert!(!dir.join("FennecPace.AppImage.old").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&target).expect("meta").permissions().mode();
            assert_eq!(mode & 0o111, 0o111, "runnable");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
