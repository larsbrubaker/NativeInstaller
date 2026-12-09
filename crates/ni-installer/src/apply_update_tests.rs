// Tests for `apply_update.rs`: the unattended update's helper against the recording
// `platform::fake::Fake`, with a real setup exe (Sample App 9.9.9, packed by `ni-payload` in
// `install_tests.rs`'s bench) left in the product's data folder where the app would leave it,
// Sample App 9.0.0 installed, the run's work folder, and the product's answer scripted. What
// runs is recorded with its bytes as they were when it ran. Opening the staged file goes through
// `system::open_staged` (here `portable.rs`'s, which checks what Windows' does with std).

use std::fs;
use std::sync::mpsc;

use super::*;
use crate::install::tests::{bench, Bench, FILES};
use crate::spec::sample;

struct Fixture {
    bench: Bench,
    spec: Arc<InstallerSpec>,
    /// The install dir, with 9.0.0's record.
    app_dir: PathBuf,
    /// The data folder, and where the app left the 9.9.9 setup exe in it.
    data: PathBuf,
    staged: PathBuf,
    /// The setup exe's bytes.
    setup: Vec<u8>,
    /// The run's work folder.
    work: PathBuf,
    deadline: Instant,
}

/// Sample App 9.9.9 as its server publishes it, left at `staged`.
fn published(staged: &Path, setup: &[u8]) -> PendingUpdate {
    let mut copy = tempfile::tempfile().unwrap();
    std::io::Write::write_all(&mut copy, setup).unwrap();
    copy.seek(SeekFrom::Start(0)).unwrap();
    PendingUpdate {
        version: "9.9.9".into(),
        sha256: sha256_of(&mut copy).unwrap().to_ascii_uppercase(),
        size: setup.len() as u64,
        staged: staged.to_path_buf(),
    }
}

/// The update task of a product whose first update-capable version is 9.0 and whose answer is
/// `answer`.
fn task(answer: Result<PendingUpdate, String>) -> UpdateTask {
    UpdateTask {
        task_name: "Example Sample App Update",
        min_version: "9.0",
        find: Box::new(move |_| answer.clone()),
    }
}

/// The helper for a product whose answer is `answer(staged, setup)`.
fn fixture(answer: impl Fn(&Path, &[u8]) -> Result<PendingUpdate, String>) -> Fixture {
    let mut bench = bench(&FILES);
    let app_dir = bench.dir.path().join("app");
    fs::create_dir_all(&app_dir).unwrap();
    Record {
        version: "9.0.0".into(),
        ..Record::default()
    }
    .write(&app_dir)
    .unwrap();
    let data = bench.dir.path().join("data");
    let staged = data.join("updates/9.9.9/SampleAppSetup-9.9.9.exe");
    fs::create_dir_all(staged.parent().unwrap()).unwrap();
    let setup = fs::read(&bench.exe).unwrap();
    fs::write(&staged, &setup).unwrap();
    let work = bench.dir.path().join("work");
    fs::create_dir_all(&work).unwrap();
    let mut spec = std::mem::replace(&mut bench.spec, sample());
    spec.data_dir = Some(data.clone());
    spec.extras.update = Some(task(answer(&staged, &setup)));
    Fixture {
        bench,
        spec: Arc::new(spec),
        app_dir,
        data,
        staged,
        setup,
        work,
        deadline: Instant::now() + PRE_SETUP_LIMIT,
    }
}

impl Fixture {
    fn apply(&mut self) -> UpdateResult {
        let helper = Helper {
            spec: &self.spec,
            app_dir: &self.app_dir,
            work: Ok(&self.work),
            deadline: self.deadline,
        };
        apply(&helper, &mut self.bench.fake, &mut Output::stdout())
    }

    /// Changes the product's spec (no other holder yet).
    fn spec_mut(&mut self) -> &mut InstallerSpec {
        Arc::get_mut(&mut self.spec).expect("only the fixture holds it")
    }

    /// What is left in the work folder: only ever the logs, never the copy.
    fn work_left(&self) -> Vec<String> {
        fs::read_dir(&self.work)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    }

    fn recorded(&self) -> UpdateResult {
        let json = self.bench.fake.update_result.as_deref().expect("recorded");
        serde_json::from_str(json).expect("an UpdateResult")
    }
}

fn not_installed(f: &mut Fixture, detail: &str) {
    let result = f.apply();
    assert!(!result.installed, "{result:?}");
    assert_eq!(result.detail, detail);
    assert_eq!(f.recorded(), result);
    assert!(f.bench.fake.ran.is_empty(), "nothing ran");
    assert!(f.work_left().is_empty(), "{:?}", f.work_left());
}

#[test]
fn a_checked_copy_of_the_published_build_runs_and_the_result_is_recorded() {
    let mut f = fixture(|staged, setup| Ok(published(staged, setup)));
    f.bench.fake.app_back = true;
    let result = f.apply();
    assert_eq!(
        (
            result.version.as_str(),
            result.installed,
            result.detail.as_str()
        ),
        ("9.9.9", true, "installed")
    );
    assert_eq!(result.log, f.work.join("update.log").display().to_string());
    assert!(chrono::DateTime::parse_from_rfc3339(&result.at).is_ok());
    assert_eq!(f.recorded(), result);

    let fake = &f.bench.fake;
    assert_eq!(fake.ran.len(), 1);
    let (exe, args) = &fake.ran[0];
    assert_eq!(
        args,
        &[
            "/VERYSILENT".to_owned(),
            "/RESTARTAPPLICATIONS".to_owned(),
            format!("/LOG={}", f.work.join("setup.log").display()),
        ]
    );
    // A copy in the run's admin-only work folder, never the file the app left.
    assert_eq!(exe, &f.work.join("sample-app-setup.exe"));
    assert_eq!(fake.ran_bytes[0], f.setup, "the checked copy is what ran");
    assert!(f.work_left().is_empty(), "the copy goes");
    assert!(
        !fake.calls.contains(&"start app".to_owned()),
        "Setup started it"
    );
}

/// The app reads the record by these names: they never change.
#[test]
fn the_record_is_json_with_the_names_the_app_reads() {
    let mut f = fixture(|staged, setup| Ok(published(staged, setup)));
    f.apply();
    let json: serde_json::Value =
        serde_json::from_str(f.bench.fake.update_result.as_deref().unwrap()).unwrap();
    let mut names: Vec<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["at", "detail", "installed", "log", "version"]);
    assert_eq!(RESULT_VALUE, "UpdateResult");
}

/// Only the file the product named runs: one that differs by a byte, or by its length, never
/// does, and a longer one is not read past the published size plus one.
#[test]
fn a_file_that_is_not_the_published_build_never_runs() {
    let mut f = fixture(|staged, setup| Ok(published(staged, setup)));
    let mut changed = f.setup.clone();
    *changed.last_mut().unwrap() ^= 0xFF;
    fs::write(&f.staged, &changed).unwrap();
    not_installed(&mut f, NOT_PUBLISHED);

    let mut longer = f.setup.clone();
    longer.extend_from_slice(&[0u8; 100_000]);
    fs::write(&f.staged, &longer).unwrap();
    not_installed(&mut f, NOT_PUBLISHED);

    fs::write(&f.staged, &f.setup[..f.setup.len() - 1]).unwrap();
    not_installed(&mut f, NOT_PUBLISHED);
}

/// The installer is opened only inside the data folder, by plain names, as a file: a missing
/// one, one elsewhere, and one reached through `..` all read the same, so the result tells the
/// app's account nothing about paths it cannot read itself.
#[test]
fn every_way_the_installer_cannot_be_opened_reads_the_same() {
    let mut f = fixture(|staged, setup| Ok(published(staged, setup)));
    fs::remove_file(&f.staged).unwrap();
    not_installed(&mut f, UNREADABLE);

    let outside = f.bench.dir.path().join("elsewhere.exe");
    fs::write(&outside, &f.setup).unwrap();
    let setup = f.setup.clone();
    f.spec_mut().extras.update = Some(task(Ok(published(&outside, &setup))));
    not_installed(&mut f, UNREADABLE);

    let dotted = f.data.join("updates/../../elsewhere.exe");
    f.spec_mut().extras.update = Some(task(Ok(published(&dotted, &setup))));
    not_installed(&mut f, UNREADABLE);

    let folder = f.data.join("updates/9.9.9");
    f.spec_mut().extras.update = Some(task(Ok(published(&folder, &setup))));
    not_installed(&mut f, UNREADABLE);

    f.spec_mut().data_dir = None;
    not_installed(&mut f, UNREADABLE);
}

/// A link the app's account put on the way (in place of the version's folder, or of the file)
/// is never followed.
#[cfg(unix)]
#[test]
fn a_link_on_the_way_is_never_followed() {
    let mut f = fixture(|staged, setup| Ok(published(staged, setup)));
    let elsewhere = f.bench.dir.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::rename(&f.staged, elsewhere.join("SampleAppSetup-9.9.9.exe")).unwrap();
    fs::remove_dir(f.staged.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&elsewhere, f.staged.parent().unwrap()).unwrap();
    not_installed(&mut f, UNREADABLE);

    fs::remove_file(f.staged.parent().unwrap()).unwrap();
    fs::create_dir_all(f.staged.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(elsewhere.join("SampleAppSetup-9.9.9.exe"), &f.staged).unwrap();
    not_installed(&mut f, UNREADABLE);
}

/// The published file must also be this product's setup for the version named, which is what
/// the app compares itself with once it starts again.
#[test]
fn a_build_published_under_another_name_is_not_installed() {
    let mut f = fixture(|staged, setup| {
        Ok(PendingUpdate {
            version: "9.9.8".into(),
            ..published(staged, setup)
        })
    });
    not_installed(&mut f, "the downloaded installer is not Sample App 9.9.8");

    let not_a_setup = b"MZ some other program".to_vec();
    let mut f = fixture(move |staged, _| Ok(published(staged, &not_a_setup)));
    fs::write(&f.staged, b"MZ some other program").unwrap();
    not_installed(&mut f, "the downloaded installer is not Sample App 9.9.9");
}

/// Spoils a published answer in one way.
type Spoil = fn(&mut PendingUpdate);

#[test]
fn an_answer_the_helper_will_not_act_on_copies_nothing() {
    let cases: [(Spoil, &str); 7] = [
        (
            |p| p.version = "../9.9.9".into(),
            "the published version is not one Setup will install",
        ),
        (
            |p| p.version = "9.9.9 /DIR=C:\\elsewhere".into(),
            "the published version is not one Setup will install",
        ),
        (
            |p| p.version = String::new(),
            "the published version is not one Setup will install",
        ),
        (
            |p| p.sha256 = "z".repeat(64),
            "the published checksum is not a SHA-256",
        ),
        (
            |p| p.sha256.truncate(63),
            "the published checksum is not a SHA-256",
        ),
        (
            |p| p.size = 0,
            "the published size is not one Setup will install",
        ),
        (
            |p| p.size = MAX_SIZE + 1,
            "the published size is not one Setup will install",
        ),
    ];
    for (spoil, detail) in cases {
        let mut f = fixture(move |staged, setup| {
            let mut answer = published(staged, setup);
            spoil(&mut answer);
            Ok(answer)
        });
        not_installed(&mut f, detail);
    }
    for version in ["9.9.9", "1.0.0-rc_1", "2026.10.18"] {
        assert!(is_plain_version(version), "{version}");
    }
    for version in [".", "9.9.9.", "-9", "a b", "x\\y", &"9".repeat(65)] {
        assert!(!is_plain_version(version), "{version:?}");
    }
}

/// A build older than the first that installs updates by itself would leave the update task
/// running an uninstaller that does not know `/APPLYUPDATE`: a person installs it.
#[test]
fn a_build_before_unattended_updates_is_not_installed() {
    let mut f = fixture(|staged, setup| Ok(published(staged, setup)));
    let answer = Ok(published(&f.staged, &f.setup));
    let mut floor = task(answer.clone());
    floor.min_version = "10.0";
    f.spec_mut().extras.update = Some(floor);
    not_installed(
        &mut f,
        "9.9.9 is older than 10.0, the first Sample App that installs updates by itself: \
         install it with Setup by hand",
    );
    let mut rc = task(answer.map(|p| PendingUpdate {
        version: "9.9.9-rc1".into(),
        ..p
    }));
    rc.min_version = "9.0";
    f.spec_mut().extras.update = Some(rc);
    not_installed(
        &mut f,
        "9.9.9-rc1 is not a version Setup can compare with 9.0",
    );

    assert_eq!(is_older("0.1.3", "0.1.4"), Some(true));
    assert_eq!(is_older("0.1.4", "0.1.4"), Some(false));
    assert_eq!(is_older("0.1.10", "0.1.4"), Some(false));
    assert_eq!(is_older("0.2", "0.1.4"), Some(false));
    assert_eq!(is_older("0.1", "0.1.0"), Some(false));
    assert_eq!(is_older("1.0.0-rc", "0.1"), None);
    assert_eq!(is_older("1..0", "0.1"), None);
}

#[test]
fn the_installed_version_is_not_installed_again() {
    let mut f = fixture(|staged, setup| Ok(published(staged, setup)));
    Record {
        version: "9.9.9".into(),
        ..Record::default()
    }
    .write(&f.app_dir)
    .unwrap();
    not_installed(&mut f, "9.9.9 is already installed");
}

/// The product's own "no" (it found no build to install) is the result, word for word; so is
/// a run with nowhere safe to work.
#[test]
fn the_products_refusal_is_the_result() {
    let mut f = fixture(|_, _| Err("the app is not signed in".into()));
    not_installed(&mut f, "the app is not signed in");
    assert_eq!(f.recorded().version, "");

    let helper = Helper {
        spec: &f.spec,
        app_dir: &f.app_dir,
        work: Err("can't make a folder to work in (denied)".into()),
        deadline: f.deadline,
    };
    let result = apply(&helper, &mut f.bench.fake, &mut Output::stdout());
    assert_eq!(result.detail, "can't make a folder to work in (denied)");
    assert_eq!(result.log, "");

    f.spec_mut().extras.update = None;
    not_installed(&mut f, "Sample App does not install updates by itself");
}

/// However Setup ends, the app is running afterwards: a failed or stopped Setup may have left it
/// stopped, so the helper starts it unless it is back.
#[test]
fn after_any_setup_the_app_runs_again() {
    let mut f = fixture(|staged, setup| Ok(published(staged, setup)));
    f.bench.fake.run_exit_code = 4;
    let result = f.apply();
    assert_eq!(
        (result.installed, result.detail.as_str()),
        (false, "Setup failed (exit code 4)")
    );
    assert_eq!(f.bench.fake.calls, ["start app"]);
    assert!(f.work_left().is_empty());

    f.bench.fake.calls.clear();
    f.bench.fake.app_back = true;
    f.apply();
    assert!(f.bench.fake.calls.is_empty(), "it is back by itself");

    f.bench.fake.app_back = false;
    f.bench.fake.run_times_out = true;
    let result = f.apply();
    assert_eq!(
        result.detail,
        "Setup had not finished after 45 minutes, so it was stopped"
    );
    assert_eq!(f.bench.fake.calls, ["start app"]);
    assert_eq!(f.recorded(), result);
}

/// Setup never starts after the app has stopped waiting for it: a question that never gets an
/// answer, or a run that is already too late, ends without Setup.
#[test]
fn nothing_runs_once_the_deadline_has_passed() {
    let (_never, hang) = mpsc::channel::<()>();
    let hang = std::sync::Mutex::new(hang);
    let mut f = fixture(|staged, setup| Ok(published(staged, setup)));
    f.spec_mut().extras.update = Some(UpdateTask {
        task_name: "Example Sample App Update",
        min_version: "9.0",
        find: Box::new(move |_| {
            let _ = hang.lock().unwrap().recv();
            Err("never".into())
        }),
    });
    f.deadline = Instant::now() + Duration::from_millis(50);
    not_installed(
        &mut f,
        "the update was not ready within 5 minutes, so Setup did not run",
    );

    let mut f = fixture(|staged, setup| Ok(published(staged, setup)));
    f.deadline = Instant::now();
    not_installed(
        &mut f,
        "the update was not ready within 5 minutes, so Setup did not run",
    );
}
