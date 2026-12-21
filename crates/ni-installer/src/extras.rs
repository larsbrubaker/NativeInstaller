//! The optional capabilities a product can turn on in its [`InstallerSpec`](crate::InstallerSpec)
//! (`extras`): each one is off in [`Extras::default()`]:
//!
//! - prerequisites: third-party installers the payload carries, run when what they install is
//!   missing ([`crate::prerequisites`]);
//! - the product's own command-line switches (`/CONFIG=<file>`), checked before Setup starts and
//!   handed to the product's install step ([`crate::args::Switches`]);
//! - the product's own wizard pages, between the welcome page and the progress page
//!   ([`crate::wizard::pages`]), and an install folder the operator may change;
//! - a supervisor: a program of the product's own that starts the app and starts it again when
//!   it dies, which the logon task and the shortcuts run instead of the app;
//! - what a product that predates the engine's conventions still needs: the app started through
//!   a console host, more programs to stop, folders under Program Files every user may write
//!   to, another installer's leftovers, more to remove on uninstall, and its own icons;
//! - what a desktop app needs instead of a program that runs all day: no logon task
//!   (started from the finish page, unelevated, as the desktop user), its file types, and taking
//!   over from the Inno Setup install it replaces ([`crate::previous`]);
//! - a Windows Explorer thumbnail handler the payload carries, registered for the product's file
//!   extensions ([`crate::thumbnail`]);
//! - the side-panel look: a picture per page down the window's left edge, with the product's
//!   colours ([`crate::side_panel`]);
//! - unattended updates: an app that runs unelevated hands a build it downloaded to an elevated
//!   Setup through the update task ([`crate::update_task`], [`crate::apply_update`]).

use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use crate::apply_update::{FindUpdate, PendingUpdate, UpdateTask};
use crate::args::Switches;
pub use crate::side_panel::{Color, PageColors, Picture, SidePanel};
use crate::system::Folder;
pub use crate::thumbnail::ThumbnailHandler;
use crate::wizard::pages::PagesFactory;

/// A product's capabilities beyond the engine's defaults. `Extras::default()` turns them all off.
#[derive(Default)]
pub struct Extras {
    /// Third-party installers the payload carries under [`crate::prerequisites::DIR`], run in
    /// this order, each only when what it installs is missing. Their files are never installed.
    pub prerequisites: &'static [Prerequisite],
    /// The product's own `/NAME=value` switches (`CONFIG`), taken off the command line before
    /// anything else ([`crate::args::Args::claim`]); the product's step gets them.
    pub switches: &'static [&'static str],
    /// Checks the product's switches before Setup changes anything (a `/CONFIG=` file that does
    /// not exist, say): `Err` is the reason, and Setup does not start.
    pub check_switches: Option<CheckSwitches>,
    /// The product's own wizard pages, shown between the welcome page and the progress page.
    pub pages: Option<PagesFactory>,
    /// The welcome page lets the operator change the install folder on a first install (an
    /// upgrade always stays where it is).
    pub choose_dir: bool,
    /// The wizard window's logical size, when the product's pages need more room than the
    /// engine's own.
    pub window_size: Option<(f64, f64)>,
    /// The wizard window's icon.
    pub window_icon: Option<WindowIcon>,
    /// A program in the install dir that keeps the app running: it starts the app exe and starts
    /// it again when it dies (`sample-app-watcher.exe`, say). When set, the logon task and the
    /// shortcuts run it instead of the app exe (so the restart after an upgrade, which runs the
    /// logon task, does too), and Setup stops it before the app exe, so it cannot start the app
    /// again in between. A running supervisor counts as the app running when Setup decides
    /// whether to start it again afterwards. The app exe is still what Setup installs, what the
    /// update helper looks for to tell whether the app runs, and what names its folders.
    pub supervisor: Option<&'static str>,
    /// A program in `System32` that runs the app (or its [`Extras::supervisor`]), given the app exe's quoted path as its only
    /// argument, for the logon task and the shortcuts: `conhost.exe`, so a console app gets a
    /// classic console window rather than a Windows Terminal tab.
    pub launch_through: Option<&'static str>,
    /// More programs Setup stops after the app exe, with whatever they started: what the app
    /// itself starts and keeps running (a watcher that keeps a server running, say).
    pub also_stop: &'static [&'static str],
    /// Folders under the install dir the app writes in (`logs`, `crashes/pending`). When there are
    /// any, Setup makes them and lets every user (`BUILTIN\Users`) modify them and the install
    /// dir itself, as Inno Setup's `users-modify` did. Off, the install dir stays read-only for
    /// users, which is the engine's own convention.
    pub writable_dirs: &'static [&'static str],
    /// Files another installer left in the install dir that Setup removes (Inno Setup's
    /// `unins000.exe`), relative to the install dir.
    pub obsolete_files: &'static [&'static str],
    /// Files the app or Setup makes in the install dir that the uninstaller removes as well
    /// (`config.toml`), relative to the install dir.
    pub uninstall_files: &'static [&'static str],
    /// Folders the app makes in the install dir that the uninstaller removes, with everything in
    /// them (`logs`), relative to the install dir.
    pub uninstall_dirs: &'static [&'static str],
    /// The Apps & Features entry's icon, relative to the install dir. By default it is the
    /// uninstaller's, which carries the setup's icon.
    pub entry_icon: Option<&'static str>,
    /// The icon the app's shortcuts show, given the install dir once the product's step has run.
    /// `None` (or no hook): the app exe's own.
    pub shortcut_icon: Option<ShortcutIcon>,
    /// The app's Start-menu shortcut goes straight into the Programs folder, as Windows asks of an
    /// app with one program, so Start lists the app itself under its own name and icon. There is
    /// then no "Uninstall" shortcut: Apps & Features removes the app. Off, the two shortcuts go
    /// in a folder named after the app, which Start lists as a closed folder. An upgrade from
    /// either layout removes the other's shortcuts.
    pub start_menu_direct: bool,
    /// A desktop app, started by the user rather than at logon: Setup registers no logon task
    /// (and removes a stale one of the spec's `task_name`). The finish page's "Start <app> now"
    /// then starts the app as the desktop's signed-in user, unelevated (through the shell's
    /// process, never from elevated Setup); a silent install starts nothing. Without a data
    /// folder no account is recorded either: nothing would use it.
    pub no_logon_task: bool,
    /// File types the app opens: each one's ProgID (named, iconed and opened with the app exe,
    /// `"<app exe>" "%1"`) and its place in the extension's "Open with" list, under
    /// HKLM\Software\Classes. The uninstaller removes the ProgID and that one "Open with" value,
    /// never what another app registered for the extension.
    pub file_types: &'static [FileType],
    /// Folders another installer left in the install dir (an old `.NET` `runtimes`), relative to
    /// it: on every install, whatever in them this install did not put there goes, then the
    /// folders when empty. A link or junction in them is left, never followed.
    pub obsolete_dirs: &'static [&'static str],
    /// The Apps & Features key of the installer this one replaces (an Inno Setup one,
    /// `{11111111-...}_is1`): removed on install (from HKLM, its 32-bit view and HKCU), so only
    /// one entry for the app remains. Its uninstaller is never run; its files go through
    /// `obsolete_files` and `obsolete_dirs`.
    pub previous_entry: Option<&'static str>,
    /// That installer's shortcuts (`.lnk`, relative to the all-users Start-menu Programs folder or
    /// the public desktop): removed on install, with their folder when it is left empty.
    pub previous_shortcuts: &'static [(Folder, &'static str)],
    /// Unattended updates: Setup registers the update task, which the app's account may run to
    /// have a build it downloaded installed as SYSTEM, and the product says which build that is
    /// ([`UpdateTask::find`]). See [`crate::apply_update`].
    pub update: Option<UpdateTask>,
    /// The wizard's side-panel look ([`SidePanel`]): a picture per page down the window's left
    /// edge, the product's mark and name over it, and the page beside it in the product's
    /// colours. Off, the engine's own look (a header band over the page).
    pub side_panel: Option<SidePanel>,
    /// A desktop app's ([`Extras::no_logon_task`]) line on the finish page, under "Start <app>
    /// now": where its user finds it ("You will find SampleDraw in the Start menu, ...").
    pub finish_note: Option<&'static str>,
    /// A Windows Explorer thumbnail handler the payload carries ([`ThumbnailHandler`], a COM DLL
    /// implementing `IThumbnailProvider`): Setup registers it for every user, for the extensions
    /// it names, and the uninstaller removes it, leaving another app's handler for an extension
    /// alone. See [`crate::thumbnail`].
    pub thumbnail_handler: Option<ThumbnailHandler>,
}

/// A file type the app opens ([`Extras::file_types`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileType {
    /// With its dot: `.sdoc`.
    pub extension: &'static str,
    /// The type's own key: `SampleDraw.sdoc`. Made once per type; never change it.
    pub prog_id: &'static str,
    /// What Explorer calls a file of this type: `SampleDraw Document`.
    pub description: &'static str,
}

impl Extras {
    /// Capabilities that cannot be on together, as the reason Setup does not start:
    /// - the update task runs the uninstaller from the install folder as SYSTEM, so that folder
    ///   must be admin-only, and `writable_dirs` opens it to every user;
    /// - the update task is registered for the account the logon task runs as, and restarts the
    ///   app through that task: a desktop app without one (`no_logon_task`) has neither.
    ///
    /// And a thumbnail handler whose names could reach other registry keys or another folder.
    pub fn problem(&self) -> Option<&'static str> {
        if self
            .thumbnail_handler
            .is_some_and(|handler| !handler.is_plain())
        {
            return Some(
                "This setup is built wrong: its thumbnail handler (`thumbnail_handler`) needs a \
                 class id in braces, a DLL inside the install folder and extensions with their dots.",
            );
        }
        if self.update.is_some() && !self.writable_dirs.is_empty() {
            return Some(
                "This setup is built wrong: unattended updates (`update`) and folders every user \
                 may write in (`writable_dirs`) cannot both be on, since the update task runs a \
                 program from the install folder as SYSTEM.",
            );
        }
        (self.update.is_some() && self.no_logon_task).then_some(
            "This setup is built wrong: unattended updates (`update`) and a desktop app without a \
             logon task (`no_logon_task`) cannot both be on, since the update task runs for the \
             logon task's account and starts the app again through that task.",
        )
    }
}

/// See [`Extras::check_switches`].
pub type CheckSwitches = Box<dyn Fn(&Switches) -> Result<(), String> + Send + Sync>;

/// See [`Extras::shortcut_icon`].
pub type ShortcutIcon = Box<dyn Fn(&Path) -> Option<PathBuf> + Send + Sync>;

/// A third-party installer the payload carries, run when what it installs is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prerequisite {
    /// Its path in the payload, under [`crate::prerequisites::DIR`]. The rest of its files (an
    /// unpacked installer's) may sit beside it there.
    pub payload_path: &'static str,
    /// What the log and the operator call it: `Ghostscript 9.27`.
    pub name: &'static str,
    /// It is installed when this file exists.
    pub installed: &'static str,
    /// What makes it install without a prompt. It runs in its own folder, with its files.
    pub args: &'static [&'static str],
}

/// The wizard window's icon: RGBA pixels, row by row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowIcon {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// What the product's wizard pages chose, for the product's own step to read back
/// ([`Choices::get`]). The engine only carries it.
#[derive(Clone)]
pub struct Choices(Arc<dyn Any + Send + Sync>);

impl Choices {
    pub fn new<T: Any + Send + Sync>(value: T) -> Self {
        Self(Arc::new(value))
    }

    /// The pages' value, if it is a `T`.
    pub fn get<T: Any>(&self) -> Option<&T> {
        self.0.downcast_ref()
    }
}

/// The same choices: the one value the pages made, carried along.
impl PartialEq for Choices {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Choices {}

impl std::fmt::Debug for Choices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Choices(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_give_back_what_the_pages_put_in() {
        let choices = Choices::new(String::from("reconfigure"));
        assert_eq!(
            choices.get::<String>().map(String::as_str),
            Some("reconfigure")
        );
        assert_eq!(choices.get::<u32>(), None);
        assert_eq!(choices.clone(), choices);
        assert_ne!(Choices::new(String::from("reconfigure")), choices);
    }

    #[test]
    fn everything_is_off_by_default() {
        let extras = Extras::default();
        assert!(extras.prerequisites.is_empty() && extras.switches.is_empty());
        assert!(extras.check_switches.is_none() && extras.pages.is_none());
        assert!(!extras.choose_dir && extras.window_size.is_none());
        assert!(extras.launch_through.is_none() && extras.also_stop.is_empty());
        assert!(extras.supervisor.is_none());
        assert!(extras.writable_dirs.is_empty() && extras.obsolete_files.is_empty());
        assert!(extras.uninstall_files.is_empty() && extras.uninstall_dirs.is_empty());
        assert!(extras.entry_icon.is_none() && extras.shortcut_icon.is_none());
        assert!(!extras.no_logon_task && extras.file_types.is_empty());
        assert!(extras.obsolete_dirs.is_empty() && extras.previous_entry.is_none());
        assert!(extras.previous_shortcuts.is_empty());
        assert!(extras.update.is_none());
        assert!(extras.side_panel.is_none() && extras.finish_note.is_none());
        assert!(extras.thumbnail_handler.is_none());
        assert_eq!(extras.problem(), None);
    }

    /// A thumbnail handler whose names could reach other registry keys or folders stops Setup.
    #[test]
    fn a_thumbnail_handler_with_bad_names_is_refused() {
        let handler = ThumbnailHandler {
            clsid: "{6F0A9D2E-3B1C-4E5A-9C7D-1A2B3C4D5E6F}",
            dll: "sample_thumbnails.dll",
            description: "Sample Thumbnail Handler",
            extensions: &[".sdoc"],
        };
        let mut extras = Extras {
            thumbnail_handler: Some(handler),
            ..Extras::default()
        };
        assert_eq!(extras.problem(), None);
        extras.thumbnail_handler = Some(ThumbnailHandler {
            dll: "../elsewhere.dll",
            ..handler
        });
        assert!(extras.problem().unwrap().contains("`thumbnail_handler`"));
    }

    /// The update task runs a program from the install folder as SYSTEM: a folder every user may
    /// write in cannot be its.
    #[test]
    fn unattended_updates_and_writable_folders_are_refused_together() {
        let mut extras = Extras {
            writable_dirs: &["logs"],
            ..Extras::default()
        };
        assert_eq!(extras.problem(), None);
        extras.update = Some(UpdateTask {
            task_name: "Example Sample App Update",
            min_version: "1.0",
            find: Box::new(|_| Err("not asked".into())),
        });
        let problem = extras.problem().unwrap();
        assert!(problem.contains("cannot both be on"));
        // The message is one sentence on one line: a lost line continuation would leave a run
        // of the source indentation in it.
        assert!(!problem.contains("  "), "{problem}");
        extras.writable_dirs = &[];
        assert_eq!(extras.problem(), None);
    }

    /// The update task runs for the logon task's account and restarts the app through that task:
    /// a desktop app without one cannot have unattended updates.
    #[test]
    fn unattended_updates_and_no_logon_task_are_refused_together() {
        let mut extras = Extras {
            no_logon_task: true,
            ..Extras::default()
        };
        assert_eq!(extras.problem(), None);
        extras.update = Some(UpdateTask {
            task_name: "Example Sample App Update",
            min_version: "1.0",
            find: Box::new(|_| Err("not asked".into())),
        });
        let problem = extras.problem().unwrap();
        assert!(problem.contains("`no_logon_task`"));
        assert!(!problem.contains("  "), "{problem}");
        extras.no_logon_task = false;
        assert_eq!(extras.problem(), None);
    }
}
