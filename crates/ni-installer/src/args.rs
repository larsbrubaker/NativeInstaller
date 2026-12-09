//! The command line, in Inno Setup's style, so a script (or
//! the unattended update's helper, [`crate::apply_update`]) can run
//! `<Product>Setup-<version>.exe /VERYSILENT`: `/NAME` or `/NAME=value`, any case, `-` for `/`.
//! Anything else is logged and ignored, so a script carrying Inno-only switches (`/NORESTART`,
//! `/SUPPRESSMSGBOXES`) still runs. A product's own switches
//! ([`crate::extras::Extras::switches`]) are claimed from what is left ([`Args::claim`]).

use std::collections::BTreeMap;
use std::path::PathBuf;

/// A product's own `/NAME=value` switches, by name (upper case), as the command line gave them.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Switches(BTreeMap<String, String>);

impl Switches {
    /// The value of `/NAME=value`, any case; `None` when it was not given, or given empty.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(&name.to_ascii_uppercase()).map(String::as_str)
    }

    /// The value as a path.
    pub fn path(&self, name: &str) -> Option<PathBuf> {
        self.get(name).map(PathBuf::from)
    }

    /// A switch with its value, as a product's tests or pages may set one.
    pub fn with(mut self, name: &str, value: &str) -> Self {
        self.0.insert(name.to_ascii_uppercase(), value.to_owned());
        self
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Args {
    /// Remove the installed product (the uninstaller's mode).
    pub uninstall: bool,
    /// `/SILENT` or `/VERYSILENT`: no window, no questions; the log says what happened.
    pub silent: bool,
    /// `/DIR=<folder>`: install here instead of the previous or default folder.
    pub dir: Option<PathBuf>,
    /// `/LOG=<file>`: the log goes here instead of `%TEMP%`.
    pub log: Option<PathBuf>,
    /// `/TASKS=desktopicon`: the options a silent install takes, in place of the default (a
    /// desktop shortcut).
    pub tasks: Option<Vec<String>>,
    /// The uninstaller's copy in `%TEMP%` removing this install dir (it can't delete itself
    /// from inside it).
    pub uninstall_dir: Option<PathBuf>,
    /// The process the `%TEMP%` copy waits for first: the uninstaller that started it.
    pub wait_pid: Option<u32>,
    /// `/RESTARTAPPLICATIONS` (Inno Setup's name): start the app again after an upgrade that
    /// stopped it, as a failed one always does. The unattended update's helper asks for it.
    pub restart_app: bool,
    /// `/APPLYUPDATE`: the installed uninstaller runs as the unattended update's helper
    /// ([`crate::apply_update`]), as the update task starts it. Always silent: it runs as SYSTEM,
    /// with no desktop to show a window or a message box on.
    pub apply_update: bool,
    /// The product's own switches, once [`Args::claim`] has taken them.
    pub switches: Switches,
    /// Anything else; logged, not an error.
    pub unknown: Vec<String>,
}

impl Args {
    pub fn parse(args: impl IntoIterator<Item = String>) -> Self {
        let mut parsed = Self::default();
        for arg in args {
            let Some(switch) = arg.strip_prefix('/').or_else(|| arg.strip_prefix('-')) else {
                parsed.unknown.push(arg);
                continue;
            };
            let (name, value) = match switch.split_once('=') {
                Some((name, value)) => (name.to_ascii_uppercase(), Some(value.trim())),
                None => (switch.to_ascii_uppercase(), None),
            };
            let path = || value.filter(|v| !v.is_empty()).map(PathBuf::from);
            match (name.as_str(), value) {
                ("UNINSTALL", None) => parsed.uninstall = true,
                ("SILENT" | "VERYSILENT", None) => parsed.silent = true,
                ("DIR", Some(_)) => parsed.dir = path(),
                // A bare `/LOG` turned Inno's log on; this one is always on.
                ("LOG", None) => {}
                ("LOG", Some(_)) => parsed.log = path(),
                ("TASKS", Some(list)) => {
                    parsed.tasks = Some(
                        list.split(',')
                            .map(|task| task.trim().to_ascii_lowercase())
                            .filter(|task| !task.is_empty())
                            .collect(),
                    )
                }
                ("UNINSTALLDIR", Some(_)) => parsed.uninstall_dir = path(),
                ("WAITPID", Some(pid)) => parsed.wait_pid = pid.parse().ok(),
                ("RESTARTAPPLICATIONS", None) => parsed.restart_app = true,
                ("APPLYUPDATE", None) => {
                    parsed.apply_update = true;
                    parsed.silent = true;
                }
                _ => parsed.unknown.push(arg),
            }
        }
        parsed
    }

    /// Take the product's own switches (`names`, any case) out of [`Args::unknown`] into
    /// [`Args::switches`]: `/NAME=value` or `-NAME=value`. An empty value is taken but not kept,
    /// as an empty `/DIR=` is.
    pub fn claim(&mut self, names: &[&str]) {
        let unknown = std::mem::take(&mut self.unknown);
        for arg in unknown {
            let claimed = arg
                .strip_prefix('/')
                .or_else(|| arg.strip_prefix('-'))
                .and_then(|switch| switch.split_once('='))
                .filter(|(name, _)| names.iter().any(|n| n.eq_ignore_ascii_case(name)));
            match claimed {
                Some((name, value)) => {
                    let value = value.trim();
                    if !value.is_empty() {
                        self.switches = std::mem::take(&mut self.switches).with(name, value);
                    }
                }
                None => self.unknown.push(arg),
            }
        }
    }

    /// Whether a silent install takes `task`: as `/TASKS=` lists, else the default (only the
    /// desktop shortcut).
    pub fn task(&self, task: &str) -> bool {
        match &self.tasks {
            Some(tasks) => tasks.iter().any(|t| t == task),
            None => task == DESKTOP_ICON,
        }
    }
}

/// The one task: a desktop shortcut to the app.
pub const DESKTOP_ICON: &str = "desktopicon";

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &[&str]) -> Args {
        Args::parse(line.iter().map(|s| s.to_string()))
    }

    #[test]
    fn a_scripted_silent_install() {
        let args = parse(&["/VERYSILENT", "/NORESTART", "/SUPPRESSMSGBOXES"]);
        assert!(args.silent && !args.uninstall);
        assert_eq!(args.unknown, ["/NORESTART", "/SUPPRESSMSGBOXES"]);
        assert!(args.task(DESKTOP_ICON));
    }

    #[test]
    fn any_case_either_prefix_and_values() {
        let args = parse(&[
            "-silent",
            "/dir=D:\\Apps",
            "/Log=C:\\setup.log",
            "/tasks= , ",
            "/LOG",
            "/what",
            "stray",
        ]);
        assert!(args.silent);
        assert_eq!(args.dir, Some(PathBuf::from("D:\\Apps")));
        assert_eq!(args.log, Some(PathBuf::from("C:\\setup.log")));
        assert!(!args.task(DESKTOP_ICON), "an empty /TASKS= takes none");
        assert_eq!(args.unknown, ["/what", "stray"]);
        assert!(parse(&["/TASKS=DesktopIcon"]).task(DESKTOP_ICON));
    }

    #[test]
    fn the_uninstallers_own_switches() {
        let args = parse(&[
            "/UNINSTALL",
            "/SILENT",
            r"/UNINSTALLDIR=C:\Program Files\Example\SampleApp",
            "/WAITPID=4242",
        ]);
        assert!(args.uninstall && args.silent);
        assert_eq!(args.wait_pid, Some(4242));
        assert_eq!(
            args.uninstall_dir,
            Some(PathBuf::from(r"C:\Program Files\Example\SampleApp"))
        );
        assert_eq!(parse(&["/DIR="]).dir, None);
    }

    /// The unattended update's two: the helper's own switch (never a window: it runs as SYSTEM)
    /// and the one it hands Setup.
    #[test]
    fn the_unattended_updates_switches() {
        let helper = parse(&["/APPLYUPDATE"]);
        assert!(helper.apply_update && helper.silent && !helper.uninstall);
        let setup = parse(&["/VERYSILENT", "-restartapplications"]);
        assert!(setup.restart_app && setup.silent && !setup.apply_update);
        assert!(!parse(&["/VERYSILENT"]).restart_app);
        assert_eq!(
            parse(&["/APPLYUPDATE=x", "/RESTARTAPPLICATIONS=1"]).unknown,
            ["/APPLYUPDATE=x", "/RESTARTAPPLICATIONS=1"],
            "neither takes a value"
        );
    }

    /// A product's switches are its own: claimed by name, in any case, and only those.
    #[test]
    fn a_products_switches_are_claimed_from_the_rest() {
        let mut args = parse(&[
            "/VERYSILENT",
            r"/config= C:\ProgramData\x\config.toml ",
            "/CONFIG2=no",
            "/NORESTART",
            "-Server=",
        ]);
        args.claim(&["CONFIG", "SERVER"]);
        assert_eq!(
            args.switches.path("Config"),
            Some(PathBuf::from(r"C:\ProgramData\x\config.toml"))
        );
        assert_eq!(args.switches.get("server"), None, "empty is not kept");
        assert_eq!(args.unknown, ["/CONFIG2=no", "/NORESTART"]);
        assert!(args.silent);

        let mut nothing_claimed = parse(&["/CONFIG=x"]);
        nothing_claimed.claim(&[]);
        assert_eq!(nothing_claimed.unknown, ["/CONFIG=x"]);
        assert_eq!(nothing_claimed.switches, Switches::default());
    }
}
