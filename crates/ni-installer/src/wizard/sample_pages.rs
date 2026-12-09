// A product's own wizard pages for the engine's tests (`model.rs`, `view_tests.rs`): an Options
// page with a desktop-shortcut box and a "slow" setting read on a thread of the product's own
// (here: handed in by the test, then taken by `poll`), which asks to confirm before it goes on,
// then a Ready page whose Install hands the choices over.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;

use agg_gui::{Checkbox, FlexColumn, Font, Label};

use super::pages::{Chosen, ProductPages, Question, Step};
use crate::extras::Choices;

/// What the sample's pages hand to its install step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SampleChoices {
    pub dir: PathBuf,
    pub setting: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SamplePage {
    Options,
    Ready,
}

#[derive(Debug)]
pub struct SampleState {
    pub page: SamplePage,
    pub dir: PathBuf,
    pub desktop_icon: bool,
    /// Read "on a thread": `None` until `poll` takes it.
    pub setting: Option<String>,
    pub asking: bool,
    pub entered: u32,
    pub revision: u64,
}

/// The pages, and where the test hands in the slow setting.
pub struct SamplePages {
    pub state: Rc<RefCell<SampleState>>,
    pub arrived: Receiver<String>,
}

/// The pages and the sender a test "finishes the slow read" with.
pub fn sample_pages() -> (SamplePages, Sender<String>) {
    let (send, arrived) = std::sync::mpsc::channel();
    let state = SampleState {
        page: SamplePage::Options,
        dir: PathBuf::new(),
        desktop_icon: true,
        setting: None,
        asking: false,
        entered: 0,
        revision: 0,
    };
    (
        SamplePages {
            state: Rc::new(RefCell::new(state)),
            arrived,
        },
        send,
    )
}

impl ProductPages for SamplePages {
    fn enter(&mut self, dir: &Path) {
        let mut state = self.state.borrow_mut();
        state.dir = dir.to_path_buf();
        state.page = SamplePage::Options;
        state.entered += 1;
        state.revision += 1;
    }

    fn title(&self) -> String {
        match self.state.borrow().page {
            SamplePage::Options => "Options".to_owned(),
            SamplePage::Ready => "Ready to install".to_owned(),
        }
    }

    fn subtitle(&self) -> String {
        "The sample's own page.".to_owned()
    }

    fn next_label(&self) -> &'static str {
        match self.state.borrow().page {
            SamplePage::Options => "Next",
            SamplePage::Ready => "Install",
        }
    }

    fn next_enabled(&self) -> bool {
        self.state.borrow().setting.is_some()
    }

    fn next(&mut self) -> Step {
        let mut state = self.state.borrow_mut();
        state.revision += 1;
        match state.page {
            SamplePage::Options => {
                state.asking = true;
                Step::Stay
            }
            SamplePage::Ready => Step::Install(Chosen {
                desktop_icon: state.desktop_icon,
                choices: Some(Choices::new(SampleChoices {
                    dir: state.dir.clone(),
                    setting: state.setting.clone().unwrap_or_default(),
                })),
            }),
        }
    }

    fn back(&mut self) -> bool {
        let mut state = self.state.borrow_mut();
        state.revision += 1;
        match state.page {
            SamplePage::Options => false,
            SamplePage::Ready => {
                state.page = SamplePage::Options;
                true
            }
        }
    }

    fn question(&self) -> Option<Question> {
        let state = self.state.borrow();
        state.asking.then(|| {
            Question::Confirm(format!(
                "Use \"{}\"?",
                state.setting.as_deref().unwrap_or("")
            ))
        })
    }

    fn answer(&mut self, yes: bool) -> Step {
        let mut state = self.state.borrow_mut();
        state.asking = false;
        state.revision += 1;
        if yes {
            state.page = SamplePage::Ready;
        }
        Step::Stay
    }

    fn poll(&mut self) -> bool {
        let Ok(setting) = self.arrived.try_recv() else {
            return false;
        };
        let mut state = self.state.borrow_mut();
        state.setting = Some(setting);
        state.revision += 1;
        true
    }

    fn revision(&self) -> u64 {
        self.state.borrow().revision
    }

    fn view(&self, font: &Arc<Font>) -> FlexColumn {
        let state = self.state.borrow();
        match state.page {
            SamplePage::Options => {
                let desktop = Rc::clone(&self.state);
                let setting = match &state.setting {
                    Some(setting) => format!("Setting: {setting}"),
                    None => "Reading the setting...".to_owned(),
                };
                FlexColumn::new()
                    .add(Box::new(Label::new(setting, Arc::clone(font))))
                    .add(Box::new(
                        Checkbox::new(
                            "Create a desktop shortcut",
                            Arc::clone(font),
                            state.desktop_icon,
                        )
                        .on_change(move |on| desktop.borrow_mut().desktop_icon = on),
                    ))
            }
            SamplePage::Ready => FlexColumn::new().add(Box::new(Label::new(
                format!("Installs into {}", state.dir.display()),
                Arc::clone(font),
            ))),
        }
    }
}
