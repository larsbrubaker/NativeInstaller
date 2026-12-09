// Headless tests for the side-panel look (`side_view.rs`): a desktop app named like SampleDraw with
// its side panel, each page laid out at the window's size and rendered off screen. The pictures
// are one colour each, so a pixel tells which is drawn.

use super::look_tests::render;
use super::tests::{buttons, desktop_pages, desktop_spec, laid_out_with_theme, texts};
use super::*;
use crate::side_panel::{PageColors, Picture, SidePanel};

/// A picture of one colour, `w` by `h` pixels.
fn solid(rgba: [u8; 4], w: u32, h: u32) -> Picture {
    Picture {
        rgba: Arc::new(rgba.repeat((w * h) as usize)),
        width: w,
        height: h,
        x: 0.0,
        y: 0.0,
        draw_width: f64::from(w),
        draw_height: f64::from(h),
        opacity: 1.0,
    }
}

const PANEL_BG: Color = Color::from_rgb8(0xDF, 0xF1, 0xF4);
const REMOVE_BG: Color = Color::from_rgb8(0xEC, 0xEF, 0xF0);

/// SampleDraw's side panel, with a one-colour picture per page.
fn side_spec() -> Arc<crate::spec::InstallerSpec> {
    let mut spec = Arc::try_unwrap(desktop_spec()).ok().unwrap();
    let rgb = Color::from_rgb8;
    let picture = |r, g, b| solid([r, g, b, 255], 4, 8).at(0.0, 30.0, 200.0, 480.0);
    spec.extras.finish_note = Some(
        "You will find SampleDraw in the Start menu, and double-clicking an .sdoc design opens it.",
    );
    spec.extras.side_panel = Some(SidePanel {
        width: 200.0,
        background: PANEL_BG,
        remove_background: REMOVE_BG,
        mark: solid([0x05, 0x7C, 0x8F, 255], 2, 2).at(20.0, 20.0, 30.0, 30.0),
        wordmark: "SampleDraw",
        wordmark_color: rgb(0x0B, 0x4F, 0x5A),
        remove_wordmark_color: rgb(0x33, 0x45, 0x4A),
        welcome: picture(255, 0, 0),
        upgrade: picture(0, 255, 0),
        working: picture(0, 0, 255),
        finished: picture(255, 255, 0),
        remove: picture(0, 0, 0).with_opacity(0.55),
        colors: PageColors {
            title: rgb(0x12, 0x34, 0x3B),
            subtitle: rgb(0x45, 0x63, 0x6A),
            body: rgb(0x1F, 0x2A, 0x30),
            note: rgb(0x56, 0x67, 0x6C),
            rule: rgb(0xE3, 0xE8, 0xEA),
            accent: rgb(0x05, 0x7C, 0x8F),
            track: rgb(0xDC, 0xEF, 0xF2),
            button_border: rgb(0xB8, 0xC4, 0xC8),
            disabled: rgb(0xDD, 0xE3, 0xE5),
            disabled_text: rgb(0x56, 0x65, 0x6A),
        },
    });
    Arc::new(spec)
}

fn side_pages() -> std::collections::HashMap<&'static str, Wizard> {
    desktop_pages(side_spec()).into_iter().collect()
}

/// The pixel at `x`, `y` from the window's top left, as RGB.
fn pixel(fb: &agg_gui::Framebuffer, x: u32, y: u32) -> [u8; 3] {
    let row = fb.height() - 1 - y;
    let i = ((row * fb.width() + x) * 4) as usize;
    let p = &fb.pixels()[i..i + 3];
    [p[0], p[1], p[2]]
}

fn rgb8(c: Color) -> [u8; 3] {
    [c.r, c.g, c.b].map(|v| (v * 255.0).round() as u8)
}

/// Each page shows its own picture over the panel's colour, the uninstaller's faded on its grey;
/// the mark sits at the top left and the page beside the panel is white.
#[test]
fn each_page_draws_its_picture_in_the_panel() {
    let faded = rgb8(REMOVE_BG).map(|c| (f64::from(c) * 0.45).round() as u8);
    let mut pages = side_pages();
    for (name, colour) in [
        ("welcome", [255, 0, 0]),
        ("upgrade", [0, 255, 0]),
        ("working", [0, 0, 255]),
        ("finished", [255, 255, 0]),
        ("uninstall", faded),
    ] {
        let fb = render(pages.remove(name).unwrap());
        let got = pixel(&fb, 150, 300);
        assert!(
            got.iter().zip(colour).all(|(a, b)| a.abs_diff(b) <= 2),
            "{name}: {got:?}, not {colour:?}"
        );
        // Above the picture (it starts 30 px down), right of the wordmark: the panel's colour.
        let bg = if name == "uninstall" {
            REMOVE_BG
        } else {
            PANEL_BG
        };
        assert_eq!(pixel(&fb, 190, 5), rgb8(bg), "{name}");
        assert_eq!(pixel(&fb, 35, 35), [0x05, 0x7C, 0x8F], "{name}: the mark");
        assert_eq!(pixel(&fb, 630, 200), [255, 255, 255], "{name}");
        // The rule over the buttons spans the page's column only.
        assert_eq!(pixel(&fb, 400, 480 - 60), [0xE3, 0xE8, 0xEA], "{name}");
        assert_ne!(pixel(&fb, 100, 480 - 60), [0xE3, 0xE8, 0xEA], "{name}");
    }
}

/// Every label's text with its bounds in window coordinates.
fn positioned_texts(widget: &dyn Widget, x: f64, y: f64, out: &mut Vec<(String, agg_gui::Rect)>) {
    let b = widget.bounds();
    let rect = agg_gui::Rect::new(x + b.x, y + b.y, b.width, b.height);
    if widget.type_name() == "Label" {
        if let Some((_, text)) = widget.properties().into_iter().find(|(k, _)| *k == "text") {
            out.push((text, rect));
        }
    }
    for child in widget.children() {
        positioned_texts(child.as_ref(), rect.x, rect.y, out);
    }
}

/// The page sits in the column right of the panel: its title 28 px in and down, the buttons 36
/// px tall in the 60 px band at the bottom, 20 px from the right edge; no text over the panel
/// but the wordmark, none past the column's padding.
#[test]
fn the_page_sits_beside_the_panel() {
    for (name, wizard) in desktop_pages(side_spec()) {
        let title = wizard.title();
        let app = laid_out_with_theme(wizard);
        let mut labels = Vec::new();
        positioned_texts(app.root(), 0.0, 0.0, &mut labels);
        let (_, rect) = labels
            .iter()
            .find(|(t, _)| *t == title)
            .unwrap_or_else(|| panic!("{name}: no title {title:?}: {labels:?}"));
        let top = WINDOW.height - (rect.y + rect.height);
        assert!(
            (rect.x - 228.0).abs() <= 1.0,
            "{name}: title at x {}",
            rect.x
        );
        assert!(
            (top - 28.0).abs() <= 4.0,
            "{name}: title {top} from the top"
        );
        let mut all = Vec::new();
        buttons(app.root(), 0.0, 0.0, &mut all);
        assert!(!all.is_empty(), "{name}");
        let right = all.iter().map(|(_, b)| b.x + b.width).fold(0.0, f64::max);
        assert!(
            (right - (WINDOW.width - 20.0)).abs() <= 1.0,
            "{name}: {right}"
        );
        for (label, b) in &all {
            assert_eq!(b.height, 36.0, "{name}: {label}");
            assert!((b.y - 12.0).abs() <= 1.0, "{name}: {label} at {}", b.y);
        }
        for (text, rect) in &labels {
            let wordmark = text == "SampleDraw" && rect.x < 200.0;
            assert!(
                wordmark || rect.x >= 228.0 - 0.5 || rect.y < 60.0,
                "{name}: {text:?} not in the page's column: {rect:?}"
            );
            assert!(
                rect.x + rect.width <= WINDOW.width - 20.0 + 0.5,
                "{name}: {text:?} runs off: {rect:?}"
            );
        }
    }
}

/// What each page says with the side panel, in the design's words for a desktop app.
#[test]
fn the_side_panels_pages_say_what_the_design_says() {
    let pages = side_pages();
    let says = |name: &str, want: &[&str]| {
        let app = laid_out_with_theme(pages[name].clone());
        let mut got = Vec::new();
        texts(app.root(), &mut got);
        for text in want {
            assert!(
                got.iter().any(|t| t == text),
                "{name}: no {text:?} in {got:?}"
            );
        }
        got
    };
    says(
        "welcome",
        &[
            "SampleDraw",
            "Install SampleDraw 1.4.2",
            "SampleDraw for this PC.",
            r"Install folder: C:\Program Files\SampleDraw",
            "Install",
            "Cancel",
        ],
    );
    says(
        "upgrade",
        &[
            "Upgrade SampleDraw",
            "From 1.4.1 to 1.4.2",
            "Upgrade",
            "Save your work in SampleDraw first: if it is open, Setup closes it before it replaces \
             its files. Nothing changes until you click Upgrade.",
        ],
    );
    let working = says(
        "working",
        &[
            "Installing",
            "SampleDraw 1.4.2 for this PC.",
            "Copying files",
            "Closing SampleDraw  ·  Copying files",
            "Finish",
        ],
    );
    assert!(!working.iter().any(|t| t == "Cancel"));
    says(
        "finished",
        &[
            "SampleDraw is installed",
            "Version 1.4.2 is ready to use.",
            "Start SampleDraw now",
            "You will find SampleDraw in the Start menu, and double-clicking an .sdoc design opens \
             it.",
            r"Setup log: C:\Temp\SampleDraw-setup.log",
        ],
    );
    says(
        "uninstall",
        &[
            "Remove SampleDraw",
            "Closes SampleDraw if it is open and removes it from this PC.",
            "Uninstall",
            "Cancel",
        ],
    );
}
