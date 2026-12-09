//! What a product tells the engine about itself: [`InstallerSpec`], the one value a product's stub
//! passes to [`crate::run`]. Plain data (names, keys, folders, wording) plus two callbacks: the
//! product's own install step ([`InstallerSpec::post_install`]) and uninstall step
//! ([`InstallerSpec::pre_uninstall`]), and the optional capabilities in [`Extras`] (all off by
//! default). `layout.rs` derives the paths and keys from it; every other module reads it, and
//! nothing in the engine names a product.

use std::path::{Path, PathBuf};

/// The payload trailer's magic, re-exported so a product's spec needs no `ni-payload` of its own.
pub use ni_payload::Magic;

use crate::args::Switches;
use crate::extras::{Choices, Extras};
use crate::output::Output;

/// The product's own install step, and the output to report on. `false` when it failed and has
/// said so on the output: the program is installed but needs attention.
///
/// With a data folder it runs once that is made and secured for the app's account (never when it
/// could not be); without one, once the program files are in place. Either way on every install
/// and upgrade.
pub type PostInstall = Box<dyn Fn(&Installing, &mut Output) -> bool + Send + Sync>;

/// What the product's install step is told about this install.
#[derive(Debug, Clone, Copy)]
pub struct Installing<'a> {
    /// The install dir, the program's files in place.
    pub app_dir: &'a Path,
    /// The data folder, secured ([`InstallerSpec::data_dir`]); `None` for a product without one.
    pub data_dir: Option<&'a Path>,
    /// The version being installed.
    pub version: &'a str,
    /// The product's own switches from the command line ([`Extras::switches`]).
    pub switches: &'a Switches,
    /// What the product's wizard pages chose ([`Extras::pages`]); `None` on a silent install.
    pub choices: Option<&'a Choices>,
}

/// The product's own uninstall step, given the install dir, run before the uninstaller changes
/// anything. It reports on the output; it cannot stop the uninstall.
pub type PreUninstall = Box<dyn Fn(&Path, &mut Output) + Send + Sync>;

/// Everything the engine needs to know about the product it installs.
pub struct InstallerSpec {
    /// The product's name, as Windows and the operator see it: the wizard's title, the Apps &
    /// Features entry, the Start-menu folder and shortcuts. `Sample App`.
    pub app_name: &'static str,
    pub publisher: &'static str,
    /// The setup program's own version (the product's `CARGO_PKG_VERSION`), in its log.
    pub version: &'static str,
    /// The program the payload installs, the logon task starts and Setup stops before replacing
    /// it. Its stem also names the uninstaller's scratch folders and the wizard's window.
    pub app_exe: &'static str,
    /// The Apps & Features entry's key under `...\CurrentVersion\Uninstall`, braces included.
    /// Made once per product; never change it, or an upgrade would add a second entry instead of
    /// replacing the first.
    pub uninstall_guid: &'static str,
    /// Where a new install goes, under `%ProgramFiles%`: `Example\SampleApp`. Its
    /// last part also names the setup logs in `%TEMP%`.
    pub install_dir: &'static str,
    /// The HKLM key where Setup records the app's Windows account (a SID string, in
    /// [`InstallerSpec::account_value`]). Only administrators may change HKLM\SOFTWARE; an
    /// upgrade trusts this record, never what a logon task (which any user can register under
    /// our name) says. Removed, key and all, on uninstall.
    pub account_key: &'static str,
    pub account_value: &'static str,
    /// The logon Scheduled Task's name in Task Scheduler.
    pub task_name: &'static str,
    /// The trailer magic this product's setup exes carry (`ni_payload`).
    pub payload_magic: Magic,
    /// The product's data folder (`%ProgramData%\...`): made and limited to SYSTEM, the
    /// Administrators and the app's account on install, left in place on uninstall. `None` for a
    /// product that keeps nothing private (the app's account is still recorded).
    pub data_dir: Option<PathBuf>,
    /// The files every version installs, relative to the install dir, for an uninstall that
    /// finds no record of what it installed. The uninstaller is added to them.
    pub installed_files: &'static [&'static str],
    pub wording: Wording,
    pub welcome: Welcome,
    pub post_install: PostInstall,
    pub pre_uninstall: Option<PreUninstall>,
    /// The optional capabilities; `Extras::default()` for none.
    pub extras: Extras,
}

/// How the engine's own sentences speak of the product.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wording {
    /// What the running program is called in a sentence, lower case: `sample`, as in "Setup
    /// stops the sample before it replaces its files".
    pub noun: &'static str,
    /// What the data folder keeps safe, for when Setup could not secure it: `its settings`, as in
    /// "until then the sample cannot keep its settings safe".
    pub data_dir_keeps: &'static str,
    /// The uninstall page's note on what stays behind in the data folder, a whole sentence.
    pub uninstall_keeps: &'static str,
}

/// The welcome page's product-specific lines, worked out by the product before [`crate::run`]
/// (from its settings, say).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Welcome {
    /// What the install is for, ending the intro: `for https://example.com` makes "Installs
    /// Sample App 0.2.0 for https://example.com."
    pub target: String,
    /// The note under the install folder: where the settings are and what Setup does with them.
    pub note: String,
    /// The note is a problem the operator must fix; the page shows it as an error.
    pub note_is_problem: bool,
}

impl std::fmt::Debug for InstallerSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstallerSpec")
            .field("app_name", &self.app_name)
            .field("app_exe", &self.app_exe)
            .field("uninstall_guid", &self.uninstall_guid)
            .field("task_name", &self.task_name)
            .finish_non_exhaustive()
    }
}

/// A product for the engine's own tests: every value made up, its post-install step writing
/// `settings.txt` into the data folder (once, as a product's first settings file would be).
#[cfg(test)]
pub(crate) fn sample() -> InstallerSpec {
    InstallerSpec {
        app_name: "Sample App",
        publisher: "Example",
        version: "0.1.0",
        app_exe: "sample-app.exe",
        uninstall_guid: "{00000000-0000-4000-8000-000000000000}",
        install_dir: r"Example\SampleApp",
        account_key: r"SOFTWARE\Example\SampleApp",
        account_value: "AppAccountSid",
        task_name: "Example Sample App",
        payload_magic: *b"NISAMPLE",
        data_dir: Some(PathBuf::from(r"C:\ProgramData\Example\SampleApp")),
        installed_files: &["sample-app.exe", "sample_app.pdb"],
        wording: Wording {
            noun: "sample",
            data_dir_keeps: "its settings",
            uninstall_keeps: "The sample's settings in ProgramData stay.",
        },
        welcome: Welcome {
            target: "for the sample server".into(),
            note: "Setup writes the settings once.".into(),
            note_is_problem: false,
        },
        post_install: Box::new(|step, out| {
            let Some(data_dir) = step.data_dir else {
                return true;
            };
            let path = data_dir.join("settings.txt");
            if path.exists() {
                out.info(format!("{} is kept as it is", path.display()));
                return true;
            }
            match std::fs::write(&path, format!("written by {}", step.version)) {
                Ok(()) => true,
                Err(err) => {
                    out.error(format!("Could not write {}: {err}", path.display()));
                    false
                }
            }
        }),
        pre_uninstall: None,
        extras: Extras::default(),
    }
}
