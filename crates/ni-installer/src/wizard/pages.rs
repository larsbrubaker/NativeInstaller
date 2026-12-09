//! The seam for a product's own wizard pages ([`crate::extras::Extras::pages`]): pages the
//! product draws and runs between the engine's welcome page and its progress page, such as an
//! options page, a settings page and a ready page. The engine keeps the window, the header, the
//! Back / Next / Cancel buttons and the question sheet; [`ProductPages`] says
//! what they show and do while the product's pages are up.
//!
//! The flow: Next on the welcome page calls [`ProductPages::enter`] with the install folder; each
//! Next then goes to [`ProductPages::next`], which moves between the product's pages until it
//! answers [`Step::Install`] with what was chosen, and the install starts. Back on the product's
//! first page ([`ProductPages::back`] answering `false`) returns to the welcome page. A question
//! the pages ask ([`ProductPages::question`]) shows as a sheet over the window; its answer goes to
//! [`ProductPages::answer`].
//!
//! The pages run on the window's thread. Anything slow (reading the printers, say) runs
//! on a thread of the product's own, which wakes the window
//! (`agg_gui::animation::signal_async_state_change`); the engine then calls
//! [`ProductPages::poll`] to let the pages take the result. The product's widgets change its
//! own state directly and bump [`ProductPages::revision`] when the page must be rebuilt.

use std::path::Path;
use std::sync::Arc;

use agg_gui::{FlexColumn, Font};

use crate::args::Switches;
use crate::extras::Choices;
use crate::log::Log;

/// What the product's pages start from.
pub struct PagesStart<'a> {
    /// The version being installed.
    pub version: &'a str,
    /// The version installed now: an upgrade.
    pub previous_version: Option<&'a str>,
    /// The product's own switches from the command line.
    pub switches: &'a Switches,
    /// The setup log, for what the pages' own work reports (`log.output(None)`).
    pub log: Arc<Log>,
}

/// Makes the product's pages when the install wizard opens (never for an uninstall or a silent
/// run).
pub type PagesFactory = Box<dyn Fn(PagesStart) -> Box<dyn ProductPages> + Send + Sync>;

/// Where Next (or a question's answer) leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Still on the product's pages: another one, or the same one (with a question, say).
    Stay,
    /// The install starts, with this.
    Install(Chosen),
}

/// What the operator chose on the product's pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    /// A desktop shortcut to the app, as well as the Start menu's.
    pub desktop_icon: bool,
    /// The product's own choices, handed to its install step
    /// ([`crate::spec::Installing::choices`]).
    pub choices: Option<Choices>,
}

/// A question the pages ask before they go on, shown as a sheet over the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Question {
    /// A message, with OK.
    Notice(String),
    /// Yes or No.
    Confirm(String),
}

impl Question {
    pub fn text(&self) -> &str {
        match self {
            Question::Notice(text) | Question::Confirm(text) => text,
        }
    }
}

/// A product's own wizard pages. See the module's documentation for the flow.
pub trait ProductPages {
    /// The operator went on from the welcome page, with the install folder `dir`: show the first
    /// page (again, after Back to the welcome page, with what was chosen kept).
    fn enter(&mut self, dir: &Path);
    /// The header's title and subtitle for the page that is up.
    fn title(&self) -> String;
    fn subtitle(&self) -> String;
    /// The Next button's label: `Install` on the page that starts the install.
    fn next_label(&self) -> &'static str {
        "Next"
    }
    /// Next may be pressed (not while the page is still reading what it shows, say).
    fn next_enabled(&self) -> bool {
        true
    }
    /// Next was pressed.
    fn next(&mut self) -> Step;
    /// Back was pressed: `false` on the first page, where it returns to the welcome page.
    fn back(&mut self) -> bool;
    /// The question to show over the page, if one is asked.
    fn question(&self) -> Option<Question>;
    /// The answer to [`ProductPages::question`]: OK or Yes is `true`.
    fn answer(&mut self, yes: bool) -> Step;
    /// Take what the product's own threads finished; `true` when something on the page changed.
    fn poll(&mut self) -> bool {
        false
    }
    /// Bumped whenever the page must be rebuilt (a box shown or hidden; not on each keystroke,
    /// which would take the focus from a text box).
    fn revision(&self) -> u64;
    /// The page's content, in the window's font. The engine puts it between the header and the
    /// buttons, with the page's margins.
    fn view(&self, font: &Arc<Font>) -> FlexColumn;
}
