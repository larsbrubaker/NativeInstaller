//! The wizard window a run without `/SILENT` shows: agg-gui-shell's window around `view.rs`,
//! driven by the page rules in `model.rs`. The install or uninstall runs on a thread of its own
//! that reports back through a channel and wakes the window, so the window never stalls. A
//! product's own pages ([`pages`]) come between the welcome page and the progress page. When the
//! window can't open, `plain.rs` asks in a Windows message instead.

pub mod model;
pub mod pages;
mod plain;
#[cfg(test)]
mod sample_pages;
mod side_view;
mod view;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

use agg_gui::App;
use agg_gui_shell::{ShellConfig, ShellControl, ShellHost};
use ni_payload::Located;

use self::model::{Action, Outcome, Page, Wizard};
use self::pages::PagesStart;
use crate::install::{self, Job, Setup};
use crate::log::Log;
use crate::platform::{Host, Platform};
use crate::spec::InstallerSpec;
use crate::{InstallRun, UninstallRun, COULD_NOT_START};

/// What a worker thread reports.
enum Event {
    Line(String),
    Progress(f64, String),
    Finished(Outcome),
    /// The app's start was asked for; close with this exit code.
    Started(u8),
}

/// Where a worker thread's events go: the channel, then a wake-up for the window.
#[derive(Clone)]
struct Events(Sender<Event>);

impl Events {
    fn send(&self, event: Event) {
        // The window is gone only once the wizard has closed; nobody is left to tell then.
        let _ = self.0.send(event);
        agg_gui::animation::signal_async_state_change();
    }
}

/// What the wizard installs from, or uninstalls.
enum Work {
    Install {
        exe: PathBuf,
        located: Located,
    },
    Uninstall,
    /// [`demo`]: pretend.
    Demo,
}

struct WizardHost {
    ui: view::Ui,
    events: Receiver<Event>,
    sender: Events,
    spec: Arc<InstallerSpec>,
    work: Work,
    log: Arc<Log>,
    exit: Rc<Cell<Option<u8>>>,
    /// An install or uninstall has begun.
    begun: Rc<Cell<bool>>,
}

/// Run `work` (an install or uninstall) on a thread of its own and report its outcome. A panic
/// is reported as a failure too, so the window always reaches its last page and can close.
fn spawn_work(
    events: Events,
    log: Arc<Log>,
    what: &'static str,
    work: impl FnOnce() -> Outcome + Send + 'static,
) {
    std::thread::spawn(move || {
        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| {
                let text = format!("{what} stopped unexpectedly. The log says how far it got.");
                log.output(None).error(&text);
                Outcome::Failed(text)
            });
        events.send(Event::Finished(outcome));
    });
}

impl WizardHost {
    fn handle(&mut self, action: Action) {
        match action {
            Action::None => {}
            Action::Install(job) => {
                self.begun.set(true);
                self.install(*job);
            }
            Action::Uninstall => {
                self.begun.set(true);
                self.uninstall();
            }
            Action::Close { code, start_app } if start_app && !matches!(self.work, Work::Demo) => {
                self.ui.state.borrow_mut().on_starting();
                // Through the logon task (or, for a desktop app without one, as a child of the
                // desktop's shell), never by running the exe from here: Setup runs elevated,
                // maybe as an administrator who only approved the prompt, and an app started
                // from it would run as that account with full rights. The task starts it as the
                // app's own account, exactly as at logon. On a thread of its own, as Task
                // Scheduler may take its time (up to its limit) to answer. A start that fails is
                // in the log.
                let events = self.sender.clone();
                let mut out = self.log.output(None);
                let spec = Arc::clone(&self.spec);
                let dir = self.ui.state.borrow().dir.clone();
                std::thread::spawn(move || {
                    Host::new(spec).start_app(&dir, &mut out);
                    events.send(Event::Started(code));
                });
            }
            Action::Close { code, .. } => self.exit.set(Some(code)),
        }
    }

    fn reporting_output(&self) -> crate::output::Output {
        let events = self.sender.clone();
        self.log.output(Some(Box::new(move |line| {
            events.send(Event::Line(line.to_owned()))
        })))
    }

    fn install(&self, job: Job) {
        let (exe, located) = match &self.work {
            Work::Install { exe, located } => (exe, located),
            Work::Demo => return self.pretend(),
            Work::Uninstall => return,
        };
        let (exe, located) = (exe.clone(), located.clone());
        let spec = Arc::clone(&self.spec);
        let events = self.sender.clone();
        let mut out = self.reporting_output();
        spawn_work(
            self.sender.clone(),
            Arc::clone(&self.log),
            "Setup",
            move || {
                let mut progress = move |fraction: f64, step: &str| {
                    events.send(Event::Progress(fraction, step.to_owned()))
                };
                let setup = Setup {
                    spec: &spec,
                    exe: &exe,
                    located: &located,
                };
                let mut host = Host::new(Arc::clone(&spec));
                match install::install(&setup, &job, &mut host, &mut out, &mut progress) {
                    Ok(installed) if installed.needs_attention => Outcome::DoneWithProblems,
                    Ok(_) => Outcome::Done,
                    Err(err) => {
                        out.error(format!("Setup failed: {err:#}"));
                        Outcome::Failed(format!("Setup failed: {err:#}."))
                    }
                }
            },
        );
    }

    fn uninstall(&self) {
        if matches!(self.work, Work::Demo) {
            return self.pretend();
        }
        let spec = Arc::clone(&self.spec);
        let events = self.sender.clone();
        let mut out = self.reporting_output();
        let dir = self.ui.state.borrow().dir.clone();
        spawn_work(
            self.sender.clone(),
            Arc::clone(&self.log),
            "Uninstall",
            move || {
                let mut progress = move |fraction: f64, step: &str| {
                    events.send(Event::Progress(fraction, step.to_owned()))
                };
                let mut host = Host::new(Arc::clone(&spec));
                match crate::uninstall::uninstall(&spec, &dir, &mut host, &mut out, &mut progress) {
                    Ok(()) => Outcome::Done,
                    Err(err) => {
                        out.error(format!("Uninstall failed: {err:#}"));
                        Outcome::Failed(format!("Uninstall failed: {err:#}."))
                    }
                }
            },
        );
    }

    /// [`demo`]'s install or uninstall: a few lines and the progress bar, nothing on the PC.
    fn pretend(&self) {
        let events = self.sender.clone();
        let mut out = self.reporting_output();
        spawn_work(
            self.sender.clone(),
            Arc::clone(&self.log),
            "The demo",
            move || {
                for step in 1..=5 {
                    out.info(format!("pretending, step {step} of 5"));
                    events.send(Event::Progress(f64::from(step) / 5.0, "Pretending".into()));
                    std::thread::sleep(std::time::Duration::from_millis(400));
                }
                Outcome::Done
            },
        );
    }
}

impl ShellHost for WizardHost {
    fn on_idle(&mut self, _app: &mut App, control: &mut ShellControl<'_>) {
        let mut changed = self.ui.state.borrow_mut().poll();
        while let Ok(event) = self.events.try_recv() {
            changed = true;
            let mut wizard = self.ui.state.borrow_mut();
            match event {
                Event::Line(line) => wizard.on_line(&line),
                Event::Progress(fraction, step) => wizard.on_progress(fraction, &step),
                Event::Finished(outcome) => wizard.on_finished(outcome),
                Event::Started(code) => self.exit.set(Some(code)),
            }
        }
        let actions: Vec<Action> = self.ui.actions.borrow_mut().drain(..).collect();
        for action in actions {
            changed = true;
            self.handle(action);
        }
        if changed {
            agg_gui::animation::request_draw();
        }
        if self.exit.get().is_some() {
            control.request_exit();
        }
    }

    /// The title bar's close button is Cancel: it asks first, and does nothing while the work
    /// runs. On the last page it is Finish without starting the app; while the app is being
    /// started it waits for that.
    fn on_close_requested(&mut self, _app: &mut App) -> bool {
        let action = {
            let mut wizard = self.ui.state.borrow_mut();
            if wizard.starting {
                return false;
            }
            if wizard.page == Page::Finished {
                let code = match wizard.outcome {
                    Some(Outcome::Failed(_)) => crate::FAILED,
                    _ => crate::OK,
                };
                self.exit.set(Some(code));
                return true;
            }
            wizard.cancel()
        };
        self.handle(action);
        agg_gui::animation::request_draw();
        false
    }
}

/// The pages are light (white), and agg-gui starts on its dark palette whatever the OS says, so
/// without this the checkbox draws near-white text on the white page.
fn use_light_theme() {
    agg_gui::set_visuals(agg_gui::Visuals::light());
}

/// The light theme, in the product's colours when it has a side panel. Always sets the whole
/// theme, so one wizard's colours never carry over to the next on the same thread.
fn use_theme(spec: &InstallerSpec) {
    match &spec.extras.side_panel {
        Some(panel) => agg_gui::set_visuals(side_view::visuals(&panel.colors)),
        None => use_light_theme(),
    }
}

/// The window: the engine's size unless the product's pages need more, the product's icon, and
/// for [`demo`] maybe a screenshot.
fn shell_config(spec: &InstallerSpec, screenshot: Option<PathBuf>) -> ShellConfig {
    let (width, height) = spec
        .extras
        .window_size
        .unwrap_or((view::WINDOW.width, view::WINDOW.height));
    let mut config = ShellConfig::new(format!("{} Setup", spec.app_name))
        .with_logical_size(width, height)
        .with_min_logical_size(width, height)
        // The shell wants a `'static` label; one small string per run of Setup.
        .with_device_label(spec.setup_name().leak());
    if let Some(icon) = &spec.extras.window_icon {
        config = config.with_icon_rgba(icon.rgba.clone(), icon.width, icon.height);
    }
    if let Some(path) = screenshot {
        // A few frames let the fonts and the layout settle.
        config = config.with_screenshot(path, 6);
    }
    config
}

/// Open the window and run `wizard` until it closes; the exit code it closed with. When the window
/// can't open, `without` carries on instead, unless an install or uninstall had already begun.
fn run(
    wizard: Wizard,
    work: Work,
    log: Arc<Log>,
    screenshot: Option<PathBuf>,
    without: Option<Box<dyn FnOnce() -> u8>>,
) -> u8 {
    let spec = Arc::clone(&wizard.spec);
    let error_log = Arc::clone(&log);
    let begun = Rc::new(Cell::new(false));
    let host_begun = Rc::clone(&begun);
    let exit = Rc::new(Cell::new(None));
    let host_exit = Rc::clone(&exit);
    let config = shell_config(&spec, screenshot);
    let host_spec = Arc::clone(&spec);
    let theme_spec = Arc::clone(&spec);
    let result = agg_gui_shell::run(config, move |_init| {
        use_theme(&theme_spec);
        let font = view::ui_font().map_err(agg_gui_shell::ShellError::app)?;
        let ui = view::Ui {
            state: Rc::new(RefCell::new(wizard)),
            actions: Rc::new(RefCell::new(Vec::new())),
            font,
        };
        let (sender, events) = mpsc::channel();
        let app = App::new(view::build(ui.clone()));
        let host = WizardHost {
            ui,
            events,
            sender: Events(sender),
            spec: host_spec,
            work,
            log,
            exit: host_exit,
            begun: host_begun,
        };
        Ok((app, host))
    });
    match result {
        Ok(()) => exit.get().unwrap_or(crate::CANCELLED),
        Err(err) => {
            let text = format!("Setup's window stopped working: {err}");
            error_log.output(None).error(&text);
            if let Some(without) = without.filter(|_| !begun.get()) {
                return without();
            }
            crate::system::message(
                &format!("{} Setup", spec.app_name),
                &format!("{text}\n\nThe log is {}", error_log.path().display()),
                true,
            );
            COULD_NOT_START
        }
    }
}

pub fn install(run_info: InstallRun) -> u8 {
    let InstallRun {
        spec,
        exe,
        located,
        dir,
        previous,
        switches,
        log,
    } = run_info;
    let log = Arc::new(log);
    let data_dir = spec.data_dir.clone();
    let version = located.manifest.app_version.clone();
    let previous_version = previous.and_then(|p| p.version);
    let pages = spec.extras.pages.as_ref().map(|make| {
        make(PagesStart {
            version: &version,
            previous_version: previous_version.as_deref(),
            switches: &switches,
            log: Arc::clone(&log),
        })
    });
    let mut wizard = Wizard::install(
        Arc::clone(&spec),
        &version,
        previous_version,
        dir,
        data_dir,
        log.path().display().to_string(),
    )
    .with_switches(switches);
    if let Some(pages) = pages {
        wizard = wizard.with_pages(pages);
    }
    let without = {
        // As the welcome page's Install does it: a desktop shortcut too, and an app that was
        // open is opened again (there is no finish page to ask on).
        let mut job = wizard.job(crate::task_user(), None);
        job.restart_app = true;
        let (exe, located, log) = (exe.clone(), located.clone(), Arc::clone(&log));
        move || {
            let offer = plain::Offer::install(&spec, &version, &job.dir);
            offer.make(&mut plain::MessageBoxes, &log, || {
                let setup = Setup {
                    spec: &spec,
                    exe: &exe,
                    located: &located,
                };
                crate::run::install_quietly(&setup, &job, Host::new(Arc::clone(&spec)), &log)
            })
        }
    };
    let work = Work::Install { exe, located };
    run(wizard, work, log, None, Some(Box::new(without)))
}

pub fn uninstall(run_info: UninstallRun) -> u8 {
    let UninstallRun {
        spec,
        dir,
        version,
        log,
    } = run_info;
    let log = Arc::new(log);
    let wizard = Wizard::uninstall(
        Arc::clone(&spec),
        version,
        dir.clone(),
        log.path().display().to_string(),
    );
    let without = {
        let log = Arc::clone(&log);
        move || {
            plain::Offer::uninstall(&spec, &dir).make(&mut plain::MessageBoxes, &log, || {
                crate::run::uninstall_quietly(&spec, &dir, &log).map(|()| true)
            })
        }
    };
    run(wizard, Work::Uninstall, log, None, Some(Box::new(without)))
}

/// Development: show `wizard`, which the product has set up on whichever page it is working on
/// (with its pages' made-up data), with nothing behind it: Install and Uninstall pretend, the app
/// is not started, and nothing on the PC changes. With `screenshot`, the window's first frames are
/// saved there as a PNG and it closes. A product's stub can run it from a switch such as
/// `/DEMO=<page> /SCREENSHOT=<png>`.
pub fn demo(wizard: Wizard, log: Arc<Log>, screenshot: Option<PathBuf>) -> u8 {
    run(wizard, Work::Demo, log, screenshot, None)
}

/// The window's widget tree for `wizard`, exactly as the window draws it (header, page, buttons,
/// any question's sheet), for a product's headless tests of its pages: lay it out with
/// `agg_gui::App` at the window's size. The theme is set, as the window sets it.
pub fn window_tree(wizard: Wizard) -> Result<Box<dyn agg_gui::Widget>, String> {
    use_theme(&wizard.spec);
    Ok(view::build(view::Ui {
        state: Rc::new(RefCell::new(wizard)),
        actions: Rc::new(RefCell::new(Vec::new())),
        font: view::ui_font()?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pages are white, so text that follows the theme must be dark: agg-gui's own default
    /// is its dark palette, with near-white text.
    #[test]
    fn the_wizard_draws_with_the_light_theme() {
        use_light_theme();
        let visuals = agg_gui::current_visuals();
        assert!(!visuals.is_dark());
        let text = visuals.text_color;
        assert!(text.r + text.g + text.b < 1.5, "text is not dark: {text:?}");
    }
}
