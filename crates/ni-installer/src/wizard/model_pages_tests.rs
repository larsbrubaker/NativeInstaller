// Tests for `model.rs` with a product's own pages (`sample_pages.rs`) and the welcome page's
// install folder: where Next, Back and the answers lead, and what the install is then given.

use super::*;
use crate::spec::sample;
use crate::wizard::sample_pages::{sample_pages, SampleChoices, SamplePage, SampleState};

fn user() -> Option<String> {
    Some(r"PC\floor".to_owned())
}

/// A fresh install's wizard with the sample's pages, and the sample's state and "slow read".
fn with_pages() -> (
    Wizard,
    Rc<RefCell<SampleState>>,
    std::sync::mpsc::Sender<String>,
) {
    let (pages, slow) = sample_pages();
    let state = Rc::clone(&pages.state);
    let wizard = Wizard::install(
        Arc::new(sample()),
        "0.2.0",
        None,
        PathBuf::from(r"C:\Program Files\Example\SampleApp"),
        None,
        "log".into(),
    )
    .with_switches(Switches::default().with("CONFIG", r"C:\x\settings.txt"))
    .with_pages(Box::new(pages));
    (wizard, state, slow)
}

#[test]
fn the_products_pages_come_between_welcome_and_progress() {
    let (mut wizard, state, slow) = with_pages();
    assert_eq!(
        wizard.next_label(),
        "Next",
        "not Install: the pages come first"
    );
    assert!(!wizard.can_go_back());
    assert_eq!(wizard.next(user), Action::None);
    assert_eq!(wizard.page, Page::Product);
    assert_eq!(wizard.title(), "Options");
    assert_eq!(wizard.subtitle(), "The sample's own page.");
    assert_eq!(
        state.borrow().dir,
        PathBuf::from(r"C:\Program Files\Example\SampleApp")
    );
    assert!(wizard.can_go_back() && wizard.can_cancel());
    assert!(!wizard.next_enabled(), "the setting is still being read");

    // The product's thread finishes; the window's idle call hands it over.
    let before = wizard.revision();
    assert!(!wizard.poll());
    slow.send("fast".into()).unwrap();
    assert!(wizard.poll());
    assert!(wizard.revision() > before, "the page is rebuilt");
    assert!(wizard.next_enabled());

    // Its question: nothing else happens until it is answered.
    assert_eq!(wizard.next(user), Action::None);
    assert_eq!(
        wizard.product_question(),
        Some(Question::Confirm("Use \"fast\"?".into()))
    );
    assert!(wizard.asking());
    assert_eq!(wizard.next(user), Action::None);
    assert_eq!(wizard.cancel(), Action::None);
    assert!(!wizard.confirming_cancel);
    assert_eq!(wizard.answer(false, user), Action::None);
    assert_eq!(state.borrow().page, SamplePage::Options, "No stays");
    wizard.next(user);
    assert_eq!(wizard.answer(true, user), Action::None);
    assert_eq!(wizard.title(), "Ready to install");
    assert_eq!(wizard.next_label(), "Install");

    state.borrow_mut().desktop_icon = false;
    let Action::Install(job) = wizard.next(user) else {
        panic!("Install starts the install");
    };
    assert_eq!(wizard.page, Page::Working);
    assert!(!wizard.can_go_back() && !wizard.can_cancel());
    assert!(!job.desktop_icon, "the pages' choice");
    assert_eq!(job.console_user.as_deref(), Some(r"PC\floor"));
    assert_eq!(
        job.switches.get("config"),
        Some(r"C:\x\settings.txt"),
        "the product's switches ride along"
    );
    let choices = job.choices.expect("the pages' choices");
    assert_eq!(
        choices.get::<SampleChoices>(),
        Some(&SampleChoices {
            dir: PathBuf::from(r"C:\Program Files\Example\SampleApp"),
            setting: "fast".into(),
        })
    );
}

#[test]
fn back_walks_the_pages_then_returns_to_welcome_keeping_the_choices() {
    let (mut wizard, state, slow) = with_pages();
    slow.send("fast".into()).unwrap();
    wizard.next(user);
    wizard.poll();
    wizard.next(user);
    wizard.answer(true, user);
    assert_eq!(state.borrow().page, SamplePage::Ready);
    state.borrow_mut().desktop_icon = false;

    wizard.back();
    assert_eq!(wizard.page, Page::Product);
    assert_eq!(state.borrow().page, SamplePage::Options);
    wizard.back();
    assert_eq!(wizard.page, Page::Welcome);
    assert!(!wizard.can_go_back());
    wizard.back();
    assert_eq!(
        wizard.page,
        Page::Welcome,
        "nothing before the welcome page"
    );

    wizard.next(user);
    assert_eq!(state.borrow().entered, 2);
    assert!(!state.borrow().desktop_icon, "what was chosen is kept");

    // Cancel from the product's pages asks first, as from the welcome page.
    wizard.cancel();
    assert!(wizard.confirming_cancel);
    assert_eq!(
        wizard.answer(true, user),
        Action::Close {
            code: CANCELLED,
            start_app: false
        }
    );
}

/// A product may let the operator change the install folder on a first install: an empty one is
/// refused with a notice, the typed one is installed into. An upgrade stays where it is.
#[test]
fn the_install_folder_may_be_chosen_on_a_first_install() {
    let mut spec = sample();
    spec.extras.choose_dir = true;
    let mut wizard = Wizard::install(
        Arc::new(spec),
        "0.2.0",
        None,
        PathBuf::from(r"C:\Program Files\Example\SampleApp"),
        None,
        "log".into(),
    );
    assert!(wizard.dir_editable());
    wizard.set_dir("   ");
    assert_eq!(wizard.next(user), Action::None);
    assert_eq!(
        wizard.notice.as_deref(),
        Some("Choose the folder to install into.")
    );
    assert_eq!(wizard.page, Page::Welcome);
    assert!(wizard.asking());
    assert_eq!(wizard.answer(true, user), Action::None);
    assert!(wizard.notice.is_none());

    wizard.set_dir(r" D:\Apps\Sample ");
    let Action::Install(job) = wizard.next(user) else {
        panic!("Install starts the install");
    };
    assert_eq!(job.dir, PathBuf::from(r"D:\Apps\Sample"));
    assert!(job.desktop_icon && job.choices.is_none());

    wizard.previous_version = Some("0.1.0".into());
    wizard.page = Page::Welcome;
    assert!(!wizard.dir_editable(), "an upgrade stays where it is");
    let mut engine_default = sample();
    engine_default.extras.choose_dir = false;
    wizard.spec = Arc::new(engine_default);
    wizard.previous_version = None;
    assert!(!wizard.dir_editable(), "off unless the product asks");
}
