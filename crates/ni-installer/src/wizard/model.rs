//! The wizard's pages and rules, with no UI in them (`view.rs` draws them): what each page says,
//! where Next and Back go, and the questions it asks (whether to cancel, and a notice). An install
//! is three pages (welcome, progress, finish), with the product's own between the first two when
//! it has any ([`super::pages`]); an uninstall is the same with a confirmation first. The
//! product's name and wording come from its [`InstallerSpec`].

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use super::pages::{Chosen, ProductPages, Question, Step};
use crate::args::Switches;
use crate::install::Job;
use crate::output::ERROR_PREFIX;
use crate::spec::InstallerSpec;
use crate::{CANCELLED, FAILED, OK};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// What is installed, where, and for what ([`crate::spec::Welcome`]).
    Welcome,
    /// The product's own pages ([`super::pages`]), whichever is up.
    Product,
    /// The uninstaller's first page.
    ConfirmUninstall,
    /// Installing or uninstalling: progress and the log.
    Working,
    Finished,
}

/// What the wizard asks of the window around it.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    None,
    Install(Box<Job>),
    Uninstall,
    /// Close the window with this exit code; start the app first when asked.
    Close {
        code: u8,
        start_app: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// Installed, but an account step failed; the errors say which.
    DoneWithProblems,
    Failed(String),
}

/// The product's pages, shared by the wizard and the window (the widgets' callbacks change the
/// product's own state, not this).
#[derive(Clone)]
pub struct Pages(pub Rc<RefCell<Box<dyn ProductPages>>>);

impl std::fmt::Debug for Pages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pages(..)")
    }
}

#[derive(Debug, Clone)]
pub struct Wizard {
    /// The product being installed or removed.
    pub spec: Arc<InstallerSpec>,
    pub page: Page,
    pub uninstalling: bool,
    /// The version being installed, or the one being removed.
    pub version: String,
    pub previous_version: Option<String>,
    pub dir: PathBuf,
    /// The product's data folder.
    pub data_dir: Option<PathBuf>,
    /// The product's own switches, for its install step.
    pub switches: Switches,
    /// The product's own pages, when it has any.
    pub pages: Option<Pages>,
    /// "Exit Setup?" is showing.
    pub confirming_cancel: bool,
    /// A message with OK is showing (the welcome page's: no install folder).
    pub notice: Option<String>,
    pub progress: f64,
    pub step: String,
    /// The steps reported so far, each once, for the side panel's progress page.
    pub steps: Vec<String>,
    pub lines: Vec<String>,
    pub errors: Vec<String>,
    pub outcome: Option<Outcome>,
    pub log_path: String,
    pub start_app: bool,
    /// Finish was pressed with "Start <app> now" ticked: the window waits for the start to be
    /// asked for, then closes.
    pub starting: bool,
    /// Bumped whenever what the window shows changes.
    revision: u64,
}

impl Wizard {
    pub fn install(
        spec: Arc<InstallerSpec>,
        version: &str,
        previous_version: Option<String>,
        dir: PathBuf,
        data_dir: Option<PathBuf>,
        log_path: String,
    ) -> Self {
        Self {
            spec,
            page: Page::Welcome,
            uninstalling: false,
            version: version.to_owned(),
            previous_version,
            dir,
            data_dir,
            switches: Switches::default(),
            pages: None,
            confirming_cancel: false,
            notice: None,
            progress: 0.0,
            step: String::new(),
            steps: Vec::new(),
            lines: Vec::new(),
            errors: Vec::new(),
            outcome: None,
            log_path,
            start_app: true,
            starting: false,
            revision: 0,
        }
    }

    pub fn uninstall(
        spec: Arc<InstallerSpec>,
        version: Option<String>,
        dir: PathBuf,
        log_path: String,
    ) -> Self {
        Self {
            page: Page::ConfirmUninstall,
            uninstalling: true,
            previous_version: version.clone(),
            version: version.unwrap_or_default(),
            start_app: false,
            ..Self::install(spec, "", None, dir, None, log_path)
        }
    }

    /// The product's own switches, for its install step.
    pub fn with_switches(self, switches: Switches) -> Self {
        Self { switches, ..self }
    }

    /// The product's own pages, between the welcome page and the progress page.
    pub fn with_pages(self, pages: Box<dyn ProductPages>) -> Self {
        Self {
            pages: Some(Pages(Rc::new(RefCell::new(pages)))),
            ..self
        }
    }

    /// Bumped whenever what the window shows changes, the product's pages included.
    pub fn revision(&self) -> u64 {
        self.revision + self.pages.as_ref().map_or(0, |p| p.0.borrow().revision())
    }

    /// The product's pages, borrowed. Only called with pages.
    fn product(&self) -> std::cell::RefMut<'_, Box<dyn ProductPages>> {
        self.pages
            .as_ref()
            .expect("the product's pages are up only when it has some")
            .0
            .borrow_mut()
    }

    /// The question the product's pages ask, while they are up.
    pub fn product_question(&self) -> Option<Question> {
        match (&self.pages, self.page) {
            (Some(pages), Page::Product) => pages.0.borrow().question(),
            _ => None,
        }
    }

    /// A question or message is showing over the page.
    pub fn asking(&self) -> bool {
        self.confirming_cancel || self.notice.is_some() || self.product_question().is_some()
    }

    /// The install folder may be changed here: a first install, for a product that allows it.
    pub fn dir_editable(&self) -> bool {
        self.spec.extras.choose_dir && self.previous_version.is_none() && !self.uninstalling
    }

    /// Typing in the install folder's box: no rebuild, which would take its focus.
    pub fn set_dir(&mut self, text: &str) {
        self.dir = PathBuf::from(text.trim());
    }

    /// Let the product's pages take what their threads finished; `true` when the page changed.
    pub fn poll(&mut self) -> bool {
        self.pages.is_some() && self.product().poll()
    }

    fn changed(&mut self) {
        self.revision += 1;
    }

    pub fn title(&self) -> String {
        let app = self.spec.app_name;
        let desktop = self.spec.extras.no_logon_task;
        match self.page {
            Page::Welcome if desktop && self.previous_version.is_some() => format!("Upgrade {app}"),
            Page::Welcome => match &self.previous_version {
                Some(old) => format!("Upgrade {app} from {old} to {}", self.version),
                None => format!("Install {app} {}", self.version),
            },
            Page::Product => self.product().title(),
            Page::ConfirmUninstall => format!("Remove {app}"),
            Page::Working if self.uninstalling => "Removing".to_owned(),
            Page::Working => "Installing".to_owned(),
            Page::Finished => match (&self.outcome, self.uninstalling) {
                (Some(Outcome::Failed(_)), false) => "Setup failed".to_owned(),
                (Some(Outcome::Failed(_)), true) => "Uninstall failed".to_owned(),
                (Some(Outcome::DoneWithProblems), _) => "Installed, with problems".to_owned(),
                (_, true) => "Removed".to_owned(),
                (_, false) if desktop => format!("{app} is installed"),
                (_, false) => "Installed".to_owned(),
            },
        }
    }

    pub fn subtitle(&self) -> String {
        let (noun, app) = (self.spec.wording.noun, self.spec.app_name);
        // A desktop app has no logon task, and is closed rather than stopped.
        let desktop = self.spec.extras.no_logon_task;
        match self.page {
            Page::Welcome if desktop => match &self.previous_version {
                Some(old) => format!("From {old} to {}", self.version),
                None => format!("{app} for this PC."),
            },
            Page::Welcome => {
                format!("The {noun} app and the logon task that starts it when you sign in.")
            }
            Page::Product => self.product().subtitle(),
            Page::ConfirmUninstall if desktop => {
                format!("Closes {app} if it is open and removes it from this PC.")
            }
            Page::ConfirmUninstall => format!("Stops the {noun} and removes it from this PC."),
            Page::Working if desktop && !self.uninstalling => {
                format!("{app} {} for this PC.", self.version)
            }
            Page::Working => self.step.clone(),
            Page::Finished if self.starting => format!("Starting {}...", self.spec.app_name),
            // The log's path goes at the bottom of the page instead.
            Page::Finished if desktop && self.installed_cleanly() => {
                format!("Version {} is ready to use.", self.version)
            }
            Page::Finished => format!("The log is {}", self.log_path),
        }
    }

    /// The welcome page's main sentence: what is installed, and what for
    /// ([`crate::spec::Welcome::target`]).
    pub fn intro(&self) -> String {
        let target = &self.spec.welcome.target;
        let app = self.spec.app_name;
        match &self.previous_version {
            Some(_) if self.spec.extras.no_logon_task => {
                format!("Upgrades {app} to {} {target}.", self.version)
            }
            Some(old) => format!(
                "{old} is installed. This upgrades it to {} {target}; its settings are kept.",
                self.version
            ),
            None => format!("Installs {} {} {target}.", self.spec.app_name, self.version),
        }
    }

    /// The welcome page's note on the product's settings ([`crate::spec::Welcome::note`]).
    pub fn settings_note(&self) -> String {
        self.spec.welcome.note.clone()
    }

    /// The note is a problem the operator must fix.
    pub fn settings_note_is_problem(&self) -> bool {
        self.spec.welcome.note_is_problem
    }

    pub fn can_cancel(&self) -> bool {
        matches!(
            self.page,
            Page::Welcome | Page::Product | Page::ConfirmUninstall
        )
    }

    /// Back is offered on the product's pages, which lead back to the welcome page.
    pub fn can_go_back(&self) -> bool {
        self.page == Page::Product
    }

    /// The Next button's label.
    pub fn next_label(&self) -> &'static str {
        match self.page {
            Page::Welcome if self.pages.is_some() => "Next",
            Page::Welcome if self.spec.extras.no_logon_task && self.previous_version.is_some() => {
                "Upgrade"
            }
            Page::Welcome => "Install",
            Page::Product => self.product().next_label(),
            Page::ConfirmUninstall => "Uninstall",
            Page::Working | Page::Finished => "Finish",
        }
    }

    pub fn next_enabled(&self) -> bool {
        match self.page {
            Page::Working => false,
            Page::Product => self.product().next_enabled(),
            _ => !self.starting,
        }
    }

    pub fn next(&mut self, task_user: impl FnOnce() -> Option<String>) -> Action {
        if self.asking() || self.starting {
            return Action::None;
        }
        let action = match self.page {
            Page::Welcome if self.dir_editable() && self.dir.as_os_str().is_empty() => {
                self.notice = Some("Choose the folder to install into.".to_owned());
                Action::None
            }
            Page::Welcome if self.pages.is_some() => {
                let dir = self.dir.clone();
                self.product().enter(&dir);
                self.page = Page::Product;
                Action::None
            }
            Page::Welcome => self.start_install(task_user(), None),
            Page::Product => {
                let step = self.product().next();
                return self.go(step, task_user);
            }
            Page::ConfirmUninstall => {
                self.page = Page::Working;
                self.step = "Starting".to_owned();
                Action::Uninstall
            }
            Page::Working => return Action::None,
            Page::Finished => {
                let code = match self.outcome {
                    Some(Outcome::Failed(_)) => FAILED,
                    _ => OK,
                };
                return Action::Close {
                    code,
                    start_app: self.start_app && self.can_start_app(),
                };
            }
        };
        self.changed();
        action
    }

    /// Back, from the product's pages: theirs, or the welcome page from their first.
    pub fn back(&mut self) {
        if self.page != Page::Product || self.asking() {
            return;
        }
        if !self.product().back() {
            self.page = Page::Welcome;
        }
        self.changed();
    }

    /// Where the product's pages lead.
    fn go(&mut self, step: Step, task_user: impl FnOnce() -> Option<String>) -> Action {
        let action = match step {
            Step::Stay => Action::None,
            Step::Install(chosen) => self.start_install(task_user(), Some(chosen)),
        };
        self.changed();
        action
    }

    fn start_install(&mut self, console_user: Option<String>, chosen: Option<Chosen>) -> Action {
        self.page = Page::Working;
        self.step = "Starting".to_owned();
        Action::Install(Box::new(self.job(console_user, chosen)))
    }

    /// Cancel (or the window's close button) before anything has changed: ask first.
    pub fn cancel(&mut self) -> Action {
        if !self.can_cancel() || self.asking() {
            return Action::None;
        }
        self.confirming_cancel = true;
        self.changed();
        Action::None
    }

    pub fn cancel_question(&self) -> String {
        let what = if self.uninstalling {
            "Uninstall"
        } else {
            "Setup"
        };
        format!("{what} hasn't changed anything yet. Exit {what}?")
    }

    /// The answer to the question showing: Yes (or OK) is `true`.
    pub fn answer(&mut self, yes: bool, task_user: impl FnOnce() -> Option<String>) -> Action {
        if self.notice.take().is_some() {
            self.changed();
            return Action::None;
        }
        if !self.confirming_cancel {
            if self.product_question().is_none() {
                return Action::None;
            }
            let step = self.product().answer(yes);
            return self.go(step, task_user);
        }
        self.confirming_cancel = false;
        self.changed();
        if yes {
            Action::Close {
                code: CANCELLED,
                start_app: false,
            }
        } else {
            Action::None
        }
    }

    pub fn set_start_app(&mut self, on: bool) {
        self.start_app = on;
        self.changed();
    }

    /// The install the welcome page (and the product's pages) describe. Without the product's
    /// pages, a desktop shortcut too: an operator who closed the app needs a way to start it
    /// again.
    pub fn job(&self, console_user: Option<String>, chosen: Option<Chosen>) -> Job {
        let (desktop_icon, choices) = match chosen {
            Some(chosen) => (chosen.desktop_icon, chosen.choices),
            None => (true, None),
        };
        Job {
            dir: self.dir.clone(),
            data_dir: self.data_dir.clone(),
            desktop_icon,
            console_user,
            switches: self.switches.clone(),
            choices,
            // The finish page's "Start ... now" does that, when the operator leaves it ticked.
            restart_app: false,
        }
    }

    pub fn on_progress(&mut self, fraction: f64, step: &str) {
        self.progress = fraction.clamp(0.0, 1.0);
        self.step = step.to_owned();
        if !matches!(step, "Starting" | "Done") && !self.steps.iter().any(|s| s == step) {
            self.steps.push(step.to_owned());
        }
        self.changed();
    }

    pub fn on_line(&mut self, line: &str) {
        if let Some(error) = line.strip_prefix(ERROR_PREFIX) {
            self.errors.push(error.to_owned());
        }
        self.lines.push(line.to_owned());
        self.changed();
    }

    /// The app's start is being asked for, off the window's thread.
    pub fn on_starting(&mut self) {
        self.starting = true;
        self.changed();
    }

    pub fn on_finished(&mut self, outcome: Outcome) {
        self.progress = 1.0;
        self.outcome = Some(outcome);
        self.page = Page::Finished;
        self.changed();
    }

    /// A desktop app's finish page says it is ready, with the log's path at the bottom.
    pub fn installed_cleanly(&self) -> bool {
        !self.uninstalling && self.outcome == Some(Outcome::Done)
    }

    /// "Start <app> now" is offered after an install that put the program in place.
    pub fn can_start_app(&self) -> bool {
        !self.uninstalling
            && matches!(
                self.outcome,
                Some(Outcome::Done | Outcome::DoneWithProblems)
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::sample;

    fn user() -> Option<String> {
        Some(r"PC\floor".to_owned())
    }

    fn fresh(data_dir: &std::path::Path) -> Wizard {
        Wizard::install(
            Arc::new(sample()),
            "0.2.0",
            None,
            PathBuf::from(r"C:\Program Files\Example\SampleApp"),
            Some(data_dir.to_path_buf()),
            "log".into(),
        )
    }

    #[test]
    fn welcome_says_what_is_installed_and_install_starts_the_work() {
        let data = tempfile::tempdir().unwrap();
        let mut wizard = fresh(data.path());
        assert_eq!(wizard.title(), "Install Sample App 0.2.0");
        assert_eq!(
            wizard.intro(),
            "Installs Sample App 0.2.0 for the sample server."
        );
        assert_eq!(
            wizard.subtitle(),
            "The sample app and the logon task that starts it when you sign in."
        );
        assert_eq!(wizard.settings_note(), "Setup writes the settings once.");
        assert!(!wizard.settings_note_is_problem());
        assert_eq!(wizard.next_label(), "Install");
        let Action::Install(job) = wizard.next(user) else {
            panic!("Install starts the install");
        };
        assert_eq!(job.console_user.as_deref(), Some(r"PC\floor"));
        assert_eq!(job.data_dir.as_deref(), Some(data.path()));
        assert!(job.desktop_icon);
        assert_eq!(wizard.page, Page::Working);
        assert!(!wizard.next_enabled() && !wizard.can_cancel());
        assert_eq!(wizard.next(user), Action::None);
    }

    #[test]
    fn an_upgrade_keeps_the_settings_and_says_so() {
        let data = tempfile::tempdir().unwrap();
        let mut wizard = fresh(data.path());
        wizard.previous_version = Some("0.1.0".into());
        assert_eq!(wizard.title(), "Upgrade Sample App from 0.1.0 to 0.2.0");
        assert_eq!(
            wizard.intro(),
            "0.1.0 is installed. This upgrades it to 0.2.0 for the sample server; its settings \
             are kept."
        );
    }

    #[test]
    fn finishing_reports_the_outcome_and_may_start_the_app() {
        let data = tempfile::tempdir().unwrap();
        let mut wizard = fresh(data.path());
        wizard.next(user);
        wizard.on_line("ERROR: Could not register the task");
        wizard.on_finished(Outcome::DoneWithProblems);
        assert_eq!(wizard.errors, ["Could not register the task"]);
        assert_eq!(wizard.title(), "Installed, with problems");
        assert_eq!(
            wizard.next(user),
            Action::Close {
                code: OK,
                start_app: true
            }
        );
        wizard.on_starting();
        assert!(!wizard.next_enabled(), "Finish waits while the app starts");
        assert_eq!(wizard.next(user), Action::None);
        assert_eq!(wizard.subtitle(), "Starting Sample App...");
        wizard.starting = false;
        wizard.set_start_app(false);
        assert_eq!(
            wizard.next(user),
            Action::Close {
                code: OK,
                start_app: false
            }
        );
        wizard.set_start_app(true);
        wizard.on_finished(Outcome::Failed("disk full".into()));
        assert_eq!(
            wizard.next(user),
            Action::Close {
                code: FAILED,
                start_app: false
            }
        );
    }

    #[test]
    fn cancel_asks_first_and_is_gone_once_work_starts() {
        let data = tempfile::tempdir().unwrap();
        let mut wizard = fresh(data.path());
        wizard.cancel();
        assert_eq!(wizard.next(user), Action::None, "the question comes first");
        assert_eq!(wizard.answer(false, user), Action::None);
        assert_eq!(wizard.page, Page::Welcome);
        wizard.cancel();
        assert_eq!(
            wizard.cancel_question(),
            "Setup hasn't changed anything yet. Exit Setup?"
        );
        assert_eq!(
            wizard.answer(true, user),
            Action::Close {
                code: CANCELLED,
                start_app: false
            }
        );
        let mut wizard = Wizard::uninstall(
            Arc::new(sample()),
            Some("0.1.0".into()),
            r"C:\app".into(),
            "log".into(),
        );
        assert_eq!(wizard.title(), "Remove Sample App");
        assert_eq!(
            wizard.subtitle(),
            "Stops the sample and removes it from this PC."
        );
        assert_eq!(wizard.next(user), Action::Uninstall);
        assert!(!wizard.can_cancel());
        assert_eq!(wizard.cancel(), Action::None);
        wizard.on_finished(Outcome::Done);
        assert!(!wizard.can_start_app());
    }
}

#[cfg(test)]
#[path = "model_pages_tests.rs"]
mod pages_tests;
