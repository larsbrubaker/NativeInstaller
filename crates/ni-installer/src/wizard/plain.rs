//! Setup without its window. The window needs the graphics card, which a very busy PC, a broken
//! driver or a remote session may not give it. Whoever opened Setup is still there, so it asks in
//! a plain Windows message whether to go on with the standard options: the silent run's steps,
//! with the result said in a second message. What went wrong with the window is in the log.

use std::path::Path;

use crate::log::Log;
use crate::spec::InstallerSpec;
use crate::{system, CANCELLED, FAILED, OK};

/// The messages, so the tests can answer them.
pub(super) trait Messages {
    fn yes(&mut self, title: &str, text: &str) -> bool;
    fn tell(&mut self, title: &str, text: &str, error: bool);
}

pub(super) struct MessageBoxes;

impl Messages for MessageBoxes {
    fn yes(&mut self, title: &str, text: &str) -> bool {
        system::ask(title, text)
    }
    fn tell(&mut self, title: &str, text: &str, error: bool) {
        system::message(title, text, error);
    }
}

/// What is asked, and how each result is said.
pub(super) struct Offer {
    title: String,
    question: String,
    done: String,
    attention: String,
    failed: String,
}

const NO_WINDOW: &str = "Setup can't open its window because the graphics card isn't responding.";

/// What happens to the program if it is running.
fn if_running(spec: &InstallerSpec) -> String {
    if spec.extras.no_logon_task {
        let app = spec.app_name;
        format!("If {app} is open, Setup closes it, so save your work first.")
    } else {
        format!("Setup stops the {} while it works.", spec.wording.noun)
    }
}

impl Offer {
    pub(super) fn install(spec: &InstallerSpec, version: &str, dir: &Path) -> Self {
        let app = spec.app_name;
        Self {
            title: format!("{app} Setup"),
            question: format!(
                "{NO_WINDOW} It can still install {app} {version} with the standard options:\n\n\
                 Folder: {}\nShortcuts: Start menu and desktop\n\n{}\n\n\
                 Install it now? This takes a moment, and a message says when it is done.",
                dir.display(),
                if_running(spec)
            ),
            done: format!("{app} {version} is installed. You can open it from the Start menu."),
            attention: format!("{app} {version} is installed, but a step needs attention."),
            failed: format!("{app} {version} was not installed."),
        }
    }

    pub(super) fn uninstall(spec: &InstallerSpec, dir: &Path) -> Self {
        let app = spec.app_name;
        Self {
            title: format!("{app} Setup"),
            question: format!(
                "{NO_WINDOW} It can still remove {app} and its shortcuts from this PC.\n\n\
                 Folder: {}\n\n{}\n\n\
                 Remove it now? This takes a moment, and a message says when it is done.",
                dir.display(),
                if_running(spec)
            ),
            done: format!("{app} has been removed from this PC."),
            attention: format!("{app} has been removed, but a step needs attention."),
            failed: format!("{app} was not removed."),
        }
    }

    /// Ask, then `work` (whether every step went well, or why it failed); the exit code.
    pub(super) fn make(
        self,
        messages: &mut dyn Messages,
        log: &Log,
        work: impl FnOnce() -> Result<bool, String>,
    ) -> u8 {
        if !messages.yes(&self.title, &self.question) {
            log.output(None).info("declined: nothing changed");
            return CANCELLED;
        }
        let see_log = format!("The log is {}", log.path().display());
        match work() {
            Ok(true) => {
                messages.tell(&self.title, &self.done, false);
                OK
            }
            Ok(false) => {
                let text = format!("{}\n\n{see_log}", self.attention);
                messages.tell(&self.title, &text, true);
                OK
            }
            Err(why) => {
                let text = format!("{}\n\n{why}\n\n{see_log}", self.failed);
                messages.tell(&self.title, &text, true);
                FAILED
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::sample;

    struct Answer {
        yes: bool,
        said: Vec<(String, bool)>,
    }
    impl Messages for Answer {
        fn yes(&mut self, _: &str, text: &str) -> bool {
            self.said.push((text.into(), false));
            self.yes
        }
        fn tell(&mut self, _: &str, text: &str, error: bool) {
            self.said.push((text.into(), error));
        }
    }

    /// The exit code, whether the work ran, and what was said.
    fn make(yes: bool, result: Result<bool, String>) -> (u8, bool, Vec<(String, bool)>) {
        let folder = tempfile::tempdir().unwrap();
        let log = Log::open(Some(folder.path().join("setup.log")), "sample", "setup");
        let offer = Offer::install(&sample(), "1.2.3", Path::new(r"C:\Apps\Sample"));
        let mut answer = Answer { yes, said: vec![] };
        let mut ran = false;
        let code = offer.make(&mut answer, &log, || {
            ran = true;
            result
        });
        (code, ran, answer.said)
    }

    #[test]
    fn yes_installs_and_says_so() {
        let (code, ran, said) = make(true, Ok(true));
        assert_eq!((code, ran, said.len()), (OK, true, 2));
        assert!(said[1].0.contains("1.2.3 is installed") && !said[1].1);
    }

    #[test]
    fn no_changes_nothing() {
        let (code, ran, said) = make(false, Ok(true));
        assert_eq!((code, ran, said.len()), (CANCELLED, false, 1));
    }

    #[test]
    fn a_failure_says_why_and_where_the_log_is() {
        let (code, _, said) = make(true, Err("The disk is full.".into()));
        assert_eq!(code, FAILED);
        let (text, error) = &said[1];
        assert!(*error && text.contains("was not installed"));
        assert!(text.contains("The disk is full.") && text.contains("setup.log"));
        let (code, _, said) = make(true, Ok(false));
        assert!(code == OK && said[1].1 && said[1].0.contains("needs attention"));
    }

    /// A person reads this, not a script: no switches, and the folder and shortcuts it will make.
    #[test]
    fn the_question_is_plain_and_complete() {
        let mut spec = sample();
        for desktop in [false, true] {
            spec.extras.no_logon_task = desktop;
            let dir = Path::new(r"C:\Apps\Sample");
            let install = Offer::install(&spec, "1.2.3", dir).question;
            for part in [r"C:\Apps\Sample", "1.2.3", "desktop", spec.app_name] {
                assert!(install.contains(part), "{part}: {install}");
            }
            for text in [install, Offer::uninstall(&spec, dir).question] {
                assert!(!text.contains("/VERYSILENT") && !text.contains("wgpu"));
                assert_eq!(text.contains("save your work"), desktop);
            }
        }
    }
}
