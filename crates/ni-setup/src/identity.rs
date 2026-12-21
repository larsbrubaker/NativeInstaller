//! An app's identity as its setup stub carries it: the name, id, exe, publisher, version and
//! uninstall GUID, read at build time from the `NI_SETUP_*` environment variables
//! ([`from_env`]) and checked there, so a release with a value missing or wrong fails to build
//! rather than installing under the wrong name.
//!
//! Plain `std` only: `build.rs` includes this file (`#[path]`) to read and check the variables
//! and write the checked values out as Rust ([`Identity::to_rust`]), which the stub binary
//! compiles in; the library uses the same type to build the spec, and tests it.

use std::path::PathBuf;

/// The environment variables `build.rs` reads, with what each one holds.
pub const VARS: [(&str, &str); 8] = [
    ("NI_SETUP_NAME", "the app's display name (Notewell)"),
    (
        "NI_SETUP_ID",
        "its id, lower case, for file and folder names (notewell)",
    ),
    ("NI_SETUP_EXE", "the app exe's file name (notewell.exe)"),
    (
        "NI_SETUP_PUBLISHER",
        "the publisher (optional; Lars Brubaker by default)",
    ),
    ("NI_SETUP_VERSION", "the app's version (0.1.0)"),
    (
        "NI_SETUP_GUID",
        "the app's own uninstall GUID, made once and never changed",
    ),
    ("NI_SETUP_ICON", "the absolute path of the app's .ico"),
    (
        "NI_SETUP_START_MENU",
        "the Start menu's layout (optional): folder, the default, for a folder with the app and \
         its uninstaller, or direct for the app by itself",
    ),
];

/// The publisher when `NI_SETUP_PUBLISHER` is not set.
pub const DEFAULT_PUBLISHER: &str = "Lars Brubaker";

/// Who the app is. `S` is `String` in `build.rs` and `&'static str` in the stub, which compiles
/// the checked values in as a constant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity<S = &'static str> {
    /// As Windows and the user see it: the wizard, the Start menu, Apps & Features, and the
    /// install folder under Program Files. `Notewell`.
    pub name: S,
    /// Lower case, for file names: `notewell`.
    pub id: S,
    /// The app exe the payload installs and the shortcuts start: `notewell.exe`.
    pub exe: S,
    pub publisher: S,
    /// The version being installed: `0.1.0`.
    pub version: S,
    /// The Apps & Features key, braces included: `{...}`.
    pub guid: S,
    /// The app is in the Start menu by itself, not in a folder with its uninstaller.
    pub start_menu_direct: bool,
}

/// The identity and the icon's path from the variables `get` returns (`std::env::var` in
/// `build.rs`), or why not: every missing or wrong one, each on its own line.
pub fn from_env(
    get: impl Fn(&str) -> Option<String>,
) -> Result<(Identity<String>, PathBuf), String> {
    let mut problems = Vec::new();
    let mut value = |name: &str| -> String {
        match get(name)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
        {
            Some(v) => v,
            None if name == "NI_SETUP_PUBLISHER" => DEFAULT_PUBLISHER.to_owned(),
            None if name == "NI_SETUP_START_MENU" => "folder".to_owned(),
            None => {
                let what = VARS.iter().find(|(n, _)| *n == name).map_or("", |(_, w)| w);
                problems.push(format!("{name} is not set: it is {what}"));
                String::new()
            }
        }
    };
    let name = value("NI_SETUP_NAME");
    let id = value("NI_SETUP_ID");
    let exe = value("NI_SETUP_EXE");
    let publisher = value("NI_SETUP_PUBLISHER");
    let version = value("NI_SETUP_VERSION");
    let guid = value("NI_SETUP_GUID");
    let icon = value("NI_SETUP_ICON");
    let start_menu = value("NI_SETUP_START_MENU");

    let mut check = |set: &str, ok: bool, why: &str| {
        if !set.is_empty() && !ok {
            problems.push(why.to_owned());
        }
    };
    check(
        &name,
        is_plain_name(&name),
        &format!("NI_SETUP_NAME {name:?} must be a plain name: no \\ / : * ? \" < > | and no spaces at its ends"),
    );
    check(
        &id,
        is_id(&id),
        &format!("NI_SETUP_ID {id:?} must be lower-case letters, digits, - and _, starting with a letter or digit"),
    );
    check(
        &exe,
        is_plain_name(&exe) && exe.to_ascii_lowercase().ends_with(".exe") && exe.len() > 4,
        &format!("NI_SETUP_EXE {exe:?} must be a file name ending in .exe, with no folder"),
    );
    check(
        &publisher,
        is_plain_name(&publisher),
        &format!("NI_SETUP_PUBLISHER {publisher:?} must be a plain name: no \\ / : * ? \" < > |"),
    );
    check(
        &version,
        numeric_version(&version).is_some(),
        &format!("NI_SETUP_VERSION {version:?} must be up to four numbers of at most 65535 joined by dots, maybe followed by -pre or +build"),
    );
    let braced = braced_guid(&guid);
    check(
        &guid,
        braced.is_some(),
        &format!("NI_SETUP_GUID {guid:?} must be a GUID: 8-4-4-4-12 hex digits, in braces or not"),
    );
    check(
        &start_menu,
        matches!(start_menu.as_str(), "folder" | "direct"),
        &format!("NI_SETUP_START_MENU {start_menu:?} must be folder or direct"),
    );
    let icon = PathBuf::from(icon);
    check(
        &icon.to_string_lossy(),
        icon.is_absolute()
            && icon
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("ico"))
            && icon.is_file(),
        &format!(
            "NI_SETUP_ICON {} must be the absolute path of an .ico file that exists",
            icon.display()
        ),
    );
    if !problems.is_empty() {
        return Err(format!(
            "ni-setup builds an app's setup stub from the NI_SETUP_* environment variables:\n  {}",
            problems.join("\n  ")
        ));
    }
    let identity = Identity {
        name,
        id,
        exe,
        publisher,
        version,
        guid: braced.unwrap_or_default(),
        start_menu_direct: start_menu == "direct",
    };
    Ok((identity, icon))
}

impl Identity<String> {
    /// The identity as a Rust struct expression (`Identity { name: "Notewell", ... }`), for the
    /// stub to compile in. Each value is written as an escaped string literal.
    pub fn to_rust(&self) -> String {
        format!(
            "Identity {{ name: {:?}, id: {:?}, exe: {:?}, publisher: {:?}, version: {:?}, guid: {:?}, start_menu_direct: {:?} }}",
            self.name, self.id, self.exe, self.publisher, self.version, self.guid, self.start_menu_direct
        )
    }
}

/// `version`'s first four numbers, zeros after the last given (`0.1.0` is `[0, 1, 0, 0]`), for
/// the version resource; a `-pre` or `+build` suffix is left out of them. `None` for anything
/// else.
pub fn numeric_version(version: &str) -> Option<[u16; 4]> {
    let end = version.find(['-', '+']).unwrap_or(version.len());
    let (numbers, suffix) = version.split_at(end);
    let suffix_ok = suffix
        .chars()
        .skip(1)
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
        && suffix.len() != 1;
    if !suffix_ok || numbers.is_empty() {
        return None;
    }
    let mut out = [0u16; 4];
    for (i, part) in numbers.split('.').enumerate() {
        if i >= 4 || part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        out[i] = part.parse().ok()?;
    }
    Some(out)
}

/// `{8-4-4-4-12}` from a GUID with or without its braces, as given otherwise.
fn braced_guid(guid: &str) -> Option<String> {
    let bare = guid
        .strip_prefix('{')
        .and_then(|g| g.strip_suffix('}'))
        .unwrap_or(guid);
    let groups: Vec<&str> = bare.split('-').collect();
    let lengths = [8, 4, 4, 4, 12];
    let ok = groups.len() == 5
        && groups
            .iter()
            .zip(lengths)
            .all(|(g, n)| g.len() == n && g.bytes().all(|b| b.is_ascii_hexdigit()));
    ok.then(|| format!("{{{bare}}}"))
}

/// Fit for a folder, a shortcut's file name and a registry key's part.
fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && !name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
        && !name.chars().any(char::is_control)
        && !matches!(name, "." | "..")
}

fn is_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}
