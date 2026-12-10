// Tests for ni-pack: the command line, and a folder packed onto a stub and got back whole with
// `ni_payload::unpack`, the font license with it.

use std::sync::atomic::AtomicBool;

use super::*;

fn args(line: &[&str]) -> Result<Options, String> {
    parse_args(line.iter().map(|s| s.to_string()))
}

#[test]
fn the_command_line_names_everything_and_the_magic_defaults() {
    let options = args(&[
        "--stub",
        "ni-setup.exe",
        "--dir",
        "dist/notewell",
        "--version",
        "0.1.0",
        "--out",
        "setup.exe",
    ])
    .unwrap();
    assert_eq!(
        options,
        Options {
            stub: "ni-setup.exe".into(),
            dir: "dist/notewell".into(),
            version: "0.1.0".into(),
            out: "setup.exe".into(),
            magic: ni_payload::RUST_APPS_MAGIC,
        }
    );
    let options = args(&[
        "--magic",
        "SMPSETUP",
        "--stub",
        "s",
        "--dir",
        "d",
        "--version",
        "1",
        "--out",
        "o",
    ])
    .unwrap();
    assert_eq!(&options.magic, b"SMPSETUP");

    for (line, says) in [
        (
            &["--stub", "s", "--dir", "d", "--version", "1"][..],
            "--out is required",
        ),
        (&["--stub"][..], "--stub needs a value"),
        (&["--magic", "SHORT"][..], "--magic must be 8"),
        (&["--magic", "ÄBCDEFG"][..], "--magic must be 8"),
        (&["stray"][..], "stray is not an option"),
    ] {
        let problem = args(line).unwrap_err();
        assert!(problem.contains(says), "{line:?}: {problem}");
    }
}

/// A folder (a subfolder too) packed onto a dummy stub installs again with `unpack`: every file
/// with its bytes, and the font license beside them.
#[test]
fn a_packed_folder_unpacks_whole_with_the_font_license() {
    let work = tempfile::tempdir().unwrap();
    let dir = work.path().join("notewell");
    std::fs::create_dir_all(dir.join("assets/fonts")).unwrap();
    std::fs::write(dir.join("notewell.exe"), b"the app").unwrap();
    std::fs::write(dir.join("README.md"), b"# Notewell").unwrap();
    std::fs::write(dir.join("assets/fonts/mono.ttf"), b"a font").unwrap();
    let stub = work.path().join("ni-setup.exe");
    std::fs::write(&stub, b"not a PE file, which pack takes as it is").unwrap();
    let out = work.path().join("notewell-setup.exe");
    let options = Options {
        stub,
        dir: dir.clone(),
        version: "0.1.0".into(),
        out: out.clone(),
        magic: ni_payload::RUST_APPS_MAGIC,
    };
    let packed = pack(&options).unwrap();
    assert_eq!(
        packed,
        [
            "README.md",
            "assets/fonts/mono.ttf",
            "notewell.exe",
            NOTO_LICENSE
        ]
    );

    let installed = work.path().join("installed");
    let manifest = ni_payload::unpack(
        &mut std::fs::File::open(&out).unwrap(),
        &ni_payload::RUST_APPS_MAGIC,
        &installed,
        &mut |_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(manifest.app_version, "0.1.0");
    for path in ["README.md", "assets/fonts/mono.ttf", "notewell.exe"] {
        assert_eq!(
            std::fs::read(installed.join(path)).unwrap(),
            std::fs::read(dir.join(path)).unwrap(),
            "{path}"
        );
    }
    let license = std::fs::read_to_string(installed.join(NOTO_LICENSE)).unwrap();
    assert!(license.contains("SIL Open Font License"), "{license}");
    // The OFL goes with the font's copyright notice: Noto Sans's name table's, verbatim.
    assert!(
        license.contains("Copyright 2015 Google Inc. All Rights Reserved."),
        "{license}"
    );

    // Another magic's setup is not this one.
    let err = ni_payload::unpack(
        &mut std::fs::File::open(&out).unwrap(),
        b"SMPSETUP",
        &work.path().join("other"),
        &mut |_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap_err();
    assert_eq!(err, ni_payload::UnpackError::NotASetup);
}

/// A folder with its own copy of the license keeps it, packed once; an empty folder is refused.
#[test]
fn a_folders_own_license_is_kept_and_an_empty_folder_refused() {
    let work = tempfile::tempdir().unwrap();
    let dir = work.path().join("app");
    std::fs::create_dir(&dir).unwrap();
    let stub = work.path().join("stub.exe");
    std::fs::write(&stub, b"stub").unwrap();
    let mut options = Options {
        stub,
        dir: dir.clone(),
        version: "1.0.0".into(),
        out: work.path().join("setup.exe"),
        magic: ni_payload::RUST_APPS_MAGIC,
    };
    let err = pack(&options).unwrap_err().to_string();
    assert!(err.contains("holds no files"), "{err}");

    std::fs::write(dir.join("app.exe"), b"app").unwrap();
    std::fs::write(dir.join(NOTO_LICENSE), b"the folder's own copy").unwrap();
    assert_eq!(pack(&options).unwrap(), [NOTO_LICENSE, "app.exe"]);
    let installed = work.path().join("installed");
    ni_payload::unpack(
        &mut std::fs::File::open(&options.out).unwrap(),
        &ni_payload::RUST_APPS_MAGIC,
        &installed,
        &mut |_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(installed.join(NOTO_LICENSE)).unwrap(),
        b"the folder's own copy"
    );

    options.dir = work.path().join("missing");
    assert!(pack(&options).is_err());
}

/// The folder's copy counts whatever its letter case (Windows file names ignore it): the payload
/// holds one license, not two names for the same file.
#[test]
fn a_folders_license_in_another_case_is_not_doubled() {
    let work = tempfile::tempdir().unwrap();
    let dir = work.path().join("app");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("app.exe"), b"app").unwrap();
    std::fs::write(dir.join("noto-license-ofl.txt"), b"the folder's own copy").unwrap();
    let stub = work.path().join("stub.exe");
    std::fs::write(&stub, b"stub").unwrap();
    let options = Options {
        stub,
        dir,
        version: "1.0.0".into(),
        out: work.path().join("setup.exe"),
        magic: ni_payload::RUST_APPS_MAGIC,
    };
    assert_eq!(pack(&options).unwrap(), ["app.exe", "noto-license-ofl.txt"]);
}

/// A link in the folder is refused, never followed: a payload holds files. On Windows a
/// junction, which any account may make (a file symlink needs a privilege).
#[test]
fn a_link_in_the_folder_is_refused() {
    let work = tempfile::tempdir().unwrap();
    let dir = work.path().join("app");
    let elsewhere = work.path().join("elsewhere");
    std::fs::create_dir(&dir).unwrap();
    std::fs::create_dir(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("secret.txt"), b"not the app's").unwrap();
    std::fs::write(dir.join("app.exe"), b"app").unwrap();
    let link = dir.join("linked");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&elsewhere)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
    let err = files_in(&dir).unwrap_err().to_string();
    assert!(err.contains("is a link"), "{err}");
}

#[test]
fn the_uninstaller_command_line() {
    let command = |line: &[&str]| parse_command(line.iter().map(|s| s.to_string()));
    assert_eq!(
        command(&["--uninstaller", "setup.exe", "--out", "uninstall.exe"]).unwrap(),
        Command::Uninstaller {
            setup: "setup.exe".into(),
            out: "uninstall.exe".into(),
            magic: ni_payload::RUST_APPS_MAGIC,
        }
    );
    assert!(matches!(
        command(&["--stub", "s", "--dir", "d", "--version", "1", "--out", "o"]).unwrap(),
        Command::Pack(_)
    ));
    for (line, says) in [
        (&["--uninstaller", "setup.exe"][..], "--out is required"),
        (
            &["--uninstaller", "s", "--out", "o", "--dir", "d"][..],
            "--dir is not an option here",
        ),
        (
            &["--uninstaller", "s", "--out", "o", "--magic", "short"][..],
            "8 ASCII characters",
        ),
    ] {
        let problem = command(line).unwrap_err();
        assert!(problem.contains(says), "{line:?}: {problem}");
    }
}

/// The uninstaller written out of a setup exe is its stub; a damaged setup exe writes nothing.
#[test]
fn a_setup_exes_uninstaller_is_written_out() {
    let work = tempfile::tempdir().unwrap();
    let dir = work.path().join("app");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("app.exe"), b"the app").unwrap();
    let stub = work.path().join("ni-setup.exe");
    std::fs::write(&stub, b"not a PE file, which pack takes as it is").unwrap();
    let setup = work.path().join("setup.exe");
    let options = Options {
        stub: stub.clone(),
        dir,
        version: "0.1.0".into(),
        out: setup.clone(),
        magic: ni_payload::RUST_APPS_MAGIC,
    };
    pack(&options).unwrap();
    let out = work.path().join("uninstall.exe");
    write_uninstaller(&setup, &ni_payload::RUST_APPS_MAGIC, &out).unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), std::fs::read(&stub).unwrap());

    let mut damaged = std::fs::read(&setup).unwrap();
    damaged[2] ^= 0x01;
    std::fs::write(&setup, damaged).unwrap();
    let out = work.path().join("damaged-uninstall.exe");
    let err = write_uninstaller(&setup, &ni_payload::RUST_APPS_MAGIC, &out).unwrap_err();
    assert!(format!("{err:#}").contains("does not match"), "{err:#}");
    assert!(!out.exists());
    assert!(write_uninstaller(&stub, b"SMPSETUP", &out).is_err());
}
