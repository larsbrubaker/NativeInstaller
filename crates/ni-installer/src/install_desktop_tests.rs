// Tests for `install.rs`, `uninstall.rs` and `previous.rs` with a desktop app's capabilities of
// `extras.rs` turned on for the sample product: no logon task, file types, and taking over from
// the Inno Setup install it replaces. The bench is `install_tests.rs`'s.

use super::tests::{bench, job, run, Bench, FILES};
use super::*;
use crate::extras::FileType;
use crate::uninstall::uninstall;

const SDOC: FileType = FileType {
    extension: ".sdoc",
    prog_id: "Sample.sdoc",
    description: "Sample Design",
};
const STL: FileType = FileType {
    extension: ".stl",
    prog_id: "Sample.stl",
    description: "STL Model",
};

/// The sample as a desktop app: no logon task and no data folder.
fn desktop_app() -> Bench {
    let mut bench = bench(&FILES);
    bench.spec.extras.no_logon_task = true;
    bench.spec.data_dir = None;
    bench
}

fn remove(bench: &mut Bench, dir: &Path) {
    uninstall(
        &bench.spec,
        dir,
        &mut bench.fake,
        &mut Output::stdout(),
        &mut |_, _| {},
    )
    .unwrap();
}

/// A desktop app registers no logon task (a stale one goes) and records no account, which
/// nothing would use; its step still runs, and with no one signed in nothing needs attention.
#[test]
fn a_desktop_app_has_no_logon_task_and_no_account() {
    for console_user in [Some(r"PC\floor".to_owned()), None] {
        let mut bench = desktop_app();
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = std::sync::Arc::clone(&ran);
        bench.spec.post_install = Box::new(move |_, _| {
            seen.store(true, std::sync::atomic::Ordering::SeqCst);
            true
        });
        let mut job = job(&bench);
        job.data_dir = None;
        job.console_user = console_user;
        let (result, lines) = run(&mut bench, &job);
        assert_eq!(result.unwrap(), Installed::default(), "{lines:?}");
        assert_eq!(bench.fake.calls, ["stop", "remove logon task"]);
        assert!(bench.fake.task.is_none() && bench.fake.stored_account.is_none());
        assert!(ran.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!lines.iter().any(|l| l.starts_with("ERROR")), "{lines:?}");
    }

    // With a data folder, the account it is opened to is still recorded; still no task.
    let mut bench = bench(&FILES);
    bench.spec.extras.no_logon_task = true;
    let job = job(&bench);
    run(&mut bench, &job).0.unwrap();
    assert!(bench.fake.task.is_none());
    assert_eq!(
        bench.fake.stored_account.as_deref(),
        Some(r"S-1-5-21-fake-PC\floor")
    );
    assert!(bench.fake.calls.contains(&"remove logon task".to_owned()));
}

/// Its file types are registered for the installed app exe and removed on uninstall; a product
/// without any touches no file type.
#[test]
fn file_types_are_registered_and_removed_again() {
    let mut bench = desktop_app();
    bench.spec.extras.file_types = &[SDOC, STL];
    let mut job = job(&bench);
    job.data_dir = None;
    run(&mut bench, &job).0.unwrap();
    let app = job.dir.join("sample-app.exe");
    assert_eq!(
        bench.fake.file_types,
        [
            format!(".sdoc=Sample.sdoc {}", app.display()),
            format!(".stl=Sample.stl {}", app.display()),
        ]
    );
    bench.fake.calls.clear();
    remove(&mut bench, &job.dir);
    assert!(bench.fake.file_types.is_empty());
    assert!(bench
        .fake
        .calls
        .contains(&"unregister file types".to_owned()));

    let mut plain = self::bench(&FILES);
    let job = self::job(&plain);
    run(&mut plain, &job).0.unwrap();
    remove(&mut plain, &job.dir);
    assert!(!plain.fake.calls.iter().any(|c| c.contains("file types")));
}

const THUMBNAILS: crate::thumbnail::ThumbnailHandler = crate::thumbnail::ThumbnailHandler {
    clsid: "{6F0A9D2E-3B1C-4E5A-9C7D-1A2B3C4D5E6F}",
    dll: "sample_thumbnails.dll",
    description: "Sample Thumbnail Handler",
    extensions: &[".sdoc", ".stl"],
};

/// The thumbnail handler is registered for the installed DLL (Explorer told once, with the file
/// types), registered afresh by an upgrade, and removed on uninstall, where another app's
/// handler for one of its extensions stays; a product without one writes nothing.
#[test]
fn a_thumbnail_handler_is_registered_and_removed_again() {
    let mut bench = desktop_app();
    bench.spec.extras.file_types = &[SDOC];
    bench.spec.extras.thumbnail_handler = Some(THUMBNAILS);
    let mut job = job(&bench);
    job.data_dir = None;
    run(&mut bench, &job).0.unwrap();
    run(&mut bench, &job).0.unwrap();
    let class = format!(r"SOFTWARE\Classes\CLSID\{}", THUMBNAILS.clsid);
    let registry = &bench.fake.registry;
    assert_eq!(
        registry.get(&format!(r"{class}\InprocServer32"), ""),
        Some(
            job.dir
                .join("sample_thumbnails.dll")
                .display()
                .to_string()
                .as_str()
        )
    );
    for ext in THUMBNAILS.extensions {
        let key = crate::thumbnail::shellex_key(ext);
        assert_eq!(registry.get(&key, ""), Some(THUMBNAILS.clsid));
    }
    let told = |calls: &[String]| {
        calls
            .iter()
            .filter(|c| *c == "associations changed")
            .count()
    };
    assert_eq!(told(&bench.fake.calls), 2, "{:?}", bench.fake.calls);

    // Another app took .stl's thumbnails since.
    let other = "{11111111-2222-3333-4444-555555555555}";
    let stl = crate::thumbnail::shellex_key(".stl");
    crate::thumbnail::Registry::set_string(&mut bench.fake.registry, &stl, "", other).unwrap();
    bench.fake.calls.clear();
    remove(&mut bench, &job.dir);
    let registry = &bench.fake.registry;
    assert!(!registry.has_key(&class));
    assert!(!registry.has_key(&crate::thumbnail::shellex_key(".sdoc")));
    assert_eq!(registry.get(&stl, ""), Some(other));
    assert_eq!(told(&bench.fake.calls), 1, "{:?}", bench.fake.calls);
    let unregistered = bench
        .fake
        .calls
        .iter()
        .position(|c| c == "unregister thumbnail handler");
    assert!(unregistered.is_some(), "{:?}", bench.fake.calls);

    let mut plain = self::bench(&FILES);
    let job = self::job(&plain);
    run(&mut plain, &job).0.unwrap();
    remove(&mut plain, &job.dir);
    assert!(plain.fake.registry.keys.is_empty());
    assert!(!plain
        .fake
        .calls
        .iter()
        .any(|c| c.contains("thumbnail") || c == "associations changed"));
}

/// An Inno Setup install in the same folder is taken over: its uninstaller, its files and what
/// this install did not put in its folders go, then the emptied folders; what this install put
/// there stays.
#[test]
fn an_earlier_installers_files_and_folders_go_but_not_this_installs() {
    let files: [(&str, &[u8]); 3] = [
        ("sample-app.exe", b"app v2"),
        ("OldData/fonts/a.ttf", b"font v2"),
        ("sample_app.pdb", b"symbols v2"),
    ];
    let mut bench = bench(&files);
    bench.spec.extras.obsolete_files = &["unins000.exe", "Sample.dll"];
    bench.spec.extras.obsolete_dirs = &["plugins", r"OldData", "../outside", "missing"];
    let job = job(&bench);
    let old = |rel: &str| {
        let path = job.dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"inno").unwrap();
    };
    for rel in [
        "unins000.exe",
        "Sample.dll",
        "plugins/legacy/native/old.dll",
        "OldData/fonts/a.ttf",
        "OldData/fonts/old.ttf",
        "OldData/lang/de.txt",
    ] {
        old(rel);
    }
    let outside = bench.dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("keep.txt"), b"keep").unwrap();

    let (result, lines) = run(&mut bench, &job);
    result.unwrap();
    assert!(!job.dir.join("unins000.exe").exists() && !job.dir.join("Sample.dll").exists());
    assert!(!job.dir.join("plugins").exists(), "emptied, then removed");
    let fonts = job.dir.join("OldData").join("fonts");
    assert_eq!(std::fs::read(fonts.join("a.ttf")).unwrap(), b"font v2");
    assert!(!fonts.join("old.ttf").exists());
    assert!(!job.dir.join("OldData").join("lang").exists());
    assert!(
        outside.join("keep.txt").exists(),
        "never outside the install dir"
    );
    assert!(
        lines.contains(&"removed 2 file(s) in OldData, which an earlier installer left".into()),
        "{lines:?}"
    );
}

/// A junction in (or as) a folder the earlier installer left is never followed: what it points
/// at stays.
#[cfg(windows)]
#[test]
fn a_junction_in_an_obsolete_folder_is_never_followed() {
    let mut bench = bench(&FILES);
    bench.spec.extras.obsolete_dirs = &["runtimes", "linked"];
    let job = job(&bench);
    let target = bench.dir.path().join("precious");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("keep.txt"), b"keep").unwrap();
    let runtimes = job.dir.join("runtimes");
    std::fs::create_dir_all(&runtimes).unwrap();
    std::fs::write(runtimes.join("old.dll"), b"inno").unwrap();
    let junction = |link: &Path| {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(&target)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    };
    junction(&runtimes.join("link"));
    junction(&job.dir.join("linked"));

    run(&mut bench, &job).0.unwrap();
    assert!(target.join("keep.txt").exists());
    assert!(!runtimes.join("old.dll").exists());
}

/// Another installer's leftover that can't be deleted now stays where it is: it is never
/// scheduled to go at the next restart, which would resolve its path again, as SYSTEM, after a
/// user who can write in the install dir had swapped a folder on it for a junction.
#[cfg(windows)]
#[test]
fn a_leftover_in_use_is_left_not_deleted_at_restart() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut bench = bench(&FILES);
    bench.spec.extras.obsolete_files = &["unins000.exe"];
    bench.spec.extras.obsolete_dirs = &["runtimes"];
    let job = job(&bench);
    let runtimes = job.dir.join("runtimes");
    std::fs::create_dir_all(&runtimes).unwrap();
    let (unins, dll) = (job.dir.join("unins000.exe"), runtimes.join("old.dll"));
    std::fs::write(&unins, b"inno").unwrap();
    std::fs::write(&dll, b"inno").unwrap();
    // Open without FILE_SHARE_DELETE, as a running program holds its files.
    let hold = |path: &Path| {
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(path)
            .unwrap()
    };
    let (_unins, _dll) = (hold(&unins), hold(&dll));

    let (result, lines) = run(&mut bench, &job);
    result.unwrap();
    assert!(unins.exists() && dll.exists());
    assert!(
        !bench.fake.calls.iter().any(|c| c.starts_with("at restart")),
        "{:?}",
        bench.fake.calls
    );
    assert!(
        lines.iter().any(|l| l.starts_with("left ")
            && l.contains("unins000.exe")
            && l.contains("could not be deleted")),
        "{lines:?}"
    );
}

/// The earlier installer's shortcuts go (with their folder once empty) before this install adds
/// its own, which may have the same name; its Apps & Features entry goes. Only `.lnk` files in
/// the Start menu or on the desktop.
#[test]
fn an_earlier_installers_shortcuts_and_entry_go() {
    let mut bench = bench(&FILES);
    let key = "{11111111-2222-4333-8444-555555555555}_is1";
    bench.spec.extras.previous_entry = Some(key);
    bench.spec.extras.previous_shortcuts = &[
        (Folder::Programs, r"Sample Old\Sample App.lnk"),
        (Folder::Programs, r"Sample Old\Uninstall Sample App.lnk"),
        (Folder::Programs, r"Sample App\Sample App.lnk"),
        (Folder::Desktop, "Sample App.lnk"),
        (Folder::Desktop, "notes.txt"),
        (Folder::Desktop, r"..\elsewhere.lnk"),
    ];
    bench.fake.previous_entries = vec![key.to_owned()];
    let (programs, desktop) = (bench.fake.programs.clone(), bench.fake.desktop.clone());
    let make = |path: PathBuf| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"old").unwrap();
        path
    };
    let old_folder = programs.join("Sample Old");
    make(old_folder.join("Sample App.lnk"));
    make(old_folder.join("Uninstall Sample App.lnk"));
    make(programs.join("Sample App").join("Sample App.lnk"));
    make(desktop.join("Sample App.lnk"));
    let notes = make(desktop.join("notes.txt"));
    let elsewhere = make(bench.dir.path().join("elsewhere.lnk"));
    let job = job(&bench);

    let (result, lines) = run(&mut bench, &job);
    result.unwrap();
    assert!(!old_folder.exists(), "emptied, then removed");
    assert!(notes.exists() && elsewhere.exists());
    // This install's own shortcuts, made after.
    assert_eq!(
        std::fs::read(programs.join("Sample App").join("Sample App.lnk")).unwrap(),
        b"lnk"
    );
    assert_eq!(
        std::fs::read(desktop.join("Sample App.lnk")).unwrap(),
        b"lnk"
    );
    assert!(bench.fake.previous_entries.is_empty());
    assert!(lines.contains(&format!(
        "removed the earlier installer's Apps & Features entry {key}"
    )));

    // Off, nothing of another installer's is looked for.
    let mut plain = self::bench(&FILES);
    let job = self::job(&plain);
    run(&mut plain, &job).0.unwrap();
    assert!(!plain.fake.calls.iter().any(|c| c.contains("previous")));
}

/// Every progress step of an install, deduplicated in order: what the progress page shows.
fn steps(bench: &mut Bench, job: &Job) -> Vec<String> {
    let mut steps: Vec<String> = Vec::new();
    let setup = Setup {
        spec: &bench.spec,
        exe: &bench.exe,
        located: &bench.located,
    };
    install(
        &setup,
        job,
        &mut bench.fake,
        &mut Output::stdout(),
        &mut |_, step| {
            if steps.last().map(String::as_str) != Some(step) {
                steps.push(step.to_owned());
            }
        },
    )
    .unwrap();
    steps
}

/// A desktop app's progress page names it as its user does and says nothing of a logon task;
/// a program that runs all day keeps its wording.
#[test]
fn the_progress_steps_speak_of_a_desktop_app_by_name() {
    let mut desktop = desktop_app();
    let mut desktop_job = job(&desktop);
    desktop_job.data_dir = None;
    let desktop_steps = steps(&mut desktop, &desktop_job);
    assert!(
        desktop_steps.contains(&"Closing Sample App".to_owned())
            && desktop_steps.contains(&"Setting up Sample App".to_owned()),
        "{desktop_steps:?}"
    );
    assert!(
        !desktop_steps
            .iter()
            .any(|s| s.contains("logon") || s.contains("the sample")),
        "{desktop_steps:?}"
    );

    let mut service = bench(&FILES);
    let service_job = job(&service);
    assert_eq!(
        steps(&mut service, &service_job),
        [
            "Checking the setup file",
            "Stopping Sample App",
            "Copying files",
            "Replacing the old version",
            "Setting up the data folder",
            "Adding the shortcuts",
            "Starting the sample at logon",
            "Done",
        ]
    );
    let mut no_folder = bench(&FILES);
    no_folder.spec.data_dir = None;
    let mut no_folder_job = job(&no_folder);
    no_folder_job.data_dir = None;
    assert!(steps(&mut no_folder, &no_folder_job).contains(&"Setting up the sample".to_owned()));
}
