//! The wizard drawn with agg-gui: a header with the page's title, the page, and the buttons,
//! rebuilt from [`Wizard`] whenever its revision moves. A question (whether to cancel, a notice,
//! or one the product's pages ask) shows as a sheet over the page. A product's own pages draw
//! their content themselves ([`super::pages::ProductPages::view`]). `mod.rs` runs the window
//! around it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use agg_gui::{
    Button, Checkbox, Color, FlexColumn, FlexRow, Font, HAnchor, Insets, Label, ModalSheet,
    ProgressBar, Rebuilder, ScrollView, Separator, Size, SizedBox, Stack, TextField, VAnchor,
    Widget,
};

use super::model::{Action, Outcome, Page, Wizard};
use super::pages::Question;
use crate::output::ERROR_PREFIX;

const PAGE_BG: Color = Color::from_rgb8(0xFF, 0xFF, 0xFF);
const HEADER_BG: Color = Color::from_rgb8(0xF3, 0xF5, 0xF7);
/// A slate blue for the page titles.
const TITLE_FG: Color = Color::from_rgb8(0x47, 0x65, 0x7A);
const TEXT_FG: Color = Color::from_rgb8(0x20, 0x20, 0x20);
const DIM_FG: Color = Color::from_rgb8(0x5F, 0x66, 0x6D);
const ERROR_FG: Color = Color::from_rgb8(0xC0, 0x39, 0x2B);
const OK_FG: Color = Color::from_rgb8(0x2E, 0x7D, 0x32);

const TEXT: f64 = 14.0;
const SMALL: f64 = 12.5;
/// A question's or a notice's sheet; its height fits the text.
const SHEET_WIDTH: f64 = 480.0;

/// The window's size, in logical pixels.
pub const WINDOW: Size = Size::new(640.0, 480.0);

/// The UI font, compiled in: Noto Sans (SIL Open Font License 1.1). Its license is beside it in
/// this crate's assets; the setup exe and the uninstaller carry the font, so a product ships that
/// license with its files (README.md).
const UI_FONT: &[u8] = include_bytes!("../../assets/fonts/NotoSans-Regular.ttf");

pub fn ui_font() -> Result<Arc<Font>, String> {
    Font::from_slice(UI_FONT)
        .map(Arc::new)
        .map_err(|err| format!("parsing the embedded UI font: {err}"))
}

/// The model, and what its buttons ask the window to do.
#[derive(Clone)]
pub struct Ui {
    pub state: Rc<RefCell<Wizard>>,
    pub actions: Rc<RefCell<Vec<Action>>>,
    pub font: Arc<Font>,
}

impl Ui {
    fn act(&self, action: Action) {
        if action != Action::None {
            self.actions.borrow_mut().push(action);
        }
        agg_gui::animation::request_draw();
    }

    pub(super) fn wrapped(&self, text: impl Into<String>, size: f64, color: Color) -> Label {
        Label::new(text, Arc::clone(&self.font))
            .with_font_size(size)
            .with_color(color)
            .with_wrap(true)
            .with_h_anchor(HAnchor::STRETCH)
    }

    fn button(&self, text: &str, on_click: impl FnMut() + 'static) -> Button {
        Button::new(text, Arc::clone(&self.font))
            .with_font_size(TEXT)
            .with_min_size(Size::new(96.0, 0.0))
            .on_click(on_click)
    }
}

/// The whole window, rebuilt when the model's revision moves.
pub fn build(ui: Ui) -> Box<dyn Widget> {
    let version = Rc::clone(&ui.state);
    // Every widget fits its content unless told otherwise; the window's root has to fill the
    // window.
    Box::new(
        Rebuilder::new(move || version.borrow().revision(), move || window(&ui))
            .with_h_anchor(HAnchor::STRETCH)
            .with_v_anchor(VAnchor::STRETCH),
    )
}

fn window(ui: &Ui) -> Box<dyn Widget> {
    let state = ui.state.borrow();
    let main: Box<dyn Widget> = match &state.spec.extras.side_panel {
        Some(panel) => super::side_view::body(ui, &state, panel),
        None => Box::new(engine_look(ui, &state)),
    };
    let mut root = Stack::new()
        .with_h_anchor(HAnchor::STRETCH)
        .with_v_anchor(VAnchor::STRETCH)
        .add(main);
    if state.confirming_cancel {
        root = root.add(Box::new(fitted_sheet(
            ui,
            &Question::Confirm(state.cancel_question()),
        )));
    } else if let Some(notice) = &state.notice {
        root = root.add(Box::new(fitted_sheet(
            ui,
            &Question::Notice(notice.clone()),
        )));
    } else if let Some(question) = state.product_question() {
        root = root.add(Box::new(fitted_sheet(ui, &question)));
    }
    Box::new(root)
}

/// The engine's own look: a header band with the title over the page and the buttons.
fn engine_look(ui: &Ui, state: &Wizard) -> FlexColumn {
    FlexColumn::new()
        .with_h_anchor(HAnchor::STRETCH)
        .with_v_anchor(VAnchor::STRETCH)
        .with_background(PAGE_BG)
        .add(Box::new(header(ui, state)))
        .add(Box::new(Separator::horizontal()))
        .add_flex(page(ui, state), 1.0)
        .add(Box::new(Separator::horizontal()))
        .add(Box::new(footer(ui, state, false)))
}

fn header(ui: &Ui, state: &Wizard) -> FlexColumn {
    FlexColumn::new()
        .with_h_anchor(HAnchor::STRETCH)
        .with_background(HEADER_BG)
        .with_inner_padding(Insets::symmetric(24.0, 14.0))
        .with_gap(4.0)
        .add(Box::new(
            Label::new(state.title(), Arc::clone(&ui.font))
                .with_font_size(19.0)
                .with_color(TITLE_FG)
                .with_strong(true),
        ))
        .add(Box::new(ui.wrapped(state.subtitle(), SMALL, DIM_FG)))
}

/// The buttons, at their own size on the right. (A `Spacer` would push them there too, but it
/// takes the height on offer as well, and the row would swallow the page.) Without `fit_width`
/// the row reports the whole width, so the anchor has nothing to move and the buttons sit on the
/// left. The right edge lines up with the page's content. Above, the separator's inset and the
/// column's gap already leave 8 px, so the buttons sit in the middle of the band below the line.
///
/// `side`: the side-panel look's buttons, 36 px tall, the secondary ones white with a border.
pub(super) fn footer(ui: &Ui, state: &Wizard, side: bool) -> FlexRow {
    let sized = move |button: Button, primary: bool| {
        if !side {
            button
        } else if primary {
            button.with_min_size(super::side_view::BUTTON_MIN)
        } else {
            button
                .with_min_size(super::side_view::BUTTON_MIN)
                .with_subtle()
                .with_outlined()
                // A subtle button is drawn as the primary one unless it says it is not.
                .with_active_fn(|| false)
        }
    };
    let next = ui.clone();
    let enabled = Rc::clone(&ui.state);
    let mut row = FlexRow::new()
        .with_h_anchor(HAnchor::RIGHT)
        .with_fit_width(true)
        .with_inner_padding(Insets::from_sides(24.0, 24.0, 8.0, 16.0))
        .with_gap(8.0);
    if state.can_go_back() {
        let back = ui.clone();
        row = row.add(Box::new(sized(
            ui.button("Back", move || {
                back.state.borrow_mut().back();
                agg_gui::animation::request_draw();
            }),
            false,
        )));
    }
    row = row.add(Box::new(sized(
        ui.button(state.next_label(), move || {
            let action = next.state.borrow_mut().next(crate::task_user);
            next.act(action);
        })
        .with_enabled_fn(move || enabled.borrow().next_enabled())
        .with_default_action(),
        true,
    )));
    if state.can_cancel() {
        let cancel = ui.clone();
        row = row.add(Box::new(sized(
            ui.button("Cancel", move || {
                let action = cancel.state.borrow_mut().cancel();
                cancel.act(action);
            })
            .with_cancel_action(),
            false,
        )));
    }
    row
}

/// A notice (OK), or a question (Yes, No): whether to cancel, or one the product's pages ask. As
/// tall as its text needs: a fixed height would leave a short one low in an empty box and cut off
/// a long one.
fn fitted_sheet(ui: &Ui, question: &Question) -> ModalSheet {
    let answer = |yes: bool| {
        let ui = ui.clone();
        move || {
            let action = ui.state.borrow_mut().answer(yes, crate::task_user);
            ui.act(action);
        }
    };
    let mut buttons = FlexRow::new()
        .with_h_anchor(HAnchor::RIGHT)
        .with_fit_width(true)
        .with_gap(8.0);
    buttons = match question {
        Question::Notice(_) => buttons.add(Box::new(
            ui.button("OK", answer(true)).with_default_action(),
        )),
        Question::Confirm(_) => buttons
            .add(Box::new(
                ui.button("Yes", answer(true)).with_default_action(),
            ))
            .add(Box::new(
                ui.button("No", answer(false)).with_cancel_action(),
            )),
    };
    let mut content = FlexColumn::new()
        .with_h_anchor(HAnchor::STRETCH)
        .with_inner_padding(Insets::all(24.0))
        .with_gap(20.0)
        .add(Box::new(ui.wrapped(question.text(), TEXT, TEXT_FG)))
        .add(Box::new(buttons));
    // The sheet is as tall as it is told to be and the column fills it from the top, so the
    // column is measured.
    let height = content.layout(Size::new(SHEET_WIDTH, 10_000.0)).height;
    let close = answer(false);
    ModalSheet::new(Rc::new(Cell::new(true)), Box::new(content))
        .with_panel_size(Size::new(SHEET_WIDTH, height.ceil()))
        .with_on_close(move || {
            let close = close.clone();
            close()
        })
}

fn page(ui: &Ui, state: &Wizard) -> Box<dyn Widget> {
    let content = match state.page {
        Page::Welcome => welcome(ui, state),
        Page::Product => match &state.pages {
            Some(pages) => pages.0.borrow().view(&ui.font),
            None => FlexColumn::new(),
        },
        Page::ConfirmUninstall => confirm_uninstall(ui, state),
        Page::Working => working(ui, state),
        Page::Finished => finished(ui, state),
    };
    Box::new(
        content
            .with_h_anchor(HAnchor::STRETCH)
            .with_v_anchor(VAnchor::STRETCH)
            .with_inner_padding(Insets::symmetric(24.0, 18.0))
            .with_gap(12.0),
    )
}

fn welcome(ui: &Ui, state: &Wizard) -> FlexColumn {
    let note_color = if state.settings_note_is_problem() {
        ERROR_FG
    } else {
        DIM_FG
    };
    FlexColumn::new()
        .add(Box::new(ui.wrapped(state.intro(), TEXT, TEXT_FG)))
        .add(install_folder(ui, state))
        .add(Box::new(ui.wrapped(
            state.settings_note(),
            SMALL,
            note_color,
        )))
        .add(Box::new(ui.wrapped(before_install(state), SMALL, DIM_FG)))
}

/// The welcome page's last line: what happens to the running app, and that nothing has yet.
pub(super) fn before_install(state: &Wizard) -> String {
    if state.spec.extras.no_logon_task {
        // A desktop app is closed without asking: say so while the user can still save.
        format!(
            "Save your work in {app} first: if it is open, Setup closes it before it replaces \
             its files. Nothing changes until you click {}.",
            state.next_label(),
            app = state.spec.app_name
        )
    } else {
        format!(
            "Setup stops the {} before it replaces its files. It starts by itself when you sign \
             in to Windows. Nothing changes until you click Install.",
            state.spec.wording.noun
        )
    }
}

/// Where the program goes: a box to change it on a first install of a product that allows it
/// ([`Wizard::dir_editable`]), else just the folder; an upgrade says why it stays there.
pub(super) fn install_folder(ui: &Ui, state: &Wizard) -> Box<dyn Widget> {
    let dir = state.dir.display().to_string();
    let editable = state.dir_editable();
    if !editable && !(state.spec.extras.choose_dir && state.previous_version.is_some()) {
        return Box::new(ui.wrapped(format!("Install folder: {dir}"), TEXT, TEXT_FG));
    }
    let typed = ui.clone();
    let field = TextField::new(Arc::clone(&ui.font))
        .with_font_size(TEXT)
        .with_text(dir)
        .with_read_only(!editable)
        .on_change(move |text| typed.state.borrow_mut().set_dir(text));
    let row = FlexRow::new()
        .with_h_anchor(HAnchor::STRETCH)
        .with_gap(8.0)
        .add(Box::new(SizedBox::new().with_width(120.0).with_child(
            Box::new(Label::new("Install folder:", Arc::clone(&ui.font)).with_font_size(TEXT)),
        )))
        .add_flex(Box::new(field), 1.0);
    if editable {
        return Box::new(row);
    }
    Box::new(
        FlexColumn::new()
            .with_h_anchor(HAnchor::STRETCH)
            .with_gap(6.0)
            .add(Box::new(row))
            .add(Box::new(ui.wrapped(
                "An upgrade stays in the folder the app is installed in.",
                SMALL,
                DIM_FG,
            ))),
    )
}

fn confirm_uninstall(ui: &Ui, state: &Wizard) -> FlexColumn {
    FlexColumn::new()
        .add(Box::new(ui.wrapped(removes(state), TEXT, TEXT_FG)))
        .add(Box::new(ui.wrapped(
            state.spec.wording.uninstall_keeps,
            SMALL,
            DIM_FG,
        )))
}

/// The uninstaller's first page: what it removes, from where.
pub(super) fn removes(state: &Wizard) -> String {
    let version = state
        .previous_version
        .as_deref()
        .map(|v| format!(" {v}"))
        .unwrap_or_default();
    if state.spec.extras.no_logon_task {
        format!(
            "This removes {app}{version} from {}: it closes {app} if it is open (save \
                     your work first), then removes the program and its shortcuts.",
            state.dir.display(),
            app = state.spec.app_name
        )
    } else {
        format!(
            "This removes {}{version} from {}: it stops the {}, removes the logon task, \
                     the program and its shortcuts.",
            state.spec.app_name,
            state.dir.display(),
            state.spec.wording.noun
        )
    }
}

fn working(ui: &Ui, state: &Wizard) -> FlexColumn {
    FlexColumn::new()
        .add(Box::new(
            ProgressBar::new(state.progress, Arc::clone(&ui.font))
                .with_h_anchor(HAnchor::STRETCH)
                .with_min_size(Size::new(0.0, 18.0)),
        ))
        .add_flex(Box::new(log_view(ui, &state.lines)) as Box<dyn Widget>, 1.0)
}

fn log_view(ui: &Ui, lines: &[String]) -> ScrollView {
    let mut text = FlexColumn::new()
        .with_h_anchor(HAnchor::STRETCH)
        .with_gap(2.0);
    for line in lines {
        let color = if line.starts_with(ERROR_PREFIX) {
            ERROR_FG
        } else {
            DIM_FG
        };
        text = text.add(Box::new(ui.wrapped(line.clone(), SMALL, color)));
    }
    ScrollView::new(Box::new(text))
        .with_stick_to_bottom(true)
        .with_h_anchor(HAnchor::STRETCH)
        .with_v_anchor(VAnchor::STRETCH)
}

fn finished(ui: &Ui, state: &Wizard) -> FlexColumn {
    let app = state.spec.app_name;
    let mut page = FlexColumn::new();
    let (text, color) = match (&state.outcome, state.uninstalling) {
        (Some(Outcome::Failed(why)), _) => (why.clone(), ERROR_FG),
        (Some(Outcome::DoneWithProblems), _) => (
            format!(
                "{app} {} is installed, but a step needs attention:",
                state.version
            ),
            ERROR_FG,
        ),
        (_, true) => (format!("{app} has been removed from this PC."), OK_FG),
        (_, false) => (format!("{app} {} is installed.", state.version), OK_FG),
    };
    page = page.add(Box::new(ui.wrapped(text, TEXT, color)));
    for error in &state.errors {
        page = page.add(Box::new(ui.wrapped(format!("•  {error}"), TEXT, ERROR_FG)));
    }
    if state.can_start_app() {
        let start = ui.clone();
        page = page.add(Box::new(
            Checkbox::new(
                format!("Start {app} now"),
                Arc::clone(&ui.font),
                state.start_app,
            )
            .with_font_size(TEXT)
            .on_change(move |on| {
                start.state.borrow_mut().set_start_app(on);
                agg_gui::animation::request_draw();
            }),
        ));
    }
    page.add_flex(Box::new(log_view(ui, &state.lines)) as Box<dyn Widget>, 1.0)
}

#[cfg(test)]
#[path = "view_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "look_tests.rs"]
mod look_tests;

#[cfg(test)]
#[path = "side_view_tests.rs"]
mod side_tests;
