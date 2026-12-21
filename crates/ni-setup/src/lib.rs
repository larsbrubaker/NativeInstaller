//! ni-setup: the one setup stub every desktop app of the rust-apps family ships, built once per
//! app with that app's identity ([`Identity`], from the `NI_SETUP_*` environment variables at
//! build time, see `build.rs`). `ni-pack` appends the app's files to it.
//!
//! - [`spec`]: the engine's [`InstallerSpec`] for a desktop app: installed under
//!   `Program Files\<name>`, no logon task (the finish page offers to start it, unelevated), Start
//!   menu and desktop shortcuts, an Apps & Features entry with the app's icon, no data folder,
//!   and the family's payload magic ([`ni_payload::RUST_APPS_MAGIC`]).
//! - [`window_icon`]: the wizard window's icon, from the app's `.ico`.
//! - [`main`]: the stub's command line: the engine's, or `/DEMO=<page>` (with
//!   `/SCREENSHOT=<png>`) to show one wizard page with nothing behind it.
//!
//! The binary (`src/main.rs`) is a few lines around [`main`]; everything here is tested.

pub mod identity;
pub mod resources;

use std::sync::Arc;

use ni_installer::args::Args;
use ni_installer::extras::Picture;
use ni_installer::log::Log;
use ni_installer::wizard::model::{Outcome, Wizard};
use ni_installer::{Extras, InstallerSpec, Welcome, WindowIcon, Wording};

pub use identity::Identity;

/// The font license every payload carries (README, "Ship the font's license"); `ni-pack` adds it.
pub const NOTO_LICENSE: &str = "Noto-LICENSE-OFL.txt";

/// The pages `/DEMO=` shows.
pub const DEMO_PAGES: [&str; 5] = ["welcome", "upgrade", "working", "finished", "uninstall"];

/// The wizard window's icon is the `.ico`'s largest image of at most this many pixels: Windows
/// draws the title bar's at 16 to 32 and the taskbar's at 32 to 48, scaled for the display.
const WINDOW_ICON_MAX: u32 = 64;

/// A `String` made `'static` for the spec's names. A stub builds one spec per run.
fn leak(text: String) -> &'static str {
    text.leak()
}

/// The engine's spec for the app `identity` names, whose `.ico` is `ico`.
pub fn spec(identity: &Identity, ico: &[u8]) -> InstallerSpec {
    let Identity {
        name,
        exe,
        publisher,
        version,
        guid,
        start_menu_direct,
        ..
    } = *identity;
    let installed_files: &'static [&'static str] = Box::leak(Box::new([exe, NOTO_LICENSE]));
    InstallerSpec {
        app_name: name,
        publisher,
        version,
        app_exe: exe,
        uninstall_guid: guid,
        install_dir: name,
        // No data folder and no logon task, so no account is recorded here; the key is still
        // the product's own, removed on uninstall.
        account_key: leak(format!(r"SOFTWARE\{publisher}\{name}")),
        account_value: "AppAccountSid",
        // There is no logon task; an install removes one of this name that something left.
        task_name: leak(format!("{publisher} {name}")),
        payload_magic: ni_payload::RUST_APPS_MAGIC,
        data_dir: None,
        installed_files,
        wording: Wording {
            noun: name,
            data_dir_keeps: "its settings",
            uninstall_keeps: leak(format!(
                "Files you made with {name} stay where you saved them."
            )),
        },
        welcome: Welcome {
            target: "for everyone who uses this PC".into(),
            note: format!(
                "Setup adds {name} to the Start menu, the desktop and Apps & Features, where you \
                 can remove it again."
            ),
            note_is_problem: false,
        },
        post_install: Box::new(|_, _| true),
        pre_uninstall: None,
        extras: Extras {
            no_logon_task: true,
            start_menu_direct,
            window_icon: window_icon(ico),
            finish_note: Some(leak(format!(
                "You will find {name} in the Start menu and on the desktop."
            ))),
            ..Extras::default()
        },
    }
}

/// The wizard window's icon: the `.ico`'s largest image of at most 64 pixels, a 32-bit DIB or a
/// PNG. `None` (the window's default icon) when it has no such image.
pub fn window_icon(ico: &[u8]) -> Option<WindowIcon> {
    let images = resources::icon_images(ico).ok()?;
    let image = images
        .iter()
        .filter(|image| image.width <= WINDOW_ICON_MAX && (image.is_png() || image.bit_count == 32))
        .max_by_key(|image| image.width)?;
    if image.is_png() {
        let picture = Picture::from_png(image.data).ok()?;
        return Some(WindowIcon {
            rgba: picture.rgba.to_vec(),
            width: picture.width,
            height: picture.height,
        });
    }
    dib_rgba(image.data)
}

/// A 32-bit icon DIB: a BITMAPINFOHEADER whose height counts the colour rows and the mask's,
/// then BGRA rows from the bottom up (then the 1-bit mask, which the alpha makes redundant).
fn dib_rgba(dib: &[u8]) -> Option<WindowIcon> {
    let u32_at = |at: usize| {
        dib.get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let bits = dib.get(14..16).map(|b| u16::from_le_bytes([b[0], b[1]]))?;
    if u32_at(0)? != 40 || bits != 32 {
        return None;
    }
    let width = u32_at(4)?;
    let height = u32_at(8)? / 2;
    let row = width as usize * 4;
    let pixels = dib.get(40..40 + row * height as usize)?;
    let mut rgba = Vec::with_capacity(pixels.len());
    for line in pixels.chunks_exact(row.max(1)).rev() {
        for [b, g, r, a] in line.as_chunks::<4>().0 {
            rgba.extend_from_slice(&[*r, *g, *b, *a]);
        }
    }
    Some(WindowIcon {
        rgba,
        width,
        height,
    })
}

/// The wizard on `page` (one of [`DEMO_PAGES`]) with made-up progress: the app's
/// version, a version before it for the upgrade page, the default install folder.
pub fn demo_wizard(spec: Arc<InstallerSpec>, page: &str) -> Result<Wizard, String> {
    let dir = spec.default_dir();
    let log = std::env::temp_dir()
        .join(format!("{}-setup.log", spec.log_name()))
        .display()
        .to_string();
    let version = spec.version;
    let welcome = Wizard::install(
        Arc::clone(&spec),
        version,
        None,
        dir.clone(),
        None,
        log.clone(),
    );
    let wizard = match page.to_ascii_lowercase().as_str() {
        "welcome" => welcome,
        "upgrade" => {
            let mut wizard = welcome;
            wizard.previous_version = Some("0.0.9".into());
            wizard
        }
        "working" | "finished" => {
            let mut wizard = welcome;
            wizard.next(|| None);
            wizard.on_progress(0.15, &format!("Closing {}", spec.app_name));
            wizard.on_progress(0.58, "Copying files");
            if page.eq_ignore_ascii_case("finished") {
                wizard.on_finished(Outcome::Done);
            }
            wizard
        }
        "uninstall" => Wizard::uninstall(Arc::clone(&spec), Some(version.into()), dir, log),
        _ => {
            return Err(format!(
                "/DEMO= takes one of: {}. It shows that page with nothing behind it.",
                DEMO_PAGES.join(", ")
            ))
        }
    };
    Ok(wizard)
}

/// The stub's run: `args` (the command line after the program) go to the engine, except
/// `/DEMO=<page>`, which shows that page (with `/SCREENSHOT=<png>`, saves it and closes). The
/// exit code.
pub fn main(identity: &Identity, ico: &[u8], args: impl IntoIterator<Item = String>) -> u8 {
    let mut args = Args::parse(args);
    args.claim(&["DEMO", "SCREENSHOT"]);
    let spec = spec(identity, ico);
    let Some(page) = args.switches.get("DEMO").map(str::to_owned) else {
        return ni_installer::run(spec, args);
    };
    let spec = Arc::new(spec);
    let screenshot = args.switches.path("SCREENSHOT");
    match demo_wizard(Arc::clone(&spec), &page) {
        Ok(wizard) => {
            let log = Arc::new(Log::open(args.log.clone(), spec.log_name(), "demo"));
            ni_installer::wizard::demo(wizard, log, screenshot)
        }
        Err(problem) => {
            ni_installer::system::message(&format!("{} Setup", spec.app_name), &problem, true);
            ni_installer::COULD_NOT_START
        }
    }
}

#[cfg(test)]
mod tests;
