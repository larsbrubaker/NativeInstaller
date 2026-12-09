// Tests for `install.rs`: real setup exes packed by `ni-payload` into a temp dir, installed for
// the sample product (`spec::sample`) against the recording `platform::fake::Fake`. `bench`,
// `job` and `run` are shared with `uninstall.rs`'s tests.

use super::*;
use crate::platform::fake::Fake;
use crate::spec::sample;

pub struct Bench {
    pub dir: tempfile::TempDir,
    pub spec: InstallerSpec,
    pub exe: PathBuf,
    pub located: Located,
    pub fake: Fake,
}

pub fn bench(files: &[(&str, &[u8])]) -> Bench {
    let spec = sample();
    let dir = tempfile::tempdir().unwrap();
    let sources = dir.path().join("sources");
    std::fs::create_dir_all(&sources).unwrap();
    let stub = sources.join("stub.exe");
    std::fs::write(&stub, b"MZ uninstaller").unwrap();
    let mut list = Vec::new();
    for (index, (path, bytes)) in files.iter().enumerate() {
        let source = sources.join(index.to_string());
        std::fs::write(&source, bytes).unwrap();
        list.push((path.to_string(), source));
    }
    let exe = dir.path().join("setup.exe");
    ni_payload::pack(&stub, &list, "9.9.9", &spec.payload_magic, &exe).unwrap();
    let located = ni_payload::locate(&mut File::open(&exe).unwrap(), &spec.payload_magic)
        .unwrap()
        .unwrap();
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    let fake = Fake {
        programs: dir.path().join("programs"),
        desktop: dir.path().join("desktop"),
        scratch,
        ..Fake::default()
    };
    Bench {
        dir,
        spec,
        exe,
        located,
        fake,
    }
}

/// An install into `<bench>/app`, with its data folder at `<bench>/data`.
pub fn job(bench: &Bench) -> Job {
    Job {
        dir: bench.dir.path().join("app"),
        data_dir: Some(bench.dir.path().join("data")),
        desktop_icon: true,
        console_user: Some(r"PC\floor".into()),
        switches: Switches::default(),
        choices: None,
        restart_app: false,
    }
}

/// The job's data folder (the sample product has one).
pub fn data(job: &Job) -> &Path {
    job.data_dir
        .as_deref()
        .expect("the sample has a data folder")
}

pub fn run(bench: &mut Bench, job: &Job) -> (anyhow::Result<Installed>, Vec<String>) {
    let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = std::sync::Arc::clone(&lines);
    let mut out = Output::with_sink(move |line| seen.lock().unwrap().push(line.to_owned()));
    let setup = Setup {
        spec: &bench.spec,
        exe: &bench.exe,
        located: &bench.located,
    };
    let result = install(&setup, job, &mut bench.fake, &mut out, &mut |_, _| {});
    let lines = lines.lock().unwrap().clone();
    (result, lines)
}

pub const FILES: [(&str, &[u8]); 2] = [
    ("sample-app.exe", b"app v2"),
    ("sample_app.pdb", b"symbols v2"),
];

#[test]
fn a_fresh_install_puts_everything_in_place() {
    let mut bench = bench(&FILES);
    let job = job(&bench);
    let (result, _) = run(&mut bench, &job);
    assert_eq!(result.unwrap(), Installed::default());
    let app = &job.dir;
    assert_eq!(
        std::fs::read(app.join("sample-app.exe")).unwrap(),
        b"app v2"
    );
    assert_eq!(
        std::fs::read(app.join("sample_app.pdb")).unwrap(),
        b"symbols v2"
    );
    assert_eq!(
        std::fs::read(app.join("uninstall.exe")).unwrap(),
        b"MZ uninstaller"
    );
    let leftovers: Vec<_> = std::fs::read_dir(app)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".ni-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");

    let record = Record::read(app).unwrap();
    assert_eq!(record.version, "9.9.9");
    assert_eq!(
        record.files,
        ["sample-app.exe", "sample_app.pdb", "uninstall.exe"]
    );
    assert_eq!(record.shortcuts.len(), 3, "Start menu x2 and the desktop");

    let fake = &bench.fake;
    assert_eq!(
        fake.calls,
        [
            "stop".to_owned(),
            format!(r"secure {} for PC\floor", data(&job).display()),
            r"store account S-1-5-21-fake-PC\floor".to_owned(),
            "logon task".to_owned(),
        ]
    );
    // The task names the account by the SID the data folder was opened to and Setup recorded.
    assert_eq!(
        fake.task,
        Some((app.clone(), r"S-1-5-21-fake-PC\floor".to_owned()))
    );
    assert_eq!(
        fake.stored_account.as_deref(),
        Some(r"S-1-5-21-fake-PC\floor")
    );
    let entry = fake.entry.as_ref().unwrap();
    assert_eq!(entry.display_name, "Sample App 9.9.9");
    assert_eq!(entry.publisher, "Example");
    assert_eq!(entry.uninstaller, app.join("uninstall.exe"));
    let (link, target) = &fake.shortcuts[0];
    assert!(
        link.ends_with(Path::new("Sample App").join("Sample App.lnk")),
        "{}",
        link.display()
    );
    assert_eq!(
        target.trim(),
        app.join("sample-app.exe").display().to_string()
    );
}

/// The product's own step runs in the secured data folder with the version being installed, on
/// a fresh install and on an upgrade (where the sample's keeps the file it wrote).
#[test]
fn the_products_step_runs_in_the_data_folder_on_every_install() {
    let mut bench = bench(&FILES);
    let job = job(&bench);
    let (result, _) = run(&mut bench, &job);
    result.unwrap();
    let settings = data(&job).join("settings.txt");
    assert_eq!(
        std::fs::read_to_string(&settings).unwrap(),
        "written by 9.9.9"
    );

    std::fs::write(&settings, "a technician's").unwrap();
    let (result, lines) = run(&mut bench, &job);
    result.unwrap();
    assert_eq!(
        std::fs::read_to_string(&settings).unwrap(),
        "a technician's"
    );
    assert!(
        lines.iter().any(|l| l.ends_with("is kept as it is")),
        "{lines:?}"
    );
}

/// A product step that fails leaves the program installed and says it needs attention.
#[test]
fn a_failing_product_step_needs_attention() {
    let mut bench = bench(&FILES);
    bench.spec.post_install = Box::new(|_, out| {
        out.error("the product's step failed");
        false
    });
    let job = job(&bench);
    let (result, lines) = run(&mut bench, &job);
    assert!(result.unwrap().needs_attention);
    assert!(job.dir.join("sample-app.exe").exists());
    assert!(bench.fake.task.is_some());
    assert!(
        lines.contains(&"ERROR: the product's step failed".to_owned()),
        "{lines:?}"
    );
}

#[test]
fn an_upgrade_replaces_files_and_clears_what_the_old_version_left() {
    let mut bench = bench(&FILES);
    let mut job = job(&bench);
    let app = job.dir.clone();
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("sample-app.exe"), b"app v1").unwrap();
    std::fs::write(app.join("old-tool.exe"), b"gone in v2").unwrap();
    Record {
        version: "1.0.0".into(),
        files: vec!["sample-app.exe".into(), "old-tool.exe".into()],
        ..Record::default()
    }
    .write(&app)
    .unwrap();
    job.desktop_icon = false;
    let (result, lines) = run(&mut bench, &job);
    result.unwrap();
    assert_eq!(
        std::fs::read(app.join("sample-app.exe")).unwrap(),
        b"app v2"
    );
    assert!(!app.join("old-tool.exe").exists());
    assert!(!app.join("sample-app.exe.ni-old").exists());
    assert!(
        lines.iter().any(|l| l.contains("no longer has")),
        "{lines:?}"
    );
    assert_eq!(
        Record::read(&app).unwrap().shortcuts.len(),
        2,
        "no desktop shortcut"
    );
}

#[test]
fn a_damaged_setup_changes_nothing() {
    let mut bench = bench(&FILES);
    let mut bytes = std::fs::read(&bench.exe).unwrap();
    // The last compressed byte: before the trailer come the zeros that align it and the LZMA2
    // stream's 0x00 end marker.
    let trailer = bytes.len() - ni_payload::TRAILER_LEN as usize;
    let at = bytes[..trailer]
        .iter()
        .rposition(|&byte| byte != 0)
        .unwrap();
    bytes[at] ^= 0xFF;
    std::fs::write(&bench.exe, bytes).unwrap();
    let job = job(&bench);
    std::fs::create_dir_all(&job.dir).unwrap();
    std::fs::write(job.dir.join("sample-app.exe"), b"app v1").unwrap();
    let (result, _) = run(&mut bench, &job);
    assert!(result.is_err());
    assert_eq!(
        std::fs::read(job.dir.join("sample-app.exe")).unwrap(),
        b"app v1"
    );
    assert!(
        bench.fake.calls.is_empty(),
        "not even stopped: {:?}",
        bench.fake.calls
    );
    assert!(!data(&job).exists());
}

#[test]
fn a_damaged_uninstaller_changes_nothing() {
    let mut bench = bench(&FILES);
    let mut bytes = std::fs::read(&bench.exe).unwrap();
    bytes[1] ^= 0xFF;
    std::fs::write(&bench.exe, bytes).unwrap();
    let job = job(&bench);
    std::fs::create_dir_all(&job.dir).unwrap();
    std::fs::write(job.dir.join("sample-app.exe"), b"app v1").unwrap();
    let (result, _) = run(&mut bench, &job);
    let err = result.unwrap_err();
    assert!(
        format!("{err:#}").contains("uninstaller does not match"),
        "{err:#}"
    );
    assert_eq!(
        std::fs::read(job.dir.join("sample-app.exe")).unwrap(),
        b"app v1"
    );
    assert!(!job.dir.join("uninstall.exe").exists());
    assert!(bench.fake.calls.is_empty(), "{:?}", bench.fake.calls);
}

#[test]
fn an_account_step_that_fails_is_reported_not_fatal() {
    // The task fails: the data folder and the product's step are set up regardless.
    let mut failing_task = bench(&FILES);
    failing_task.fake.task_fails = true;
    let installed = job(&failing_task);
    let (result, _) = run(&mut failing_task, &installed);
    assert!(result.unwrap().needs_attention);
    assert!(installed.dir.join("sample-app.exe").exists());
    assert!(data(&installed).join("settings.txt").exists());

    // The data folder can't be secured (a junction, say): nothing is written into it, and the
    // logon task is still registered.
    let mut unsecured = bench(&FILES);
    unsecured.fake.secure_fails = true;
    let installed = job(&unsecured);
    let (result, lines) = run(&mut unsecured, &installed);
    assert!(result.unwrap().needs_attention);
    assert!(installed.dir.join("sample-app.exe").exists());
    assert!(!data(&installed).join("settings.txt").exists());
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("ERROR: ") && l.contains("junction or link")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains("until then the sample cannot keep its settings safe")),
        "{lines:?}"
    );
    assert!(unsecured.fake.task.is_some());
}

/// An upgrade keeps the account Setup recorded in HKLM (a SID string), for the task and the data
/// folder, whoever is signed in now (an administrator running the upgrade, say).
#[test]
fn an_upgrade_keeps_the_account_setup_recorded() {
    let sid = "S-1-5-21-1111111111-2222222222-3333333333-1001";
    let mut bench = bench(&FILES);
    bench.fake.stored_account = Some(sid.into());
    let mut job = job(&bench);
    job.console_user = Some(r"PC\admin".into());
    let (result, lines) = run(&mut bench, &job);
    assert_eq!(result.unwrap(), Installed::default());
    assert_eq!(bench.fake.task, Some((job.dir.clone(), sid.to_owned())));
    assert!(bench
        .fake
        .calls
        .contains(&format!("secure {} for {sid}", data(&job).display())));
    assert!(!bench.fake.calls.iter().any(|c| c.contains("admin")));
    assert!(
        lines
            .iter()
            .any(|l| l.contains(&format!("as Setup recorded it: {sid}"))),
        "{lines:?}"
    );
}

/// Any user can register a logon task under our name. Its account is logged, never used: the
/// data folder and the new task are for the account Setup knows.
#[test]
fn a_logon_task_someone_else_registered_is_ignored() {
    let mut bench = bench(&FILES);
    bench.fake.existing_task = Some(r"PC\intruder".into());
    let job = job(&bench);
    let (result, lines) = run(&mut bench, &job);
    assert_eq!(result.unwrap(), Installed::default());
    assert!(!bench.fake.calls.iter().any(|c| c.contains("intruder")));
    assert_eq!(
        bench.fake.task,
        Some((job.dir.clone(), r"S-1-5-21-fake-PC\floor".to_owned()))
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains(r"runs as PC\intruder (not used to choose the account)")),
        "{lines:?}"
    );

    // The same with a recorded account: the record wins, the task is still only logged.
    let mut bench = self::bench(&FILES);
    bench.fake.existing_task = Some(r"PC\intruder".into());
    bench.fake.stored_account = Some("S-1-5-21-9-9-9-1001".into());
    let (result, _) = run(&mut bench, &job);
    result.unwrap();
    assert!(!bench.fake.calls.iter().any(|c| c.contains("intruder")));
}

/// A recorded account Setup cannot read is not taken for "no record": that would fall back to
/// whoever is signed in and open the data folder to them.
#[test]
fn an_unreadable_account_record_leaves_the_account_steps_alone() {
    let mut bench = bench(&FILES);
    bench.fake.account_read_fails = true;
    let job = job(&bench);
    let (result, lines) = run(&mut bench, &job);
    assert!(result.unwrap().needs_attention);
    assert!(job.dir.join("sample-app.exe").exists());
    assert!(bench.fake.task.is_none());
    assert!(!bench
        .fake
        .calls
        .iter()
        .any(|c| c.starts_with("secure") || c.starts_with("store")));
    assert!(
        lines.iter().any(|l| l.starts_with("ERROR: ")
            && l.contains("could not read which Windows account runs the sample")
            && l.contains(r"HKEY_LOCAL_MACHINE\SOFTWARE\Example\SampleApp.")),
        "{lines:?}"
    );
}

/// An upgrade that fails after Setup stopped the running app starts it again (the old version is
/// back in place); one that finds it stopped leaves it stopped.
#[test]
fn a_failed_upgrade_starts_the_app_it_stopped_again() {
    for running in [true, false] {
        let mut bench = bench(&FILES);
        bench.fake.running = running;
        let job = job(&bench);
        std::fs::create_dir_all(&job.dir).unwrap();
        std::fs::write(job.dir.join("sample-app.exe"), b"app v1").unwrap();
        // A folder where the new exe is staged: writing it fails, after the stop.
        std::fs::create_dir_all(job.dir.join("sample-app.exe.ni-new")).unwrap();
        let (result, _) = run(&mut bench, &job);
        let err = result.unwrap_err();
        assert!(
            format!("{err:#}").contains("nothing was changed"),
            "{err:#}"
        );
        assert_eq!(
            std::fs::read(job.dir.join("sample-app.exe")).unwrap(),
            b"app v1"
        );
        assert_eq!(
            bench.fake.calls.contains(&"start app".to_owned()),
            running,
            "{:?}",
            bench.fake.calls
        );
        if running {
            assert_eq!(bench.fake.started_in.as_deref(), Some(job.dir.as_path()));
        }
    }
}

/// A successful upgrade that stopped the app starts it again only when asked to
/// (`/RESTARTAPPLICATIONS`, as the unattended update's helper does); one that found it stopped
/// never starts it.
#[test]
fn a_successful_upgrade_starts_the_app_again_only_when_asked() {
    for (running, restart_app, started) in [
        (true, true, true),
        (true, false, false),
        (false, true, false),
    ] {
        let mut bench = bench(&FILES);
        bench.fake.running = running;
        let mut job = job(&bench);
        job.restart_app = restart_app;
        let (result, lines) = run(&mut bench, &job);
        assert_eq!(result.unwrap(), Installed::default());
        let calls = &bench.fake.calls;
        assert_eq!(
            calls.contains(&"start app".to_owned()),
            started,
            "{running} {restart_app}: {calls:?}"
        );
        if started {
            assert_eq!(calls.last().map(String::as_str), Some("start app"));
            assert!(lines.contains(&"starting the sample again".to_owned()));
        }
    }
}

/// Run as SYSTEM (a remote-management tool) there is no desktop user, so Setup cannot know the
/// app's account: it installs the program and says what is left to do, rather than guessing with
/// its own account.
#[test]
fn without_a_desktop_user_the_account_steps_wait() {
    let mut bench = bench(&FILES);
    let mut job = job(&bench);
    job.console_user = None;
    let (result, lines) = run(&mut bench, &job);
    assert!(result.unwrap().needs_attention);
    assert!(job.dir.join("sample-app.exe").exists());
    assert!(bench.fake.task.is_none());
    assert!(!bench.fake.calls.iter().any(|c| c.starts_with("secure")));
    assert!(!data(&job).exists());
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("ERROR: ") && l.contains("No one is signed in")),
        "{lines:?}"
    );
}
