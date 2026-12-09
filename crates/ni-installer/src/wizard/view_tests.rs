// Headless tests for `view.rs`: the real widget tree for each page, laid out at the window's size
// with agg-gui's `App`, and what an operator reads on it, for the sample product
// (`spec::sample`).

use super::*;
use crate::spec::{sample, Welcome};
use agg_gui::App;
use std::path::{Path, PathBuf};

fn ui(wizard: Wizard) -> Ui {
    Ui {
        state: Rc::new(RefCell::new(wizard)),
        actions: Rc::new(RefCell::new(Vec::new())),
        font: ui_font().unwrap(),
    }
}

/// Walk the tree, collecting every widget's bounds in window coordinates (agg-gui is y-up: 0 is
/// the bottom).
pub(super) fn all_bounds(widget: &dyn Widget, x: f64, y: f64, out: &mut Vec<agg_gui::Rect>) {
    let b = widget.bounds();
    let rect = agg_gui::Rect::new(x + b.x, y + b.y, b.width, b.height);
    out.push(rect);
    // What a scroll view holds may run past it: that is what it scrolls.
    if widget.type_name() == "ScrollView" {
        return;
    }
    for child in widget.children() {
        all_bounds(child.as_ref(), rect.x, rect.y, out);
    }
}

/// Every Label's text on the laid-out page, checkbox captions included.
pub(super) fn texts(widget: &dyn Widget, out: &mut Vec<String>) {
    if let Some((_, text)) = widget.properties().into_iter().find(|(k, _)| *k == "text") {
        out.push(text);
    }
    for child in widget.children() {
        texts(child.as_ref(), out);
    }
}

fn laid_out(wizard: Wizard) -> App {
    let mut app = App::new(build(ui(wizard)));
    app.layout(WINDOW);
    app.layout(WINDOW);
    app
}

/// Laid out with the theme the window sets for its product, for the pixel tests.
pub(super) fn laid_out_with_theme(wizard: Wizard) -> App {
    crate::wizard::use_theme(&wizard.spec);
    laid_out(wizard)
}

fn page_texts(wizard: Wizard) -> Vec<String> {
    let app = laid_out(wizard);
    let mut out = Vec::new();
    texts(app.root(), &mut out);
    out
}

/// The wizard on each of its pages, as an operator meets them.
pub(super) fn pages(data_dir: &Path) -> Vec<(&'static str, Wizard)> {
    let user = || Some(r"PC\floor".to_owned());
    let fresh = || {
        Wizard::install(
            Arc::new(sample()),
            "0.2.0",
            None,
            PathBuf::from(r"C:\Program Files\Example\SampleApp"),
            Some(data_dir.to_path_buf()),
            "log".into(),
        )
    };
    let mut pages = vec![("welcome", fresh())];
    let mut broken = fresh();
    broken.previous_version = Some("0.1.0".into());
    broken.spec = Arc::new(crate::spec::InstallerSpec {
        welcome: Welcome {
            target: "with the settings file it has now (see below)".into(),
            note: "The settings file C:\\ProgramData\\Example\\SampleApp\\settings.txt is \
                   not valid at line 2, column 14: invalid string. Setup leaves the file as it \
                   is."
            .into(),
            note_is_problem: true,
        },
        ..sample()
    });
    pages.push(("welcome, settings file broken", broken));
    let mut cancelling = fresh();
    cancelling.cancel();
    pages.push(("cancel question", cancelling));
    let mut working = fresh();
    working.next(user);
    for n in 0..60 {
        working.on_line(&format!("log line {n}"));
    }
    working.on_progress(0.4, "Copying files");
    pages.push(("working", working.clone()));
    let mut finished = working.clone();
    finished.on_finished(Outcome::Done);
    pages.push(("finished", finished));
    working.on_line("ERROR: Registering the logon Scheduled Task failed (access denied).");
    working.on_finished(Outcome::DoneWithProblems);
    pages.push(("finished with problems", working));
    let mut uninstall = Wizard::uninstall(
        Arc::new(sample()),
        Some("0.1.0".into()),
        PathBuf::from(r"C:\Program Files\Example\SampleApp"),
        "log".into(),
    );
    pages.push(("uninstall", uninstall.clone()));
    uninstall.next(user);
    uninstall.on_finished(Outcome::Done);
    pages.push(("uninstalled", uninstall));
    pages
}

#[test]
fn the_welcome_page_says_what_is_installed_and_what_for() {
    let data = tempfile::tempdir().unwrap();
    let mut by_name: std::collections::HashMap<_, _> = pages(data.path()).into_iter().collect();
    let welcome = page_texts(by_name.remove("welcome").unwrap());
    let has = |texts: &[String], text: &str| texts.iter().any(|t| t.contains(text));
    for text in [
        "Install Sample App 0.2.0",
        "Installs Sample App 0.2.0 for the sample server.",
        r"Install folder: C:\Program Files\Example\SampleApp",
        "Setup writes the settings once.",
        "Setup stops the sample before it replaces its files.",
        "Install",
        "Cancel",
    ] {
        assert!(has(&welcome, text), "missing {text:?}: {welcome:?}");
    }

    let broken = page_texts(by_name.remove("welcome, settings file broken").unwrap());
    assert!(has(&broken, "is not valid at line 2"), "{broken:?}");
    assert!(
        has(&broken, "with the settings file it has now"),
        "{broken:?}"
    );

    let uninstall = page_texts(by_name.remove("uninstall").unwrap());
    for text in [
        "This removes Sample App 0.1.0 from C:\\Program Files\\Example\\SampleApp: it \
         stops the sample, removes the logon task",
        "The sample's settings in ProgramData stay.",
    ] {
        assert!(has(&uninstall, text), "missing {text:?}: {uninstall:?}");
    }
}

#[test]
fn only_a_good_install_offers_to_start_the_app() {
    let data = tempfile::tempdir().unwrap();
    let start = "Start Sample App now";
    for (name, wizard) in pages(data.path()) {
        let offered = page_texts(wizard).iter().any(|t| t == start);
        let expected = matches!(name, "finished" | "finished with problems");
        assert_eq!(offered, expected, "{name}");
    }
}

/// Every page fits the window: the header at the top, the buttons at the bottom, nothing laid
/// out beyond it.
#[test]
fn every_page_fits_the_window() {
    let data = tempfile::tempdir().unwrap();
    for (name, wizard) in pages(data.path()) {
        let app = laid_out(wizard);
        let mut bounds = Vec::new();
        all_bounds(app.root(), 0.0, 0.0, &mut bounds);
        for rect in &bounds {
            assert!(
                rect.y >= -0.5
                    && rect.y + rect.height <= WINDOW.height + 0.5
                    && rect.x >= -0.5
                    && rect.x + rect.width <= WINDOW.width + 0.5,
                "{name}: laid out outside the window: {rect:?}"
            );
        }
        let lowest = bounds.iter().map(|r| r.y).fold(f64::MAX, f64::min);
        assert!(
            lowest < 20.0,
            "{name}: the button row sits at the bottom: {lowest}"
        );
    }
}

/// Every button's bounds in window coordinates, with its label.
pub(super) fn buttons(widget: &dyn Widget, x: f64, y: f64, out: &mut Vec<(String, agg_gui::Rect)>) {
    let b = widget.bounds();
    let rect = agg_gui::Rect::new(x + b.x, y + b.y, b.width, b.height);
    if widget.type_name() == "Button" {
        let mut label = Vec::new();
        texts(widget, &mut label);
        out.push((label.join(" "), rect));
    }
    for child in widget.children() {
        buttons(child.as_ref(), rect.x, rect.y, out);
    }
}

/// Every separator's bounds in window coordinates.
fn separators(widget: &dyn Widget, x: f64, y: f64, out: &mut Vec<agg_gui::Rect>) {
    let b = widget.bounds();
    let rect = agg_gui::Rect::new(x + b.x, y + b.y, b.width, b.height);
    if widget.type_name() == "Separator" {
        out.push(rect);
    }
    for child in widget.children() {
        separators(child.as_ref(), rect.x, rect.y, out);
    }
}

/// A product's page shows its own content between the engine's header and buttons, with Back; a
/// question it asks shows as a sheet as tall as its text, its buttons on the right.
#[test]
fn a_products_page_and_its_question_sit_in_the_engines_window() {
    let (pages, slow) = crate::wizard::sample_pages::sample_pages();
    let mut wizard = Wizard::install(
        Arc::new(sample()),
        "0.2.0",
        None,
        PathBuf::from(r"C:\Program Files\Example\SampleApp"),
        None,
        "log".into(),
    )
    .with_pages(Box::new(pages));
    let welcome = page_texts(wizard.clone());
    assert!(welcome.iter().any(|t| t == "Next"), "{welcome:?}");
    assert!(!welcome.iter().any(|t| t == "Back"));

    wizard.next(|| None);
    slow.send("fast".into()).unwrap();
    wizard.poll();
    let options = page_texts(wizard.clone());
    for text in [
        "Options",
        "The sample's own page.",
        "Setting: fast",
        "Create a desktop shortcut",
        "Back",
        "Next",
        "Cancel",
    ] {
        assert!(
            options.iter().any(|t| t == text),
            "missing {text:?}: {options:?}"
        );
    }
    let app = laid_out(wizard.clone());
    let mut all = Vec::new();
    buttons(app.root(), 0.0, 0.0, &mut all);
    let labels: Vec<&str> = all.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(
        labels,
        ["Back", "Next", "Cancel"],
        "in order, at the bottom"
    );

    wizard.next(|| None);
    let app = laid_out(wizard);
    let mut out = Vec::new();
    texts(app.root(), &mut out);
    assert!(out.iter().any(|t| t == "Use \"fast\"?"), "{out:?}");
    let mut all = Vec::new();
    buttons(app.root(), 0.0, 0.0, &mut all);
    let yes = all.iter().find(|(label, _)| label == "Yes").expect("Yes");
    let no = all.iter().find(|(label, _)| label == "No").expect("No");
    assert!(yes.1.x < no.1.x && no.1.x > WINDOW.width / 2.0);
}

/// The install folder is a box on a first install of a product that allows it, read-only (with
/// why) on its upgrade, and a line otherwise; an empty one is refused with a notice.
#[test]
fn the_install_folder_is_a_box_when_it_may_be_chosen() {
    let choosing = || {
        let mut spec = sample();
        spec.extras.choose_dir = true;
        Wizard::install(
            Arc::new(spec),
            "0.2.0",
            None,
            PathBuf::from(r"C:\Program Files\Example\SampleApp"),
            None,
            "log".into(),
        )
    };
    let has_field = |wizard: Wizard| {
        let app = laid_out(wizard);
        fn find(widget: &dyn Widget) -> bool {
            widget.type_name() == "TextField" || widget.children().iter().any(|c| find(c.as_ref()))
        }
        find(app.root())
    };
    assert!(has_field(choosing()));
    let mut upgrade = choosing();
    upgrade.previous_version = Some("0.1.0".into());
    assert!(has_field(upgrade.clone()));
    let texts = page_texts(upgrade);
    assert!(texts
        .iter()
        .any(|t| t == "An upgrade stays in the folder the app is installed in."));

    let data = tempfile::tempdir().unwrap();
    let engine_default = pages(data.path()).remove(0).1;
    assert!(!has_field(engine_default));

    let mut empty = choosing();
    empty.set_dir("");
    empty.next(|| None);
    let texts = page_texts(empty);
    assert!(texts
        .iter()
        .any(|t| t == "Choose the folder to install into."));
    assert!(texts.iter().any(|t| t == "OK"), "{texts:?}");
}

/// The buttons sit on the right, as far in from the edge as the page's content, and in the middle
/// of the band under the separator's line, on every page. (Without `fit_width` a row reports the
/// whole width, so its right anchor has nothing to move and the buttons sat on the left. With the
/// footer's own padding, 16, they sat 8 px right of the content, and 8 px low.)
#[test]
fn the_buttons_are_on_the_right() {
    let data = tempfile::tempdir().unwrap();
    for (name, wizard) in pages(data.path()) {
        let asking = wizard.asking();
        let app = laid_out(wizard);
        if asking {
            // The sheet's own buttons, Yes then No, at its right edge (the centered sheet's
            // right edge is well right of the window's middle; on the left they ended short of
            // it).
            let mut all = Vec::new();
            buttons(app.root(), 0.0, 0.0, &mut all);
            let yes = all.iter().find(|(label, _)| label == "Yes").expect("Yes");
            let no = all.iter().find(|(label, _)| label == "No").expect("No");
            assert!(
                yes.1.x < no.1.x && no.1.x + no.1.width > WINDOW.width / 2.0 + 150.0,
                "{name}: {all:?}"
            );
            continue;
        }
        let mut all = Vec::new();
        buttons(app.root(), 0.0, 0.0, &mut all);
        let footer: Vec<_> = all.iter().filter(|(_, b)| b.y < 60.0).collect();
        assert!(!footer.is_empty(), "{name}: no buttons at the bottom");
        let right = footer
            .iter()
            .map(|(_, b)| b.x + b.width)
            .fold(0.0, f64::max);
        assert!(
            (right - (WINDOW.width - 24.0)).abs() <= 1.0,
            "{name}: right edge at {right}"
        );
        let mut lines = Vec::new();
        separators(app.root(), 0.0, 0.0, &mut lines);
        // The lowest separator's line, 1 px tall, 4 px (its inset) above its bottom.
        let line = lines.iter().map(|s| s.y + 4.0).fold(f64::MAX, f64::min);
        for (label, button) in &footer {
            let above = line - (button.y + button.height);
            assert!(
                (button.y - 16.0).abs() <= 1.0 && (above - 16.0).abs() <= 1.0,
                "{name}: {label} {} under the line, {} over the bottom",
                above,
                button.y
            );
        }
        for (label, button) in footer {
            assert!(
                button.x > WINDOW.width / 2.0,
                "{name}: {label} on the left: {button:?}"
            );
        }
    }
}

/// The first widget named `name`, depth first.
fn find<'a>(widget: &'a dyn Widget, name: &str) -> Option<&'a dyn Widget> {
    if widget.type_name() == name {
        return Some(widget);
    }
    widget
        .children()
        .iter()
        .find_map(|child| find(child.as_ref(), name))
}

/// A notice's, a product question's or the cancel question's sheet is as tall as its text: the
/// same margin above the text as under the buttons (a fixed height left one line low in an empty
/// box), and the buttons on the right.
#[test]
fn a_fitted_sheet_fits_its_text() {
    let (pages, slow) = crate::wizard::sample_pages::sample_pages();
    let mut asking = Wizard::install(
        Arc::new(sample()),
        "0.2.0",
        None,
        PathBuf::from(r"C:\Program Files\Example\SampleApp"),
        None,
        "log".into(),
    )
    .with_pages(Box::new(pages));
    asking.next(|| None);
    slow.send(
        "a setting with a long name that the sheet has to wrap onto a second line, \
               and maybe a third"
            .into(),
    )
    .unwrap();
    asking.poll();
    asking.next(|| None);
    let mut notice = asking.clone();
    notice.page = Page::Welcome;
    notice.notice = Some("Choose the folder to install into.".into());
    let mut cancelling = Wizard::install(
        Arc::new(sample()),
        "0.2.0",
        None,
        PathBuf::from(r"C:\Program Files\Example\SampleApp"),
        None,
        "log".into(),
    );
    cancelling.cancel();
    assert!(cancelling.confirming_cancel);
    for (name, wizard) in [
        ("question", asking),
        ("notice", notice),
        ("cancel", cancelling),
    ] {
        let app = laid_out(wizard);
        let sheet = find(app.root(), "ModalSheet").expect(name);
        let column = sheet.children()[0].as_ref();
        let panel = column.bounds();
        let text = column.children()[0].bounds();
        let row = column.children()[1].bounds();
        let above = panel.height - (text.y + text.height);
        let below = row.y;
        let right = panel.width - (row.x + row.width);
        for (what, margin) in [("above", above), ("below", below), ("right", right)] {
            assert!(
                (margin - 24.0).abs() <= 1.0,
                "{name}: {margin} {what}: {panel:?} {text:?} {row:?}"
            );
        }
    }
}

/// The sample as a desktop app named like SampleDraw, whose noun is its name.
pub(super) fn desktop_spec() -> Arc<crate::spec::InstallerSpec> {
    let mut spec = sample();
    spec.app_name = "SampleDraw";
    spec.wording.noun = "SampleDraw";
    spec.extras.no_logon_task = true;
    Arc::new(spec)
}

/// A desktop app's pages: welcome, upgrade, progress, finish, uninstall.
pub(super) fn desktop_pages(spec: Arc<crate::spec::InstallerSpec>) -> Vec<(&'static str, Wizard)> {
    let dir = PathBuf::from(r"C:\Program Files\SampleDraw");
    let welcome = Wizard::install(
        Arc::clone(&spec),
        "1.4.2",
        None,
        dir.clone(),
        None,
        r"C:\Temp\SampleDraw-setup.log".into(),
    );
    let mut upgrade = welcome.clone();
    upgrade.previous_version = Some("1.4.1".into());
    let mut working = welcome.clone();
    working.next(|| None);
    working.on_progress(0.15, "Closing SampleDraw");
    working.on_progress(0.58, "Copying files");
    let mut finished = working.clone();
    finished.on_finished(Outcome::Done);
    let uninstall = Wizard::uninstall(spec, Some("1.4.2".into()), dir, "log".into());
    vec![
        ("welcome", welcome),
        ("upgrade", upgrade),
        ("working", working),
        ("finished", finished),
        ("uninstall", uninstall),
    ]
}

/// A desktop app's welcome and uninstall pages say what happens to it as its user knows it:
/// closed if open (save first), no logon task, never "the SampleDraw".
#[test]
fn a_desktop_apps_pages_say_it_is_closed_and_mention_no_logon_task() {
    let dir = PathBuf::from(r"C:\Program Files\Example\SampleDraw");
    let welcome = Wizard::install(
        desktop_spec(),
        "2.0.0",
        None,
        dir.clone(),
        None,
        "log".into(),
    );
    assert_eq!(welcome.subtitle(), "SampleDraw for this PC.");
    let welcome = page_texts(welcome);
    assert!(
        welcome.iter().any(|t| t
            == "Save your work in SampleDraw first: if it is open, Setup closes it before it \
                replaces its files. Nothing changes until you click Install."),
        "{welcome:?}"
    );

    let uninstall = Wizard::uninstall(desktop_spec(), Some("2.0.0".into()), dir, "log".into());
    assert_eq!(
        uninstall.subtitle(),
        "Closes SampleDraw if it is open and removes it from this PC."
    );
    let uninstall = page_texts(uninstall);
    assert!(
        uninstall.iter().any(|t| t
            == "This removes SampleDraw 2.0.0 from C:\\Program Files\\Example\\SampleDraw: \
                it closes SampleDraw if it is open (save your work first), then removes the \
                program and its shortcuts."),
        "{uninstall:?}"
    );

    for text in welcome.iter().chain(&uninstall) {
        assert!(
            !text.contains("logon")
                && !text.contains("sign in")
                && !text.contains("the SampleDraw"),
            "{text:?}"
        );
    }
}

/// A program that runs all day keeps its wording, word for
/// word.
#[test]
fn a_program_that_runs_all_day_keeps_its_wording() {
    let data = tempfile::tempdir().unwrap();
    let mut by_name: std::collections::HashMap<_, _> = pages(data.path()).into_iter().collect();
    let welcome = by_name.remove("welcome").unwrap();
    assert_eq!(
        welcome.subtitle(),
        "The sample app and the logon task that starts it when you sign in."
    );
    let welcome = page_texts(welcome);
    assert!(
        welcome.iter().any(|t| t
            == "Setup stops the sample before it replaces its files. It starts by itself when \
                you sign in to Windows. Nothing changes until you click Install."),
        "{welcome:?}"
    );
    let uninstall = by_name.remove("uninstall").unwrap();
    assert_eq!(
        uninstall.subtitle(),
        "Stops the sample and removes it from this PC."
    );
    let uninstall = page_texts(uninstall);
    assert!(
        uninstall.iter().any(|t| t
            == "This removes Sample App 0.1.0 from C:\\Program Files\\Example\\SampleApp: \
                it stops the sample, removes the logon task, the program and its shortcuts."),
        "{uninstall:?}"
    );
}
