//! ni-pack: a setup exe from a setup stub and a folder of files. Every file under the folder goes
//! into the payload at its path relative to the folder, and the Noto font's license
//! (`Noto-LICENSE-OFL.txt`, SIL OFL 1.1) goes in beside them, as every setup exe made with the
//! engine carries the font (README, "Ship the font's license"); a folder with its own copy keeps
//! that one. The magic is the rust-apps family's ([`ni_payload::RUST_APPS_MAGIC`]) unless one is
//! given.
//!
//! `ni-pack --uninstaller <setup.exe> --out <uninstall.exe>` writes out the uninstaller a setup
//! exe would install, after checking the whole payload ([`write_uninstaller`]): a release build
//! checks its signature with it.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context};
use ni_payload::Magic;

/// The font license's name in the payload.
pub const NOTO_LICENSE: &str = "Noto-LICENSE-OFL.txt";
const NOTO_LICENSE_TEXT: &[u8] =
    include_bytes!("../../ni-installer/assets/fonts/Noto-LICENSE-OFL.txt");

pub const USAGE: &str = "usage: ni-pack --stub <ni-setup.exe> --dir <folder of files to install> \
                         --version <version> --out <setup.exe> [--magic <8 ASCII characters>]\n\
                         \x20      ni-pack --uninstaller <setup.exe> --out <uninstall.exe> \
                         [--magic <8 ASCII characters>]";

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Pack(Options),
    /// Write out the uninstaller `setup` would install.
    Uninstaller {
        setup: PathBuf,
        out: PathBuf,
        magic: Magic,
    },
}

/// What to pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub stub: PathBuf,
    pub dir: PathBuf,
    pub version: String,
    pub out: PathBuf,
    pub magic: Magic,
}

/// The command from the command line after the program's name, or why not (with [`USAGE`]).
pub fn parse_command(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let args: Vec<String> = args.into_iter().collect();
    if !args.iter().any(|arg| arg == "--uninstaller") {
        return parse_args(args).map(Command::Pack);
    }
    let (mut setup, mut out) = (None, None);
    let mut magic = ni_payload::RUST_APPS_MAGIC;
    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        let mut value = || {
            args.next()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("{flag} needs a value\n{USAGE}"))
        };
        match flag.as_str() {
            "--uninstaller" => setup = Some(PathBuf::from(value()?)),
            "--out" => out = Some(PathBuf::from(value()?)),
            "--magic" => magic = parse_magic(&value()?)?,
            other => return Err(format!("{other} is not an option here\n{USAGE}")),
        }
    }
    Ok(Command::Uninstaller {
        setup: setup.ok_or_else(|| format!("--uninstaller needs a value\n{USAGE}"))?,
        out: out.ok_or_else(|| format!("--out is required\n{USAGE}"))?,
        magic,
    })
}

fn parse_magic(given: &str) -> Result<Magic, String> {
    given
        .as_bytes()
        .try_into()
        .ok()
        .filter(|_| given.is_ascii())
        .ok_or_else(|| format!("--magic must be 8 ASCII characters, not {given:?}"))
}

/// The packing options from the command line after the program's name, or why not (with
/// [`USAGE`]).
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
            "--magic" => magic = parse_magic(&value()?)?,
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

/// Check `setup`'s whole payload, then write the uninstaller it would install (its stub, signed
/// if the stub was) to `out`.
pub fn write_uninstaller(setup: &Path, magic: &Magic, out: &Path) -> anyhow::Result<()> {
    let mut exe =
        std::fs::File::open(setup).with_context(|| format!("opening {}", setup.display()))?;
    let located = ni_payload::locate(&mut exe, magic)?
        .with_context(|| format!("{} carries no payload under this magic", setup.display()))?;
    ni_payload::verify(&mut exe, &located)?;
    let mut stub = Vec::new();
    ni_payload::copy_stub(&mut exe, &located, &mut stub)?;
    std::fs::write(out, stub).with_context(|| format!("writing {}", out.display()))
}

#[cfg(test)]
mod tests;
