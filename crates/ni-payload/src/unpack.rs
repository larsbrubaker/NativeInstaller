//! Installing a setup exe's files into a folder from inside another program: no wizard, no stub
//! run, no second process. A files-only install, all or nothing.

use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Context;

use crate::{extract, locate, Magic, Manifest};

/// What the progress callback is told while files are written.
const PHASE: &str = "Unpacking";
/// How much is copied between progress reports and cancel checks.
const CHUNK: usize = 64 << 10;
/// How often a folder rename is tried, and the wait between tries: about a second in all, for
/// an antivirus scanner or the search indexer that briefly holds a file just written.
const RENAME_TRIES: u32 = 5;
const RENAME_WAIT: Duration = Duration::from_millis(250);

/// Why [`unpack`] installed nothing. Its `Display` is a short sentence to show the user.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum UnpackError {
    /// The cancel flag was set.
    Cancelled,
    /// The file carries no payload under this magic: the wrong file, another product's setup, or
    /// a download cut short (the payload's trailer is at the very end).
    NotASetup,
    /// A damaged download, an I/O error, or an unsafe path: the error and its causes, as text.
    Failed(String),
}

impl std::fmt::Display for UnpackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("The install was cancelled."),
            Self::NotASetup => f.write_str(
                "This file is not a complete setup for this program: download it again, or check \
                 it is the right file.",
            ),
            Self::Failed(why) => write!(f, "The install failed: {why}"),
        }
    }
}

impl std::error::Error for UnpackError {}

/// Install the files `setup` (a setup exe made by [`crate::pack`], signed or not) carries under
/// the product's `magic` into `dir`, and return its manifest (the version and the file list).
/// `setup` must be seekable: save a download to disk first, then open the file.
///
/// A files-only install: no uninstaller, shortcuts, registry or logon task. All or nothing: the
/// files are written to `<dir>.ni-staging` beside `dir`, each checked against its size and
/// SHA-256 as it streams, and only then swapped in for `dir` (an existing `dir` is moved to
/// `<dir>.ni-old` and deleted once the new one is in). On an error or a cancel `dir` is left as
/// it was. That holds for errors and cancels, not for power loss: nothing is synced to disk, as
/// in the rest of the engine. A crash mid-swap leaves `<dir>.ni-old` and `<dir>.ni-staging` with
/// no `dir`: the old folder is put back first, so it is kept unless the new files go in. A
/// `<dir>.ni-old` with no staging folder beside it is a leftover (an old folder whose delete
/// failed partway), never put back, and removed at the swap.
///
/// One call per `dir` at a time: two calls for the same `dir` share its staging folder and spoil
/// each other's files. Nothing here locks; that is the caller's rule.
///
/// `progress` is called with `"Unpacking"` and the fraction of all the files' bytes written, from
/// 0.0 to 1.0, every 64 KiB; `cancel` is checked as often.
pub fn unpack<R: Read + Seek>(
    setup: &mut R,
    magic: &Magic,
    dir: &Path,
    progress: &mut dyn FnMut(&str, f64),
    cancel: &AtomicBool,
) -> Result<Manifest, UnpackError> {
    let failed = |err: anyhow::Error| UnpackError::Failed(format!("{err:#}"));
    let staging = sibling(dir, ".ni-staging").map_err(failed)?;
    let old = sibling(dir, ".ni-old").map_err(failed)?;
    if dir.is_file() {
        return Err(UnpackError::Failed(format!(
            "{} is a file, not a folder",
            dir.display()
        )));
    }
    // Only a crash between the two renames leaves both: the old folder whole, the new files
    // still in staging. Any other `old` may be half deleted, so it is never put back.
    if !dir.exists() && old.is_dir() && staging.is_dir() {
        rename_with_retry(&old, dir)
            .with_context(|| format!("putting {} back", old.display()))
            .map_err(failed)?;
    }
    let located = locate(setup, magic)
        .map_err(failed)?
        .ok_or(UnpackError::NotASetup)?;
    let total = located
        .manifest
        .files
        .iter()
        .try_fold(0u64, |sum, entry| sum.checked_add(entry.size))
        .ok_or_else(|| {
            UnpackError::Failed(
                "the setup file is damaged (its files' sizes add up to more than any disk \
                 holds): download it again"
                    .to_owned(),
            )
        })?;
    remove_if_there(&staging).map_err(failed)?;

    progress(PHASE, 0.0);
    let mut written = 0u64;
    let mut cancelled = false;
    let mut buffer = vec![0u8; CHUNK];
    let result = std::fs::create_dir_all(&staging)
        .with_context(|| format!("creating {}", staging.display()))
        .and_then(|()| {
            extract(setup, &located, |entry, reader| {
                let target = entry.target(&staging)?;
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let mut file = std::fs::File::create(&target)
                    .with_context(|| format!("creating {}", target.display()))?;
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        cancelled = true;
                        anyhow::bail!("cancelled");
                    }
                    let n = reader.read(&mut buffer)?;
                    if n == 0 {
                        return Ok(());
                    }
                    file.write_all(&buffer[..n])?;
                    written += n as u64;
                    progress(PHASE, written as f64 / total as f64);
                }
            })
        })
        .and_then(|()| {
            // A cancel after the last chunk still wins until the swap starts.
            cancelled = cancel.load(Ordering::Relaxed);
            anyhow::ensure!(!cancelled, "cancelled");
            swap_in(&staging, dir, &old)
        });
    if let Err(err) = result {
        // Best effort: a leftover staging folder is removed by the next run anyway.
        let _ = std::fs::remove_dir_all(&staging);
        return Err(if cancelled {
            UnpackError::Cancelled
        } else {
            failed(err)
        });
    }
    progress(PHASE, 1.0);
    Ok(located.manifest)
}

/// `dir` with `suffix` on its last part: a folder beside it, on the same volume so it renames.
fn sibling(dir: &Path, suffix: &str) -> anyhow::Result<PathBuf> {
    let mut name = dir
        .file_name()
        .with_context(|| format!("'{}' is not a folder to install into", dir.display()))?
        .to_owned();
    name.push(suffix);
    Ok(dir.with_file_name(name))
}

/// Remove the folder or file at `path`, if there is one: a stray file there would otherwise stop
/// every later run.
fn remove_if_there(path: &Path) -> anyhow::Result<()> {
    let removed = match std::fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => Err(err),
        Ok(metadata) if metadata.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
    };
    removed.with_context(|| format!("removing {}", path.display()))
}

/// Rename `from` to `to`, trying again for about a second: on Windows an antivirus scanner or the
/// search indexer briefly holding a new file makes a folder rename fail (os error 5). Returns the
/// last error.
fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 1;
    loop {
        match std::fs::rename(from, to) {
            Err(_) if tries < RENAME_TRIES => {
                tries += 1;
                std::thread::sleep(RENAME_WAIT);
            }
            result => return result,
        }
    }
}

/// Make `staging` `dir`, moving an existing `dir` aside to `old` first and putting it back if
/// `staging` will not move in.
fn swap_in(staging: &Path, dir: &Path, old: &Path) -> anyhow::Result<()> {
    remove_if_there(old)?;
    let had_dir = dir.exists();
    if had_dir {
        rename_with_retry(dir, old).with_context(|| {
            format!(
                "moving {} aside (is a program in it still running?)",
                dir.display()
            )
        })?;
    }
    if let Err(err) = rename_with_retry(staging, dir) {
        if had_dir {
            // Worth the retries too: without this the old version is left as `old` only, which
            // the next run puts back.
            let _ = rename_with_retry(old, dir);
        }
        return Err(err).with_context(|| format!("moving the new files into {}", dir.display()));
    }
    if had_dir {
        // The new files are in. An old folder that will not go (a file in it held open) is
        // removed by the next run.
        let _ = std::fs::remove_dir_all(old);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{setup_exe, MAGIC};
    use std::fs::File;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Bytes that span several 64 KiB chunks.
    fn big() -> Vec<u8> {
        (0..300_000u32)
            .flat_map(|n| (n % 251).to_le_bytes())
            .collect()
    }

    fn run(
        setup: &Path,
        dir: &Path,
        cancel: &AtomicBool,
    ) -> (Result<Manifest, UnpackError>, Vec<f64>) {
        let mut fractions = Vec::new();
        let result = unpack(
            &mut File::open(setup).unwrap(),
            MAGIC,
            dir,
            &mut |phase, fraction| {
                assert_eq!(phase, "Unpacking");
                fractions.push(fraction);
            },
            cancel,
        );
        (result, fractions)
    }

    fn sibling(dir: &Path, suffix: &str) -> PathBuf {
        let mut name = dir.file_name().unwrap().to_owned();
        name.push(suffix);
        dir.with_file_name(name)
    }

    /// A setup exe with one byte changed in the middle of its compressed stream.
    fn damaged_setup(temp: &Path) -> PathBuf {
        let big = big();
        let setup = setup_exe(temp, &[("a.exe", b"first file"), ("b.bin", &big)]);
        let mut bytes = std::fs::read(&setup).unwrap();
        let stream_start = crate::locate(&mut std::io::Cursor::new(&bytes), MAGIC)
            .unwrap()
            .unwrap()
            .stream_offset as usize;
        let at = (stream_start + bytes.len() - crate::TRAILER_LEN as usize) / 2;
        bytes[at] ^= 0x55;
        std::fs::write(&setup, bytes).unwrap();
        setup
    }

    /// `dir`'s entries, sorted.
    fn listing(dir: &Path) -> Vec<std::ffi::OsString> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn every_file_arrives_and_progress_runs_from_0_to_1() {
        let temp = tempfile::tempdir().unwrap();
        let big = big();
        let setup = setup_exe(
            temp.path(),
            &[
                ("a.exe", b"first"),
                ("sub/deeper/b.pdb", &big),
                ("empty.txt", b""),
            ],
        );
        let dir = temp.path().join("apps").join("1.2.3");
        let (result, fractions) = run(&setup, &dir, &AtomicBool::new(false));
        let manifest = result.unwrap();
        assert_eq!(manifest.app_version, "1.2.3");
        assert_eq!(manifest.files.len(), 3);
        assert_eq!(std::fs::read(dir.join("a.exe")).unwrap(), b"first");
        assert_eq!(
            std::fs::read(dir.join("sub").join("deeper").join("b.pdb")).unwrap(),
            big
        );
        assert_eq!(std::fs::read(dir.join("empty.txt")).unwrap(), b"");
        assert!(!dir.join("uninstall.exe").exists());
        assert!(!sibling(&dir, ".ni-staging").exists());

        assert_eq!(fractions.first(), Some(&0.0));
        assert_eq!(fractions.last(), Some(&1.0));
        assert!(
            fractions.windows(2).all(|pair| pair[0] <= pair[1]),
            "{fractions:?}"
        );
        // The big file moves the bar while it is copied, not only when it is done.
        let inside_big = fractions
            .iter()
            .filter(|&&fraction| fraction > 0.0 && fraction < 1.0)
            .count();
        assert!(inside_big >= 10, "{fractions:?}");
    }

    #[test]
    fn cancelling_partway_leaves_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let big = big();
        let setup = setup_exe(temp.path(), &[("big.bin", &big), ("after.txt", b"after")]);
        let dir = temp.path().join("app");
        let cancel = AtomicBool::new(false);
        let mut fractions = Vec::new();
        let result = unpack(
            &mut File::open(&setup).unwrap(),
            MAGIC,
            &dir,
            &mut |_, fraction| {
                fractions.push(fraction);
                if fraction > 0.0 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
            &cancel,
        );
        assert!(matches!(result, Err(UnpackError::Cancelled)), "{result:?}");
        // Stopped inside the big file, not after it.
        assert!(
            fractions.iter().all(|&fraction| fraction < 0.5),
            "{fractions:?}"
        );
        assert!(!dir.exists());
        assert!(!sibling(&dir, ".ni-staging").exists());
    }

    #[test]
    fn an_existing_dir_is_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let setup = setup_exe(temp.path(), &[("a.exe", b"new")]);
        let dir = temp.path().join("app");
        std::fs::create_dir_all(dir.join("old-only")).unwrap();
        std::fs::write(dir.join("a.exe"), b"old").unwrap();
        std::fs::write(dir.join("old-only").join("gone.txt"), b"old").unwrap();
        // Leftovers of an earlier run cut short.
        std::fs::create_dir_all(sibling(&dir, ".ni-staging")).unwrap();
        std::fs::write(sibling(&dir, ".ni-staging").join("stale"), b"x").unwrap();

        let (result, _) = run(&setup, &dir, &AtomicBool::new(false));
        result.unwrap();
        assert_eq!(std::fs::read(dir.join("a.exe")).unwrap(), b"new");
        assert!(!dir.join("old-only").exists());
        assert!(!sibling(&dir, ".ni-old").exists());
        assert!(!sibling(&dir, ".ni-staging").exists());
    }

    #[test]
    fn a_damaged_payload_fails_and_leaves_the_existing_dir_as_it_was() {
        let temp = tempfile::tempdir().unwrap();
        let setup = damaged_setup(temp.path());
        let dir = temp.path().join("app");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.exe"), b"old").unwrap();
        let (result, _) = run(&setup, &dir, &AtomicBool::new(false));
        let Err(UnpackError::Failed(why)) = result else {
            panic!("{result:?}");
        };
        assert!(!why.is_empty());
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["a.exe"]);
        assert_eq!(std::fs::read(dir.join("a.exe")).unwrap(), b"old");
        assert!(!sibling(&dir, ".ni-staging").exists());
        assert!(!sibling(&dir, ".ni-old").exists());
    }

    #[test]
    fn a_file_without_this_payload_is_not_a_setup() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("app");
        let plain = temp.path().join("plain.exe");
        std::fs::write(&plain, b"MZ just a program").unwrap();
        let (result, _) = run(&plain, &dir, &AtomicBool::new(false));
        assert!(matches!(result, Err(UnpackError::NotASetup)), "{result:?}");

        let setup = setup_exe(temp.path(), &[("a.exe", b"first")]);
        let result = unpack(
            &mut File::open(&setup).unwrap(),
            b"SMPSETUP",
            &dir,
            &mut |_, _| {},
            &AtomicBool::new(false),
        );
        assert!(matches!(result, Err(UnpackError::NotASetup)), "{result:?}");
        assert!(!dir.exists());
    }

    /// A download cut short has lost its trailer: no payload is found.
    #[test]
    fn a_truncated_setup_is_not_a_complete_setup() {
        let temp = tempfile::tempdir().unwrap();
        // Xorshift bytes, which do not compress, so the setup exe is long enough to cut.
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let big: Vec<u8> = (0..32_768)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect();
        let setup = setup_exe(temp.path(), &[("a.exe", b"first"), ("b.bin", &big)]);
        let bytes = std::fs::read(&setup).unwrap();
        assert!(bytes.len() > 10_000, "{}", bytes.len());
        std::fs::write(&setup, &bytes[..bytes.len() - 4096]).unwrap();
        let dir = temp.path().join("app");
        let (result, _) = run(&setup, &dir, &AtomicBool::new(false));
        assert_eq!(result, Err(UnpackError::NotASetup));
        assert!(!dir.exists());
        assert_eq!(
            UnpackError::NotASetup.to_string(),
            "This file is not a complete setup for this program: download it again, or check it \
             is the right file."
        );
    }

    /// What a crash between moving `dir` aside and moving the new files in leaves.
    /// That is the old version moved aside and the new files, complete, still in staging.
    fn crashed_mid_swap(temp: &Path) -> PathBuf {
        let dir = temp.join("app");
        let old = sibling(&dir, ".ni-old");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("a.exe"), b"old").unwrap();
        let staging = sibling(&dir, ".ni-staging");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("a.exe"), b"staged").unwrap();
        dir
    }

    /// A `.ni-old` with no staging folder beside it is no crash mid-swap (an old folder whose
    /// delete failed partway, then `dir` removed by the caller, say): it is not put back.
    #[test]
    fn an_old_folder_without_staging_is_not_put_back() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("app");
        let old = sibling(&dir, ".ni-old");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("half.exe"), b"half deleted").unwrap();
        let setup = setup_exe(temp.path(), &[("a.exe", b"new")]);
        let (result, _) = run(&setup, &dir, &AtomicBool::new(true));
        assert_eq!(result, Err(UnpackError::Cancelled));
        assert!(!dir.exists());
    }

    #[test]
    fn the_old_version_left_by_a_crash_is_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let dir = crashed_mid_swap(temp.path());
        let setup = setup_exe(temp.path(), &[("a.exe", b"new")]);
        let (result, _) = run(&setup, &dir, &AtomicBool::new(false));
        result.unwrap();
        assert_eq!(std::fs::read(dir.join("a.exe")).unwrap(), b"new");
        assert!(!sibling(&dir, ".ni-old").exists());
    }

    #[test]
    fn a_failed_install_after_a_crash_puts_the_old_version_back() {
        let temp = tempfile::tempdir().unwrap();
        let dir = crashed_mid_swap(temp.path());
        let (result, _) = run(&damaged_setup(temp.path()), &dir, &AtomicBool::new(false));
        assert!(matches!(result, Err(UnpackError::Failed(_))), "{result:?}");
        assert_eq!(std::fs::read(dir.join("a.exe")).unwrap(), b"old");
        assert!(!sibling(&dir, ".ni-old").exists());
    }

    #[test]
    fn a_file_where_the_folder_goes_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let setup = setup_exe(temp.path(), &[("a.exe", b"new")]);
        let dir = temp.path().join("app");
        std::fs::write(&dir, b"a file").unwrap();
        let (result, fractions) = run(&setup, &dir, &AtomicBool::new(false));
        let Err(UnpackError::Failed(why)) = result else {
            panic!("{result:?}");
        };
        assert!(why.contains("is a file, not a folder"), "{why}");
        assert_eq!(std::fs::read(&dir).unwrap(), b"a file");
        assert!(fractions.is_empty(), "{fractions:?}");
        assert_eq!(
            listing(temp.path()),
            ["app", "setup.exe", "source0", "stub.exe"]
        );
    }

    #[test]
    fn leftover_files_where_the_staging_and_old_folders_go_are_removed() {
        let temp = tempfile::tempdir().unwrap();
        let setup = setup_exe(temp.path(), &[("a.exe", b"new")]);
        let dir = temp.path().join("app");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.exe"), b"old").unwrap();
        std::fs::write(sibling(&dir, ".ni-staging"), b"stray").unwrap();
        std::fs::write(sibling(&dir, ".ni-old"), b"stray").unwrap();
        let (result, _) = run(&setup, &dir, &AtomicBool::new(false));
        result.unwrap();
        assert_eq!(std::fs::read(dir.join("a.exe")).unwrap(), b"new");
        assert!(!sibling(&dir, ".ni-staging").exists());
        assert!(!sibling(&dir, ".ni-old").exists());
    }

    /// A manifest whose sizes add up past `u64::MAX` is refused, not a panic.
    #[test]
    fn sizes_that_overflow_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let entry = |path: &str| crate::Entry {
            path: path.to_owned(),
            size: u64::MAX / 2 + 1,
            sha256: String::new(),
        };
        let manifest = Manifest {
            format: crate::FORMAT,
            app_version: "1.2.3".to_owned(),
            dict_size: crate::DICT_SIZE,
            stub_sha256: String::new(),
            stub_signature: None,
            files: vec![entry("a.exe"), entry("b.exe")],
        };
        let json = serde_json::to_vec(&manifest).unwrap();
        let stub = b"MZ stub";
        let mut bytes = stub.to_vec();
        bytes.extend_from_slice(&(json.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&json);
        bytes.resize(bytes.len().next_multiple_of(8), 0);
        let payload_len = (bytes.len() - stub.len()) as u64;
        bytes.extend_from_slice(&crate::trailer(MAGIC, stub.len() as u64, payload_len));
        let setup = temp.path().join("setup.exe");
        std::fs::write(&setup, bytes).unwrap();

        let dir = temp.path().join("app");
        let (result, _) = run(&setup, &dir, &AtomicBool::new(false));
        assert!(matches!(result, Err(UnpackError::Failed(_))), "{result:?}");
        assert!(!dir.exists());
        assert!(!sibling(&dir, ".ni-staging").exists());
    }

    /// The last check before the swap: a cancel after every byte is written still installs
    /// nothing.
    #[test]
    fn a_cancel_after_the_last_byte_installs_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let setup = setup_exe(temp.path(), &[("a.exe", b"first")]);
        let dir = temp.path().join("app");
        let cancel = AtomicBool::new(false);
        let result = unpack(
            &mut File::open(&setup).unwrap(),
            MAGIC,
            &dir,
            &mut |_, fraction| {
                if fraction == 1.0 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
            &cancel,
        );
        assert_eq!(result, Err(UnpackError::Cancelled));
        assert!(!dir.exists());
        assert!(!sibling(&dir, ".ni-staging").exists());
    }

    #[test]
    fn an_empty_payload_installs_an_empty_folder() {
        let temp = tempfile::tempdir().unwrap();
        let setup = setup_exe(temp.path(), &[]);
        let dir = temp.path().join("app");
        let (result, fractions) = run(&setup, &dir, &AtomicBool::new(false));
        assert!(result.unwrap().files.is_empty());
        assert_eq!(fractions, [0.0, 1.0]);
        assert!(listing(&dir).is_empty());
    }

    /// A program still running from `dir` holds a file in it open: Windows will not move the
    /// folder, so after the retries the install fails and `dir` is as it was.
    #[cfg(windows)]
    #[test]
    fn a_file_held_open_in_the_dir_fails_and_changes_nothing() {
        use std::os::windows::fs::OpenOptionsExt;
        let temp = tempfile::tempdir().unwrap();
        let setup = setup_exe(temp.path(), &[("a.exe", b"new")]);
        let dir = temp.path().join("app");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.exe"), b"old").unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(dir.join("a.exe"))
            .unwrap();
        let (result, _) = run(&setup, &dir, &AtomicBool::new(false));
        drop(held);
        assert!(matches!(result, Err(UnpackError::Failed(_))), "{result:?}");
        assert_eq!(listing(&dir), ["a.exe"]);
        assert_eq!(std::fs::read(dir.join("a.exe")).unwrap(), b"old");
        assert!(!sibling(&dir, ".ni-staging").exists());
        assert!(!sibling(&dir, ".ni-old").exists());
    }
}
