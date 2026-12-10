//! ni-pack: a setup exe from a setup stub and a folder of files. Every file under the folder goes
//! into the payload at its path relative to the folder, and the Noto font's license
//! (`Noto-LICENSE-OFL.txt`, SIL OFL 1.1) goes in beside them, as every setup exe made with the
//! engine carries the font (README, "Ship the font's license"); a folder with its own copy keeps
//! that one. The magic is the rust-apps family's ([`ni_payload::RUST_APPS_MAGIC`]) unless one is
//! given.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context};
use ni_payload::Magic;

/// The font license's name in the payload.
pub const NOTO_LICENSE: &str = "Noto-LICENSE-OFL.txt";
const NOTO_LICENSE_TEXT: &[u8] =
    include_bytes!("../../ni-installer/assets/fonts/Noto-LICENSE-OFL.txt");

pub const USAGE: &str = "usage: ni-pack --stub <ni-setup.exe> --dir <folder of files to install> \
                         --version <version> --out <setup.exe> [--magic <8 ASCII characters>]";

/// What to pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub stub: PathBuf,
    pub dir: PathBuf,
    pub version: String,
    pub out: PathBuf,
    pub magic: Magic,
}

/// The options from the command line after the program's name, or why not (with [`USAGE`]).
pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Options, String> {
    let (mut stub, mut dir, mut version, mut out) = (None, None, None, None);
    let mut magic = ni_payload::RUST_APPS_MAGIC;
    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        let mut value = || {
            args.next()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("{flag} needs a value\n{USAGE}"))
        };
        match flag.as_str() {
            "--stub" => stub = Some(PathBuf::from(value()?)),
            "--dir" => dir = Some(PathBuf::from(value()?)),
            "--version" => version = Some(value()?),
            "--out" => out = Some(PathBuf::from(value()?)),
            "--magic" => {
                let given = value()?;
                magic = given
                    .as_bytes()
                    .try_into()
                    .ok()
                    .filter(|_| given.is_ascii())
                    .ok_or_else(|| format!("--magic must be 8 ASCII characters, not {given:?}"))?;
            }
            other => return Err(format!("{other} is not an option\n{USAGE}")),
        }
    }
    let missing = |name: &str| format!("--{name} is required\n{USAGE}");
    Ok(Options {
        stub: stub.ok_or_else(|| missing("stub"))?,
        dir: dir.ok_or_else(|| missing("dir"))?,
        version: version.ok_or_else(|| missing("version"))?,
        out: out.ok_or_else(|| missing("out"))?,
        magic,
    })
}

/// Every file under `dir`, as `(path in the payload with / between parts, file on disk)`, sorted
/// by that path so the same folder always packs the same way. A link (or anything else not a
/// plain file or folder) is refused: a payload holds files.
pub fn files_in(dir: &Path) -> anyhow::Result<Vec<(String, PathBuf)>> {
    let mut files = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let entries =
            std::fs::read_dir(&folder).with_context(|| format!("reading {}", folder.display()))?;
        for entry in entries {
            let path = entry?.path();
            let kind = std::fs::symlink_metadata(&path)?.file_type();
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file() {
                let relative = path.strip_prefix(dir)?;
                let parts: Vec<String> = relative
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy().into_owned())
                    .collect();
                files.push((parts.join("/"), path));
            } else {
                bail!(
                    "{} is a link, not a file: pack the file itself",
                    path.display()
                );
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Pack `options.dir`'s files and the font license onto the stub as `options.out`. The paths
/// packed, in payload order.
pub fn pack(options: &Options) -> anyhow::Result<Vec<String>> {
    let mut files = files_in(&options.dir)?;
    if files.is_empty() {
        bail!("{} holds no files to install", options.dir.display());
    }
    let scratch = tempfile::tempdir().context("making a scratch folder for the font license")?;
    // Any letter case: Windows would install two names for the same file over each other.
    if !files
        .iter()
        .any(|(path, _)| path.eq_ignore_ascii_case(NOTO_LICENSE))
    {
        let license = scratch.path().join(NOTO_LICENSE);
        std::fs::write(&license, NOTO_LICENSE_TEXT)?;
        files.push((NOTO_LICENSE.to_owned(), license));
    }
    ni_payload::pack(
        &options.stub,
        &files,
        &options.version,
        &options.magic,
        &options.out,
    )?;
    Ok(files.into_iter().map(|(path, _)| path).collect())
}

#[cfg(test)]
mod tests;
