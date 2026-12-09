// The engine's own look, pinned pixel for pixel: every page of the sample product (a program that
// runs all day), rendered off screen and hashed. An optional capability (the side panel) must
// leave these exactly as they were. A new agg-gui (or font) moves every hash at once: check the
// pages by eye (`wizard::demo` with a screenshot), then take the new hashes from the failure.

use super::tests::{laid_out_with_theme, pages};
use super::*;
use sha2::{Digest, Sha256};

/// The window's pixels for `wizard`, as the window paints them with the theme it sets.
pub(super) fn render(wizard: Wizard) -> agg_gui::Framebuffer {
    let mut app = laid_out_with_theme(wizard);
    let mut fb = agg_gui::Framebuffer::new(WINDOW.width as u32, WINDOW.height as u32);
    // Twice: the first paint fills the labels' caches.
    for _ in 0..2 {
        let mut ctx = agg_gui::GfxCtx::new(&mut fb);
        app.paint(&mut ctx);
    }
    fb
}

fn hash(wizard: Wizard) -> String {
    let fb = render(wizard);
    format!("{:x}", Sha256::digest(fb.pixels()))[..16].to_owned()
}

#[test]
fn the_engines_own_look_is_unchanged() {
    let data = tempfile::tempdir().unwrap();
    let mut got = Vec::new();
    for (name, wizard) in pages(data.path()) {
        got.push((name.to_owned(), hash(wizard)));
    }
    let expected: &[(&str, &str)] = &[
        ("welcome", "6619c720983738d3"),
        ("welcome, settings file broken", "7f6b14760ba932da"),
        ("cancel question", "376b3e2e37c37a55"),
        ("working", "07cb17d4b950d5fb"),
        ("finished", "e8a38bd26e6090e5"),
        ("finished with problems", "5376a3c4d10ea1fc"),
        ("uninstall", "d7568fea6732997d"),
        ("uninstalled", "cb339b4b9291282d"),
    ];
    let got_ref: Vec<(&str, &str)> = got.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    assert_eq!(got_ref, expected, "{got:#?}");
}
