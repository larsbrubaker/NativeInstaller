//! What goes where: the names the installer ([`crate::install`]), the uninstaller
//! ([`crate::uninstall`]) and the logon task ([`crate::logon_task`]) agree on. The engine's own
//! names are constants here; a product's are derived from its [`InstallerSpec`].

use std::path::{Path, PathBuf};

use crate::extras::FileType;
use crate::spec::InstallerSpec;

/// The uninstaller: this exe without its payload.
pub const UNINSTALLER: &str = "uninstall.exe";
/// What the uninstaller removes besides the files it installed: the record of those files.
pub const RECORD: &str = "uninstall.json";

/// `C:\Windows\System32`.
pub fn system_dir() -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("System32")
}

/// Where file types are registered for every user, under HKLM.
pub const CLASSES: &str = r"SOFTWARE\Classes";

/// One registry value: `(key under HKLM, value name ("" is the key's default), data)`.
pub type RegistryValue = (String, String, String);

/// The registry values that register `file_type` for the app exe `app`: the ProgID's name, icon
/// and open command, and the ProgID in the extension's "Open with" list. `None` for a type whose
/// names could reach another key (no leading dot, a backslash): a product's mistake, never
/// written.
pub fn file_type_values(app: &Path, file_type: &FileType) -> Option<Vec<RegistryValue>> {
    if !file_type_is_plain(file_type) {
        return None;
    }
    let app = app.display();
    let key = prog_id_key(file_type);
    Some(vec![
        (key.clone(), String::new(), file_type.description.to_owned()),
        (
            format!(r"{key}\DefaultIcon"),
            String::new(),
            format!("\"{app}\",0"),
        ),
        (
            format!(r"{key}\shell\open\command"),
            String::new(),
            format!("\"{app}\" \"%1\""),
        ),
        (
            open_with_key(file_type),
            file_type.prog_id.to_owned(),
            String::new(),
        ),
    ])
}

/// Its extension (`.sdoc`) and ProgID name one key each, not a path to another.
pub fn file_type_is_plain(file_type: &FileType) -> bool {
    let plain = |name: &str| !name.is_empty() && !name.contains(['\\', '/']);
    let extension = file_type.extension;
    extension.starts_with('.')
        && extension.len() > 1
        && plain(extension)
        && plain(file_type.prog_id)
}

/// The type's own key under HKLM, removed with everything in it on uninstall.
pub fn prog_id_key(file_type: &FileType) -> String {
    format!(r"{CLASSES}\{}", file_type.prog_id)
}

/// The extension's "Open with" list, where each app that opens it names its ProgID.
pub fn open_with_key(file_type: &FileType) -> String {
    format!(r"{CLASSES}\{}\OpenWithProgids", file_type.extension)
}

/// Where an installer's Apps & Features entry `key` may be, relative to its root: HKLM's 64-bit
/// and 32-bit views (`false`), and HKCU (`true`). `None` for a key name that could reach another
/// key.
pub fn previous_entry_keys(key: &str) -> Option<[(bool, String); 3]> {
    if key.is_empty() || key.contains(['\\', '/']) {
        return None;
    }
    let tail = format!(r"Microsoft\Windows\CurrentVersion\Uninstall\{key}");
    Some([
        (false, format!(r"SOFTWARE\{tail}")),
        (false, format!(r"SOFTWARE\WOW6432Node\{tail}")),
        (true, format!(r"Software\{tail}")),
    ])
}

/// Remove the Apps & Features entry `key` from every place [`previous_entry_keys`] names with
/// `delete` (`(under HKCU, path) -> whether it was there`): whether it was anywhere. Every place
/// is tried though one fails, so a key HKLM's 32-bit view refuses doesn't keep the HKCU one; the
/// failures are reported together.
pub fn delete_previous_entry_with(
    key: &str,
    mut delete: impl FnMut(bool, &str) -> std::io::Result<bool>,
) -> anyhow::Result<bool> {
    let keys = previous_entry_keys(key)
        .ok_or_else(|| anyhow::anyhow!("{key:?} is not an Apps & Features key name"))?;
    let mut found = false;
    let mut failed = Vec::new();
    for (current_user, path) in keys {
        match delete(current_user, &path) {
            Ok(was) => found |= was,
            Err(err) => {
                let root = if current_user { "HKCU" } else { "HKLM" };
                failed.push(format!(r"{root}\{path}: {err}"));
            }
        }
    }
    if !failed.is_empty() {
        anyhow::bail!("removing {}", failed.join("; "));
    }
    Ok(found)
}

impl InstallerSpec {
    /// The Apps & Features entry's key under HKLM.
    pub fn uninstall_key(&self) -> String {
        format!(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{}",
            self.uninstall_guid
        )
    }

    /// The files every version installs, the uninstaller last, for an uninstall that finds no
    /// [`RECORD`].
    pub fn installed_files(&self) -> Vec<String> {
        self.installed_files
            .iter()
            .copied()
            .chain([UNINSTALLER])
            .map(str::to_owned)
            .collect()
    }

    /// Where a new install goes: [`InstallerSpec::install_dir`] under `%ProgramFiles%`.
    pub fn default_dir(&self) -> PathBuf {
        let program_files = std::env::var_os("ProgramFiles")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
        self.install_dir
            .split('\\')
            .fold(program_files, |dir, part| dir.join(part))
    }

    /// The Start-menu folder and its two shortcuts, and the desktop shortcut.
    pub fn start_menu_folder(&self, programs: &Path) -> PathBuf {
        programs.join(self.app_name)
    }
    /// Whether `link` is a Start-menu shortcut an install of this product makes, in either
    /// layout ([`crate::extras::Extras::start_menu_direct`]): a `.lnk` in the product's own
    /// folder, or the app's own shortcut straight in `programs`, which holds other apps' too.
    pub fn is_start_menu_shortcut(&self, programs: &Path, link: &Path) -> bool {
        let is_lnk = link
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"));
        let in_folder = link.parent() == Some(self.start_menu_folder(programs).as_path());
        (is_lnk && in_folder) || link == programs.join(self.app_shortcut_name())
    }
    pub fn app_shortcut_name(&self) -> String {
        format!("{}.lnk", self.app_name)
    }
    pub fn uninstall_shortcut_name(&self) -> String {
        format!("Uninstall {}.lnk", self.app_name)
    }

    /// The app exe's name without `.exe`: `sample-app`.
    fn exe_stem(&self) -> &str {
        Path::new(self.app_exe)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or(self.app_exe)
    }

    /// What the setup logs in `%TEMP%` start with: the install dir's last part,
    /// `SampleApp`.
    pub fn log_name(&self) -> &str {
        self.install_dir
            .rsplit('\\')
            .next()
            .unwrap_or(self.install_dir)
    }

    /// The uninstaller's scratch folders in `%TEMP%` start with this.
    pub fn scratch_prefix(&self) -> String {
        format!("{}-uninstall-", self.exe_stem())
    }

    /// The prerequisites' scratch folders in `%TEMP%` start with this.
    pub fn prerequisites_prefix(&self) -> String {
        format!("{}-prerequisites-", self.exe_stem())
    }

    /// The unattended update's scratch folders (SYSTEM's `%TEMP%`, [`crate::apply_update`])
    /// start with this.
    pub fn update_prefix(&self) -> String {
        format!("{}-update-", self.exe_stem())
    }

    /// What the logon task and the app's shortcuts run, and its arguments: the app exe in
    /// `app_dir` itself (or the supervisor that keeps it running,
    /// [`crate::extras::Extras::supervisor`]), or the program in `System32` that runs it
    /// ([`crate::extras::Extras::launch_through`]) with its quoted path.
    pub fn launch_command(&self, app_dir: &Path) -> (PathBuf, String) {
        let app = app_dir.join(self.launched_exe());
        match self.extras.launch_through {
            Some(host) => (system_dir().join(host), format!("\"{}\"", app.display())),
            None => (app, String::new()),
        }
    }

    /// The exe the logon task and the shortcuts start: the supervisor when there is one
    /// ([`crate::extras::Extras::supervisor`]), the app exe otherwise.
    pub fn launched_exe(&self) -> &'static str {
        self.extras.supervisor.unwrap_or(self.app_exe)
    }

    /// Whether the app counts as running when Setup stops it, so that Setup starts it again
    /// afterwards: the app exe runs, or its supervisor does ([`crate::extras::Extras::supervisor`]),
    /// which is waiting to start the app again after a crash. `is_running` says whether a program
    /// runs.
    pub fn app_is_running(&self, is_running: impl Fn(&str) -> bool) -> bool {
        is_running(self.app_exe) || self.extras.supervisor.is_some_and(&is_running)
    }

    /// The programs Setup stops, in order: the supervisor (when there is one) first, so it cannot
    /// start the app again, then the app exe, so it cannot start the others again in between
    /// ([`crate::extras::Extras::supervisor`], [`crate::extras::Extras::also_stop`]).
    pub fn programs_to_stop(&self) -> Vec<&'static str> {
        self.extras
            .supervisor
            .into_iter()
            .chain(std::iter::once(self.app_exe))
            .chain(self.extras.also_stop.iter().copied())
            .collect()
    }

    /// The product as the publisher's: `Example Sample App`, but not twice over for
    /// a product whose name already says it.
    pub fn publisher_and_name(&self) -> String {
        if self.app_name.starts_with(self.publisher) {
            self.app_name.to_owned()
        } else {
            format!("{} {}", self.publisher, self.app_name)
        }
    }

    /// The setup stub's own name, as the wizard's window reports itself:
    /// `sample-app-setup`.
    pub fn setup_name(&self) -> String {
        format!("{}-setup", self.exe_stem())
    }

    /// [`Wording::noun`](crate::spec::Wording::noun) at the start of a sentence: `Sample`.
    pub fn noun_capitalized(&self) -> String {
        let mut chars = self.wording.noun.chars();
        chars
            .next()
            .map(|first| first.to_uppercase().chain(chars).collect())
            .unwrap_or_default()
    }

    /// The running program in the middle of a sentence: `the sample` for a program that runs
    /// all day, and a desktop app ([`crate::extras::Extras::no_logon_task`]) by its name,
    /// `SampleDraw`, as its user speaks of it ("the SampleDraw" reads wrong).
    pub fn the_app(&self) -> String {
        if self.extras.no_logon_task {
            self.app_name.to_owned()
        } else {
            format!("the {}", self.wording.noun)
        }
    }

    /// The progress step's verb for taking the program down before its files change: a
    /// desktop app is `Closing`, a program that runs all day is `Stopping`.
    pub fn stopping(&self) -> &'static str {
        if self.extras.no_logon_task {
            "Closing"
        } else {
            "Stopping"
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::spec::sample;

    #[test]
    fn the_products_names_are_derived_from_its_spec() {
        let spec = sample();
        assert_eq!(
            spec.uninstall_key(),
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{00000000-0000-4000-8000-000000000000}"
        );
        assert_eq!(
            spec.installed_files(),
            ["sample-app.exe", "sample_app.pdb", "uninstall.exe"]
        );
        assert!(spec
            .default_dir()
            .ends_with(std::path::Path::new("Example").join("SampleApp")));
        assert_eq!(spec.log_name(), "SampleApp");
        assert_eq!(spec.scratch_prefix(), "sample-app-uninstall-");
        assert_eq!(spec.setup_name(), "sample-app-setup");
        assert_eq!(spec.noun_capitalized(), "Sample");
        assert_eq!(spec.app_shortcut_name(), "Sample App.lnk");
        assert_eq!(spec.uninstall_shortcut_name(), "Uninstall Sample App.lnk");
        assert_eq!(spec.prerequisites_prefix(), "sample-app-prerequisites-");
        assert_eq!(spec.update_prefix(), "sample-app-update-");
        assert_eq!(spec.publisher_and_name(), "Example Sample App");
    }

    /// By default the app exe runs itself and is all Setup stops; a product may run it through a
    /// console host and stop what it keeps running too.
    #[test]
    fn what_runs_the_app_and_what_is_stopped() {
        let mut spec = sample();
        let app_dir = std::path::Path::new(r"C:\app");
        let (command, arguments) = spec.launch_command(app_dir);
        assert_eq!(command, app_dir.join("sample-app.exe"));
        assert_eq!(arguments, "");
        assert_eq!(spec.programs_to_stop(), ["sample-app.exe"]);

        spec.extras.launch_through = Some("conhost.exe");
        spec.extras.also_stop = &["sample-server.exe"];
        let (command, arguments) = spec.launch_command(app_dir);
        assert_eq!(command, super::system_dir().join("conhost.exe"));
        assert_eq!(
            arguments,
            format!("\"{}\"", app_dir.join("sample-app.exe").display())
        );
        assert_eq!(
            spec.programs_to_stop(),
            ["sample-app.exe", "sample-server.exe"]
        );

        spec.app_name = "Example Sample App";
        assert_eq!(spec.publisher_and_name(), "Example Sample App");
    }

    /// A file type is the ProgID's name, icon and open command, and one "Open with" value; a
    /// name that could reach another key is never written.
    #[test]
    fn a_file_type_is_its_prog_id_and_one_open_with_value() {
        use crate::extras::FileType;
        let sdoc = FileType {
            extension: ".sdoc",
            prog_id: "SampleDraw.sdoc",
            description: "SampleDraw Document",
        };
        let app = std::path::Path::new(r"C:\Program Files\SampleDraw\SampleDraw.exe");
        let values = super::file_type_values(app, &sdoc).unwrap();
        let value =
            |key: &str, name: &str, data: &str| (key.to_owned(), name.to_owned(), data.to_owned());
        assert_eq!(
            values,
            [
                value(
                    r"SOFTWARE\Classes\SampleDraw.sdoc",
                    "",
                    "SampleDraw Document"
                ),
                value(
                    r"SOFTWARE\Classes\SampleDraw.sdoc\DefaultIcon",
                    "",
                    r#""C:\Program Files\SampleDraw\SampleDraw.exe",0"#
                ),
                value(
                    r"SOFTWARE\Classes\SampleDraw.sdoc\shell\open\command",
                    "",
                    r#""C:\Program Files\SampleDraw\SampleDraw.exe" "%1""#
                ),
                value(
                    r"SOFTWARE\Classes\.sdoc\OpenWithProgids",
                    "SampleDraw.sdoc",
                    ""
                ),
            ]
        );
        for bad in [
            FileType {
                extension: "sdoc",
                ..sdoc
            },
            FileType {
                extension: ".",
                ..sdoc
            },
            FileType {
                extension: r".sdoc\shell",
                ..sdoc
            },
            FileType {
                prog_id: r"..\CLSID",
                ..sdoc
            },
            FileType {
                prog_id: "",
                ..sdoc
            },
        ] {
            assert_eq!(super::file_type_values(app, &bad), None, "{bad:?}");
        }
    }

    /// The replaced installer's entry is looked for in HKLM's two views and HKCU, and only under
    /// `Uninstall`.
    #[test]
    fn the_previous_entry_is_looked_for_in_both_views_and_hkcu() {
        let keys =
            super::previous_entry_keys("{11111111-2222-4333-8444-555555555555}_is1").unwrap();
        let tail = r"Microsoft\Windows\CurrentVersion\Uninstall\{11111111-2222-4333-8444-555555555555}_is1";
        assert_eq!(
            keys,
            [
                (false, format!(r"SOFTWARE\{tail}")),
                (false, format!(r"SOFTWARE\WOW6432Node\{tail}")),
                (true, format!(r"Software\{tail}")),
            ]
        );
        assert_eq!(super::previous_entry_keys(r"..\Run"), None);
        assert_eq!(super::previous_entry_keys(""), None);
    }

    /// One place that can't be removed stops none of the others; every failure is reported.
    #[test]
    fn every_place_of_the_previous_entry_is_tried_though_one_fails() {
        let mut tried = Vec::new();
        let err = super::delete_previous_entry_with("Old_is1", |current_user, path| {
            tried.push((current_user, path.to_owned()));
            if path.contains("WOW6432Node") || current_user {
                Err(std::io::Error::other("access denied"))
            } else {
                Ok(true)
            }
        })
        .unwrap_err()
        .to_string();
        assert_eq!(tried.len(), 3, "{tried:?}");
        assert!(err.contains(r"HKLM\SOFTWARE\WOW6432Node\"), "{err}");
        assert!(err.contains(r"HKCU\Software\"), "{err}");

        let found =
            super::delete_previous_entry_with("Old_is1", |current_user, _| Ok(current_user));
        assert!(found.unwrap());
        assert!(super::delete_previous_entry_with(r"..\Run", |_, _| Ok(true)).is_err());
    }

    /// The app counts as running when its exe or its supervisor does: a Setup run while the
    /// supervisor waits to start a crashed app again must start the app again afterwards.
    #[test]
    fn a_running_supervisor_counts_as_the_app_running() {
        let mut spec = sample();
        let only = |running: &'static str| move |exe: &str| exe == running;
        assert!(spec.app_is_running(only("sample-app.exe")));
        assert!(
            !spec.app_is_running(only("sample-watcher.exe")),
            "no supervisor yet"
        );
        spec.extras.supervisor = Some("sample-watcher.exe");
        assert!(spec.app_is_running(only("sample-watcher.exe")));
        assert!(spec.app_is_running(only("sample-app.exe")));
        assert!(!spec.app_is_running(only("other.exe")));
    }

    /// A supervisor is what runs, and is stopped first; the app exe keeps naming everything else.
    #[test]
    fn a_supervisor_runs_in_the_apps_place_and_is_stopped_before_it() {
        let mut spec = sample();
        let app_dir = std::path::Path::new(r"C:\app");
        spec.extras.supervisor = Some("sample-watcher.exe");
        spec.extras.also_stop = &["sample-server.exe"];
        assert_eq!(spec.launched_exe(), "sample-watcher.exe");
        let (command, arguments) = spec.launch_command(app_dir);
        assert_eq!(command, app_dir.join("sample-watcher.exe"));
        assert_eq!(arguments, "");
        assert_eq!(
            spec.programs_to_stop(),
            ["sample-watcher.exe", "sample-app.exe", "sample-server.exe"]
        );
        assert_eq!(spec.setup_name(), "sample-app-setup");
        assert_eq!(spec.update_prefix(), "sample-app-update-");

        spec.extras.launch_through = Some("conhost.exe");
        let (command, arguments) = spec.launch_command(app_dir);
        assert_eq!(command, super::system_dir().join("conhost.exe"));
        assert_eq!(
            arguments,
            format!("\"{}\"", app_dir.join("sample-watcher.exe").display())
        );
    }
}
