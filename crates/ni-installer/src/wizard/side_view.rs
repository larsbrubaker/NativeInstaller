//! The wizard's side-panel look ([`crate::side_panel`]): the page's picture down the left edge
//! with the product's mark and name over it, and to its right the page (title, subtitle, content)
//! over the buttons, in the product's colours. `view.rs` builds this instead of its header band
//! when the product has a side panel; the questions' sheets are the same in both looks.

use std::sync::Arc;

use agg_gui::{
    Checkbox, Color, DrawCtx, Event, EventResult, FlexColumn, HAnchor, ImageSampling, Insets,
    Label, Rect, Size, SizedBox, VAnchor, Visuals, Widget,
};

use super::model::{Outcome, Page, Wizard};
use super::view::{self, Ui};
use crate::side_panel::{PageColors, Picture, SidePanel};

const ERROR_FG: Color = Color::from_rgb8(0xC0, 0x39, 0x2B);
const TITLE: f64 = 22.0;
const BODY: f64 = 14.0;
const NOTE: f64 = 13.0;
const FOOTER: f64 = 60.0;
const BUTTON_HEIGHT: f64 = 36.0;

/// The light theme in the product's colours: the primary button and the checkbox in its accent,
/// the secondary button white with its border, a disabled button in its disabled colours (agg-gui
/// draws a disabled button from `track_bg` and `text_dim`).
pub(super) fn visuals(colors: &PageColors) -> Visuals {
    let darker = |c: Color, by: f32| Color::rgba(c.r * by, c.g * by, c.b * by, c.a);
    let mut v = Visuals::light();
    v.accent = colors.accent;
    v.accent_hovered = darker(colors.accent, 0.9);
    v.accent_pressed = darker(colors.accent, 0.8);
    v.accent_focus = colors.accent.with_alpha(0.55);
    v.widget_bg = Color::white();
    v.widget_bg_hovered = Color::from_rgb8(0xF2, 0xF5, 0xF6);
    v.widget_stroke = colors.button_border;
    v.track_bg = colors.disabled;
    v.text_dim = colors.disabled_text;
    v.text_color = colors.body;
    v
}

/// The window's content beside the side panel: the panel, then the page over its buttons.
pub(super) fn body(ui: &Ui, state: &Wizard, panel: &SidePanel) -> Box<dyn Widget> {
    let c = &panel.colors;
    let removing = state.uninstalling;
    let picture = match state.page {
        _ if removing => &panel.remove,
        Page::Welcome if state.previous_version.is_some() => &panel.upgrade,
        Page::Welcome | Page::Product => &panel.welcome,
        Page::Working => &panel.working,
        Page::ConfirmUninstall => &panel.remove,
        Page::Finished => &panel.finished,
    };
    let wordmark = Label::new(panel.wordmark, Arc::clone(&ui.font))
        .with_font_size(18.0)
        .with_strong(true)
        .with_color(if removing {
            panel.remove_wordmark_color
        } else {
            panel.wordmark_color
        });
    let footer = view::footer(ui, state, true)
        .with_inner_padding(Insets::from_sides(
            20.0,
            20.0,
            12.0,
            FOOTER - 1.0 - 12.0 - BUTTON_HEIGHT,
        ))
        .with_gap(10.0);
    let right = FlexColumn::new()
        .with_h_anchor(HAnchor::STRETCH)
        .with_v_anchor(VAnchor::STRETCH)
        .with_background(Color::white())
        .with_gap(0.0)
        .add_flex(page(ui, state, c), 1.0)
        .add(Box::new(Rule(Rect::default(), c.rule, Vec::new())))
        .add(Box::new(footer));
    Box::new(SideLayout {
        bounds: Rect::default(),
        children: vec![Box::new(wordmark), Box::new(right)],
        width: panel.width,
        background: if removing {
            panel.remove_background
        } else {
            panel.background
        },
        picture: picture.clone(),
        mark: panel.mark.clone(),
    })
}

/// A primary button's height and width floor in this look.
pub(super) const BUTTON_MIN: Size = Size::new(88.0, BUTTON_HEIGHT);

fn text(ui: &Ui, text: impl Into<String>, size: f64, color: Color) -> Box<dyn Widget> {
    Box::new(ui.wrapped(text, size, color))
}

/// Space between two lines of the page beyond the column's gap.
fn gap(height: f64) -> Box<dyn Widget> {
    Box::new(SizedBox::new().with_height(height))
}

fn page(ui: &Ui, state: &Wizard, c: &PageColors) -> Box<dyn Widget> {
    let mut column = FlexColumn::new()
        .with_h_anchor(HAnchor::STRETCH)
        .with_v_anchor(VAnchor::STRETCH)
        .with_inner_padding(Insets::from_sides(28.0, 28.0, 28.0, 16.0))
        .with_gap(10.0)
        .add(Box::new(
            Label::new(state.title(), Arc::clone(&ui.font))
                .with_font_size(TITLE)
                .with_color(c.title)
                .with_strong(true)
                .with_wrap(true)
                .with_h_anchor(HAnchor::STRETCH),
        ))
        .add(text(ui, state.subtitle(), NOTE, c.subtitle));
    // Below the subtitle, as far as the design spaces each page.
    let space = match state.page {
        Page::Working => 30.0,
        Page::Finished => 8.0,
        _ => 0.0,
    };
    if space > 0.0 {
        column = column.add(gap(space));
    }
    let content: Vec<Box<dyn Widget>> = match state.page {
        Page::Welcome => {
            let note = if state.settings_note_is_problem() {
                ERROR_FG
            } else {
                c.note
            };
            vec![
                text(ui, state.intro(), BODY, c.body),
                view::install_folder(ui, state),
                text(ui, state.settings_note(), NOTE, note),
                text(ui, view::before_install(state), NOTE, c.note),
            ]
        }
        Page::Product => match &state.pages {
            Some(pages) => vec![Box::new(pages.0.borrow().view(&ui.font))],
            None => Vec::new(),
        },
        Page::ConfirmUninstall => vec![
            text(ui, view::removes(state), BODY, c.body),
            text(ui, state.spec.wording.uninstall_keeps, NOTE, c.note),
        ],
        Page::Working => working(ui, state, c),
        Page::Finished => finished(ui, state, c),
    };
    for widget in content {
        column = column.add(widget);
    }
    Box::new(column)
}

/// What is being done, the bar, and the steps so far.
fn working(ui: &Ui, state: &Wizard, c: &PageColors) -> Vec<Box<dyn Widget>> {
    let step = Label::new(state.step.clone(), Arc::clone(&ui.font))
        .with_font_size(BODY)
        .with_color(c.body)
        .with_strong(true);
    vec![
        Box::new(step),
        Box::new(Bar {
            bounds: Rect::default(),
            fraction: state.progress,
            track: c.track,
            fill: c.accent,
            children: Vec::new(),
        }),
        text(ui, state.steps.join("  ·  "), NOTE, c.note),
    ]
}

fn finished(ui: &Ui, state: &Wizard, c: &PageColors) -> Vec<Box<dyn Widget>> {
    let app = state.spec.app_name;
    let mut out: Vec<Box<dyn Widget>> = Vec::new();
    match (&state.outcome, state.uninstalling) {
        (Some(Outcome::Failed(why)), _) => out.push(text(ui, why.clone(), BODY, ERROR_FG)),
        (Some(Outcome::DoneWithProblems), _) => out.push(text(
            ui,
            format!(
                "{app} {} is installed, but a step needs attention:",
                state.version
            ),
            BODY,
            ERROR_FG,
        )),
        (_, true) => out.push(text(
            ui,
            format!("{app} has been removed from this PC."),
            BODY,
            c.body,
        )),
        _ => {}
    }
    for error in &state.errors {
        out.push(text(ui, format!("•  {error}"), BODY, ERROR_FG));
    }
    if state.can_start_app() {
        let start = ui.clone();
        out.push(Box::new(
            Checkbox::new(
                format!("Start {app} now"),
                Arc::clone(&ui.font),
                state.start_app,
            )
            .with_font_size(BODY)
            .with_label_color(c.body)
            .on_change(move |on| {
                start.state.borrow_mut().set_start_app(on);
                agg_gui::animation::request_draw();
            }),
        ));
    }
    if let (true, Some(note)) = (state.installed_cleanly(), state.spec.extras.finish_note) {
        out.push(text(ui, note, NOTE, c.note));
    }
    if state.installed_cleanly() {
        // The rest of the page's height, then the log's path at the bottom (elsewhere the
        // subtitle says where it is).
        out.push(Box::new(SizedBox::new().with_v_anchor(VAnchor::STRETCH)));
        out.push(text(
            ui,
            format!("Setup log: {}", state.log_path),
            12.0,
            c.note,
        ));
    }
    out
}

/// A line across the column, one pixel tall.
struct Rule(Rect, Color, Vec<Box<dyn Widget>>);

impl Widget for Rule {
    fn bounds(&self) -> Rect {
        self.0
    }
    fn set_bounds(&mut self, bounds: Rect) {
        self.0 = bounds;
    }
    fn children(&self) -> &[Box<dyn Widget>] {
        &self.2
    }
    fn children_mut(&mut self) -> &mut Vec<Box<dyn Widget>> {
        &mut self.2
    }
    fn h_anchor(&self) -> HAnchor {
        HAnchor::STRETCH
    }
    fn layout(&mut self, available: Size) -> Size {
        Size::new(available.width, 1.0)
    }
    fn paint(&mut self, ctx: &mut dyn DrawCtx) {
        ctx.set_fill_color(self.1);
        ctx.begin_path();
        ctx.rect(0.0, 0.0, self.0.width, 1.0);
        ctx.fill();
    }
    fn on_event(&mut self, _: &Event) -> EventResult {
        EventResult::Ignored
    }
}

/// The progress bar: 8 px, rounded, the track and the fill.
struct Bar {
    bounds: Rect,
    fraction: f64,
    track: Color,
    fill: Color,
    children: Vec<Box<dyn Widget>>,
}

impl Widget for Bar {
    fn type_name(&self) -> &'static str {
        "ProgressBar"
    }
    fn bounds(&self) -> Rect {
        self.bounds
    }
    fn set_bounds(&mut self, bounds: Rect) {
        self.bounds = bounds;
    }
    fn children(&self) -> &[Box<dyn Widget>] {
        &self.children
    }
    fn children_mut(&mut self) -> &mut Vec<Box<dyn Widget>> {
        &mut self.children
    }
    fn h_anchor(&self) -> HAnchor {
        HAnchor::STRETCH
    }
    fn layout(&mut self, available: Size) -> Size {
        Size::new(available.width, 8.0)
    }
    fn paint(&mut self, ctx: &mut dyn DrawCtx) {
        let w = self.bounds.width;
        ctx.set_fill_color(self.track);
        ctx.begin_path();
        ctx.rounded_rect(0.0, 0.0, w, 8.0, 4.0);
        ctx.fill();
        let filled = w * self.fraction.clamp(0.0, 1.0);
        if filled >= 1.0 {
            ctx.set_fill_color(self.fill);
            ctx.begin_path();
            ctx.rounded_rect(0.0, 0.0, filled.max(8.0), 8.0, 4.0);
            ctx.fill();
        }
    }
    fn on_event(&mut self, _: &Event) -> EventResult {
        EventResult::Ignored
    }
}

/// The panel (its colour, the page's picture, the mark; the wordmark is its first child) at the
/// left, the page (its second child) in the rest of the window.
struct SideLayout {
    bounds: Rect,
    children: Vec<Box<dyn Widget>>,
    width: f64,
    background: Color,
    picture: Picture,
    mark: Picture,
}

/// `picture` drawn in a panel `height` tall: its placement is from the panel's top left, and
/// agg-gui's y runs up from the bottom.
fn draw_picture(ctx: &mut dyn DrawCtx, picture: &Picture, height: f64) {
    ctx.save();
    ctx.set_global_alpha(picture.opacity);
    ctx.draw_image_rgba_arc_sampled(
        &picture.rgba,
        picture.width,
        picture.height,
        picture.x,
        height - picture.y - picture.draw_height,
        picture.draw_width,
        picture.draw_height,
        ImageSampling::Smooth,
    );
    ctx.restore();
}

impl Widget for SideLayout {
    fn type_name(&self) -> &'static str {
        "SidePanel"
    }
    fn bounds(&self) -> Rect {
        self.bounds
    }
    fn set_bounds(&mut self, bounds: Rect) {
        self.bounds = bounds;
    }
    fn children(&self) -> &[Box<dyn Widget>] {
        &self.children
    }
    fn children_mut(&mut self) -> &mut Vec<Box<dyn Widget>> {
        &mut self.children
    }
    fn h_anchor(&self) -> HAnchor {
        HAnchor::STRETCH
    }
    fn v_anchor(&self) -> VAnchor {
        VAnchor::STRETCH
    }
    fn layout(&mut self, available: Size) -> Size {
        let (w, h) = (available.width, available.height);
        let mark = &self.mark;
        let label = self.children[0].layout(Size::new(self.width, h));
        // Beside the mark, centred on it.
        let x = mark.x + mark.draw_width + 8.0;
        let centre = h - mark.y - mark.draw_height / 2.0;
        self.children[0].set_bounds(Rect::new(
            x,
            (centre - label.height / 2.0).round(),
            label.width,
            label.height,
        ));
        let page = Size::new((w - self.width).max(0.0), h);
        self.children[1].layout(page);
        self.children[1].set_bounds(Rect::new(self.width, 0.0, page.width, page.height));
        available
    }
    fn paint(&mut self, ctx: &mut dyn DrawCtx) {
        let h = self.bounds.height;
        ctx.set_fill_color(self.background);
        ctx.begin_path();
        ctx.rect(0.0, 0.0, self.width, h);
        ctx.fill();
        ctx.save();
        ctx.clip_rect(0.0, 0.0, self.width, h);
        draw_picture(ctx, &self.picture, h);
        draw_picture(ctx, &self.mark, h);
        ctx.restore();
    }
    fn on_event(&mut self, _: &Event) -> EventResult {
        EventResult::Ignored
    }
}
