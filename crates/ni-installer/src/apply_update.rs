//! Unattended updates, for a product that turns them on ([`crate::extras::Extras::update`]): the
//! hand-off from an app that runs unelevated to a Setup that needs administrator rights.
//!
//! Setup registers the update task ([`crate::update_task`]), which runs the installed uninstaller
//! as `uninstall.exe /APPLYUPDATE` as SYSTEM whenever the app's account asks Task Scheduler to run
//! it. That run is the helper, [`apply`]. It works in a new folder only SYSTEM and the
//! Administrators may touch (its log, Setup's log and the copy it runs; `run.rs` makes it), and it
//! trusts nothing the app's account can write (the product's data folder, where the app left the
//! installer it downloaded):
//!
//! 1. The product says which build to install ([`UpdateTask::find`]): its version, SHA-256 and
//!    size, from a source the app's account cannot change (say, the product's own server, at
//!    one of its built-in addresses), and where the app left it.
//! 2. The version must be a plain version string ([`is_plain_version`]), not the one installed,
//!    and not older than the first that installs updates by itself ([`UpdateTask::min_version`]):
//!    an older one's Setup would leave the update task running an uninstaller that does not know
//!    `/APPLYUPDATE`.
//! 3. The installer is opened only inside the product's data folder, with no junction or link on
//!    the way, as a file on disk (`system::open_staged`; every refusal reads the same,
//!    [`UNREADABLE`]), copied into the work folder, and that copy is checked: its size, its
//!    SHA-256, and that it is this product's setup for that version. Only the checked copy runs,
//!    so a file swapped after the check is never the one that runs.
//! 4. Steps 1 to 3 must be done within [`PRE_SETUP_LIMIT`] of the helper starting (the product's
//!    question and the copy run on threads that are given up on then), well inside the app's own
//!    wait for the installer (an app might give up waiting after 10 minutes): Setup never
//!    starts, and stops the app, after the app has stopped waiting.
//! 5. The copy runs `/VERYSILENT /RESTARTAPPLICATIONS` ([`setup_args`]): Setup stops the app,
//!    replaces it and starts it again. It gets [`SETUP_LIMIT`]. However Setup ends, the helper
//!    then starts the app through its logon task if it is not running.
//! 6. How it went ([`UpdateResult`]) goes to HKLM, [`RESULT_VALUE`] under the product's key, where
//!    only administrators can write and the app can read it; never to a file in the data folder,
//!    where the app's account could plant a link for SYSTEM to write through.
//! 7. The copy goes; the work folder keeps the two logs for an administrator.
//!
//! Tests are in `apply_update_tests.rs`, against the recording `platform::fake::Fake`.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::deadline;
use crate::install::Record;
use crate::output::Output;
use crate::platform::Platform;
use crate::spec::InstallerSpec;
use crate::system;

/// What the app's account may ask for and nothing more: run the update task, which runs the
/// helper with this switch alone.
pub const SWITCH: &str = "/APPLYUPDATE";
/// What the helper hands Setup so the app is running again afterwards.
pub const RESTART_SWITCH: &str = "/RESTARTAPPLICATIONS";
/// The REG_SZ value under the product's key ([`InstallerSpec::account_key`]) that holds the last
/// [`UpdateResult`], as JSON.
pub const RESULT_VALUE: &str = "UpdateResult";
/// How long after the helper starts Setup may still start (step 4).
pub const PRE_SETUP_LIMIT: Duration = Duration::from_secs(5 * 60);
/// How long Setup may run, well inside the update task's hour (`crate::update_task`), so the
/// helper is always there to record the result.
pub const SETUP_LIMIT: Duration = Duration::from_secs(45 * 60);
/// How long the helper gives the app to be running again after Setup before it starts it.
pub const RESTART_WAIT: Duration = Duration::from_secs(20);
/// The largest installer the helper copies: a few MB today; this keeps a bad answer from filling
/// the disk.
pub const MAX_SIZE: u64 = 1 << 30;
/// The helper's log and Setup's, in the work folder.
pub const LOG: &str = "update.log";
pub const SETUP_LOG: &str = "setup.log";

/// [`crate::extras::Extras::update`]: the update task's name, the first version that installs
/// updates by itself, and where the product says which build to install.
pub struct UpdateTask {
    /// The update task's name in Task Scheduler: `Example Sample App Update`. The app
    /// runs it by this name.
    pub task_name: &'static str,
    /// The product's first version with unattended updates (dotted numbers): an older one is
    /// never installed by the helper.
    pub min_version: &'static str,
    pub find: FindUpdate,
}

/// The build to install, run as SYSTEM: what it must be from a source the app's account cannot
/// change, and where the app left it (inside the product's data folder). `Err` is why there is
/// none, in a few words ("the app is not signed in"), which the result carries to the app.
pub type FindUpdate = Box<dyn Fn(&mut Output) -> Result<PendingUpdate, String> + Send + Sync>;

/// A build to install, as the product found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingUpdate {
    pub version: String,
    /// Hex, either case.
    pub sha256: String,
    pub size: u64,
    /// Where the app left the installer, inside the product's data folder: a folder its account
    /// can write, so only what this names is trusted, never the file.
    pub staged: PathBuf,
}

/// How the last unattended update went, as the helper records it ([`RESULT_VALUE`]) and the app
/// reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateResult {
    /// The version it tried to install; empty when the product found none.
    pub version: String,
    pub installed: bool,
    /// What happened, in a few words for the app's screen: "installed", or why not.
    pub detail: String,
    /// When it finished (UTC, RFC 3339 to the millisecond): what tells two results apart.
    pub at: String,
    /// The helper's log, in its admin-only work folder, beside Setup's.
    pub log: String,
}

/// What the result says when the checked copy is not the build the product named.
pub const NOT_PUBLISHED: &str = "the downloaded installer is not the published one";
/// What the result says for every way the downloaded installer could not be opened or copied:
/// one text, so it tells the app's account nothing about paths it cannot read itself.
pub const UNREADABLE: &str = "can't read the downloaded installer";

/// What one helper run works with.
pub struct Helper<'a> {
    pub spec: &'a Arc<InstallerSpec>,
    /// The install dir.
    pub app_dir: &'a Path,
    /// The run's admin-only work folder; `Err` is why there is none.
    pub work: Result<&'a Path, String>,
    /// When Setup may no longer start: [`PRE_SETUP_LIMIT`] after the helper started.
    pub deadline: Instant,
}

/// The arguments the helper runs Setup with: silent, start the app again, and its log (`log`).
pub fn setup_args(log: &Path) -> Vec<String> {
    vec![
        "/VERYSILENT".to_owned(),
        RESTART_SWITCH.to_owned(),
        format!("/LOG={}", log.display()),
    ]
}

/// Letters, digits, `.`, `_` and `-`, starting and ending with a letter or digit, at most 64:
/// a version names the folder and file the app keeps it in, and Setup's log line, so nothing
/// that could leave a folder or read as a switch.
pub fn is_plain_version(version: &str) -> bool {
    let bytes = version.as_bytes();
    let plain = |byte: &u8| byte.is_ascii_alphanumeric();
    (1..=64).contains(&bytes.len())
        && bytes.first().is_some_and(plain)
        && bytes.last().is_some_and(plain)
        && bytes
            .iter()
            .all(|byte| plain(byte) || matches!(byte, b'.' | b'_' | b'-'))
}

/// Whether `version` is older than `min`, both dotted numbers (`0.1.4`; a missing part is 0);
/// `None` when either is not one.
pub fn is_older(version: &str, min: &str) -> Option<bool> {
    let parts = |text: &str| -> Option<Vec<u64>> {
        text.split('.')
            .map(|part| {
                (!part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
                    .then(|| part.parse().ok())
                    .flatten()
            })
            .collect()
    };
    let (version, min) = (parts(version)?, parts(min)?);
    let len = version.len().max(min.len());
    let padded = |parts: Vec<u64>| {
        let mut parts = parts;
        parts.resize(len, 0);
        parts
    };
    Some(padded(version) < padded(min))
}

/// Install the build the product names (the module docs' steps) and record how it went. The
/// result, as recorded.
pub fn apply(helper: &Helper, platform: &mut dyn Platform, out: &mut Output) -> UpdateResult {
    let spec = helper.spec;
    let (version, outcome) = match (&spec.extras.update, &helper.work) {
        (None, _) => (
            String::new(),
            Err(format!(
                "{} does not install updates by itself",
                spec.app_name
            )),
        ),
        (Some(_), Err(reason)) => (String::new(), Err(reason.clone())),
        (Some(task), Ok(work)) => match find(spec, helper.deadline, out) {
            Ok(pending) => {
                let outcome = install(helper, task, work, &pending, platform, out);
                (pending.version, outcome)
            }
            Err(reason) => (String::new(), Err(reason)),
        },
    };
    let installed = outcome.is_ok();
    let detail = outcome.unwrap_or_else(|reason| reason);
    let log = match helper.work {
        Ok(work) => work.join(LOG).display().to_string(),
        Err(_) => String::new(),
    };
    let result = UpdateResult {
        version,
        installed,
        detail,
        at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        log,
    };
    if installed {
        out.info(format!("update: installed {}", result.version));
    } else {
        out.error(format!(
            "The update to {} {} did not install: {}.",
            spec.app_name, result.version, result.detail
        ));
    }
    let recorded = serde_json::to_string(&result)
        .map_err(anyhow::Error::from)
        .and_then(|json| platform.store_update_result(&json));
    if let Err(err) = recorded {
        out.error(format!(
            "Could not record how the update went ({err:#}); the {} will say it did not \
             install.",
            spec.wording.noun
        ));
    }
    result
}

fn too_long() -> String {
    format!(
        "the update was not ready within {} minutes, so Setup did not run",
        PRE_SETUP_LIMIT.as_secs() / 60
    )
}

/// The product's answer, asked on a thread of its own that is given up on at `deadline` (a
/// server that never answers, a name that never resolves). Its lines go to `out` afterwards.
fn find(
    spec: &Arc<InstallerSpec>,
    deadline: Instant,
    out: &mut Output,
) -> Result<PendingUpdate, String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(too_long());
    }
    let lines = Arc::new(Mutex::new(Vec::new()));
    let heard = Arc::clone(&lines);
    let spec = Arc::clone(spec);
    let found = deadline::run(remaining, move || {
        let mut out = Output::with_sink(move |line| {
            if let Ok(mut lines) = heard.lock() {
                lines.push(line.to_owned());
            }
        });
        match &spec.extras.update {
            Some(task) => (task.find)(&mut out),
            None => Err("no unattended updates".into()),
        }
    });
    if let Ok(lines) = lines.lock() {
        for line in lines.iter() {
            out.info(line);
        }
    }
    found.unwrap_or_else(|| Err(too_long()))
}

/// Steps 2 to 7: `Ok` with "installed", or why not.
fn install(
    helper: &Helper,
    task: &UpdateTask,
    work: &Path,
    pending: &PendingUpdate,
    platform: &mut dyn Platform,
    out: &mut Output,
) -> Result<String, String> {
    let spec = helper.spec;
    check_pending(pending)?;
    let version = &pending.version;
    match is_older(version, task.min_version) {
        Some(false) => {}
        Some(true) => {
            return Err(format!(
                "{version} is older than {}, the first {} that installs updates by itself: \
                 install it with Setup by hand",
                task.min_version, spec.app_name
            ))
        }
        None => {
            return Err(format!(
                "{version} is not a version Setup can compare with {}",
                task.min_version
            ))
        }
    }
    out.info(format!(
        "update: {version}, {} bytes, SHA-256 {}, left at {}",
        pending.size,
        pending.sha256,
        pending.staged.display()
    ));
    if Record::read(helper.app_dir).is_some_and(|record| record.version == *version) {
        return Err(format!("{version} is already installed"));
    }
    let Some(data_dir) = spec.data_dir.clone() else {
        return Err(UNREADABLE.into());
    };
    let copy = work.join(format!("{}.exe", spec.setup_name()));
    let outcome = copy_staged(data_dir, pending, &copy, helper.deadline, out)
        .and_then(|()| check_copy(spec, &copy, pending))
        .and_then(|()| {
            if Instant::now() >= helper.deadline {
                return Err(too_long());
            }
            run_setup(&copy, helper.app_dir, &work.join(SETUP_LOG), platform, out)
        });
    if copy.exists() && std::fs::remove_file(&copy).is_err() {
        // A copy Windows still holds goes at the next restart.
        let _ = platform.at_restart(&copy, None);
    }
    outcome
}

/// The product's answer is one the helper will act on: a plain version, a SHA-256, a size.
fn check_pending(pending: &PendingUpdate) -> Result<(), String> {
    if !is_plain_version(&pending.version) {
        return Err("the published version is not one Setup will install".into());
    }
    let sha256 = &pending.sha256;
    if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("the published checksum is not a SHA-256".into());
    }
    if pending.size == 0 || pending.size > MAX_SIZE {
        return Err("the published size is not one Setup will install".into());
    }
    Ok(())
}

/// Open the staged installer safely (`system::open_staged`) and copy at most `size + 1` bytes of
/// it into the new file `copy`, on a thread given up on at `deadline`. Every failure is
/// [`UNREADABLE`]; the log says what it was.
fn copy_staged(
    data_dir: PathBuf,
    pending: &PendingUpdate,
    copy: &Path,
    deadline: Instant,
    out: &mut Output,
) -> Result<(), String> {
    let (staged, target, size) = (pending.staged.clone(), copy.to_path_buf(), pending.size);
    let remaining = deadline.saturating_duration_since(Instant::now());
    let copied = deadline::run(remaining, move || -> anyhow::Result<()> {
        let source = system::open_staged(&data_dir, &staged)?;
        copy_capped(source, &target, size)?;
        Ok(())
    });
    match copied {
        Some(Ok(())) => Ok(()),
        Some(Err(err)) => {
            out.info(format!("update: {err:#}"));
            Err(UNREADABLE.into())
        }
        None => {
            out.info("update: copying the installer did not finish in time");
            Err(UNREADABLE.into())
        }
    }
}

/// Copy at most `size + 1` bytes of `source` into the new file `to`: one byte more than published
/// already says it is not the build, and reading stops there. `to` is made new, so nothing that
/// was there is written through.
fn copy_capped(source: File, to: &Path, size: u64) -> std::io::Result<()> {
    let mut target = OpenOptions::new().write(true).create_new(true).open(to)?;
    std::io::copy(&mut source.take(size.saturating_add(1)), &mut target)?;
    target.sync_all()
}

/// The copy is the published build: its size and SHA-256, then the version its payload says.
fn check_copy(spec: &InstallerSpec, copy: &Path, pending: &PendingUpdate) -> Result<(), String> {
    let unreadable = |err: std::io::Error| format!("can't read the copied installer ({err})");
    let mut file = File::open(copy).map_err(unreadable)?;
    if file.metadata().map_err(unreadable)?.len() != pending.size {
        return Err(NOT_PUBLISHED.into());
    }
    if sha256_of(&mut file).map_err(unreadable)? != pending.sha256.to_ascii_lowercase() {
        return Err(NOT_PUBLISHED.into());
    }
    file.seek(SeekFrom::Start(0)).map_err(unreadable)?;
    // The published file, but is it this product's setup for that version? The version is what
    // the app compares itself with afterwards, so a build published under another version's
    // name is not installed under it.
    match ni_payload::locate(&mut file, &spec.payload_magic) {
        Ok(Some(located)) if located.manifest.app_version == pending.version => Ok(()),
        _ => Err(format!(
            "the downloaded installer is not {} {}",
            spec.app_name, pending.version
        )),
    }
}

fn sha256_of(file: &mut File) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut context = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        context.update(&buffer[..read]);
    }
    Ok(context
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Run the checked copy and wait for it, then see the app running again: `Ok` once it
/// installed.
fn run_setup(
    copy: &Path,
    app_dir: &Path,
    setup_log: &Path,
    platform: &mut dyn Platform,
    out: &mut Output,
) -> Result<String, String> {
    let args = setup_args(setup_log);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    out.info(format!(
        "update: running {} {}",
        copy.display(),
        args.join(" ")
    ));
    let ran = platform.run(copy, &args, SETUP_LIMIT);
    // However Setup ended (it failed or crashed after stopping the app, or ran out of time), the
    // app must be running afterwards; a successful Setup has started it already.
    if !platform.app_runs(RESTART_WAIT) {
        out.info("update: the app is not running after Setup; starting it");
        platform.start_app(app_dir, out);
    }
    match ran {
        Ok(Some(0)) => Ok("installed".into()),
        // The detail is for the app's screen; the helper's log names Setup's.
        Ok(Some(code)) => Err(format!("Setup failed (exit code {code})")),
        Ok(None) => Err(format!(
            "Setup had not finished after {} minutes, so it was stopped",
            SETUP_LIMIT.as_secs() / 60
        )),
        Err(err) => Err(format!("Setup could not be started ({err:#})")),
    }
}

#[cfg(test)]
#[path = "apply_update_tests.rs"]
mod tests;
