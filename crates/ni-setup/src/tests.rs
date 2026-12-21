// Tests for ni-setup: the identity read from the NI_SETUP_* variables (`identity.rs`), the
// resource file the build script links in (`resources.rs`), and the desktop app's spec, window
// icon and demo pages (`lib.rs`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use ni_installer::wizard::model::Page;

use crate::identity::{from_env, numeric_version, Identity, DEFAULT_PUBLISHER};
use crate::resources::{icon_images, res_file, version_info, RT_GROUP_ICON, RT_ICON, RT_VERSION};
use crate::{demo_wizard, spec, window_icon, DEMO_PAGES, NOTO_LICENSE};

const NOTEWELL: Identity = Identity {
    name: "Notewell",
    id: "notewell",
    exe: "notewell.exe",
    publisher: "Lars Brubaker",
    version: "0.1.0",
    guid: "{6B1E5A0C-3F2D-4C8E-9A71-2D5E8F4B0C13}",
    start_menu_direct: false,
};

/// A PNG of `size` square pixels, every one `rgba`.
fn png(size: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, size, size);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&rgba.repeat((size * size) as usize))
        .unwrap();
    writer.finish().unwrap();
    out
}

/// A 32-bit icon DIB of `size` pixels whose bottom row is `bottom` (BGRA) and the rest `rest`,
/// with its 1-bit mask after.
fn dib(size: u32, bottom: [u8; 4], rest: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::new();
    for value in [40u32, size, size * 2] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    out.extend_from_slice(&bottom.repeat(size as usize));
    out.extend_from_slice(&rest.repeat((size * (size - 1)) as usize));
    out.extend_from_slice(&vec![0; (size.div_ceil(32) * 4 * size) as usize]);
    out
}

/// An `.ico` of `images`: (size in pixels, bit count, bytes).
fn ico(images: &[(u32, u16, Vec<u8>)]) -> Vec<u8> {
    let mut out = vec![0, 0, 1, 0];
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len();
    for (size, bits, data) in images {
        let byte = if *size >= 256 { 0 } else { *size as u8 };
        out.extend_from_slice(&[byte, byte, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += data.len();
    }
    for (_, _, data) in images {
        out.extend_from_slice(data);
    }
    out
}

fn sample_ico() -> Vec<u8> {
    ico(&[
        (16, 32, dib(16, [0, 0, 255, 255], [0, 255, 0, 255])),
        (32, 32, png(32, [10, 20, 30, 255])),
        (256, 32, png(256, [1, 2, 3, 255])),
    ])
}

/// The variables a release sets, the icon an `.ico` in a scratch folder.
fn vars(icon: &std::path::Path) -> HashMap<&'static str, String> {
    HashMap::from([
        ("NI_SETUP_NAME", "Notewell".to_owned()),
        ("NI_SETUP_ID", "notewell".to_owned()),
        ("NI_SETUP_EXE", "notewell.exe".to_owned()),
        ("NI_SETUP_VERSION", "0.1.0".to_owned()),
        (
            "NI_SETUP_GUID",
            "6B1E5A0C-3F2D-4C8E-9A71-2D5E8F4B0C13".to_owned(),
        ),
        ("NI_SETUP_ICON", icon.display().to_string()),
    ])
}

fn scratch_icon() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let icon = dir.path().join("notewell.ico");
    std::fs::write(&icon, sample_ico()).unwrap();
    (dir, icon)
}

/// The variables a release sets make the identity, the publisher defaulting and the GUID braced.
#[test]
fn the_identity_comes_from_the_variables() {
    let (_dir, icon) = scratch_icon();
    let given = vars(&icon);
    let (identity, read_icon) = from_env(|name| given.get(name).cloned()).unwrap();
    assert_eq!(
        identity,
        Identity {
            name: "Notewell".to_owned(),
            id: "notewell".to_owned(),
            exe: "notewell.exe".to_owned(),
            publisher: DEFAULT_PUBLISHER.to_owned(),
            version: "0.1.0".to_owned(),
            guid: "{6B1E5A0C-3F2D-4C8E-9A71-2D5E8F4B0C13}".to_owned(),
            start_menu_direct: false,
        }
    );
    assert_eq!(read_icon, icon);
    assert_eq!(
        identity.to_rust(),
        "Identity { name: \"Notewell\", id: \"notewell\", exe: \"notewell.exe\", publisher: \
         \"Lars Brubaker\", version: \"0.1.0\", guid: \"{6B1E5A0C-3F2D-4C8E-9A71-2D5E8F4B0C13}\", \
         start_menu_direct: false }"
    );

    let mut given = vars(&icon);
    given.insert("NI_SETUP_PUBLISHER", "Example Co".to_owned());
    given.insert(
        "NI_SETUP_GUID",
        "{6b1e5a0c-3f2d-4c8e-9a71-2d5e8f4b0c13}".to_owned(),
    );
    let (identity, _) = from_env(|name| given.get(name).cloned()).unwrap();
    assert_eq!(identity.publisher, "Example Co");
    assert_eq!(identity.guid, "{6b1e5a0c-3f2d-4c8e-9a71-2d5e8f4b0c13}");
}

/// An app may ask to be in the Start menu by itself; anything but the two layouts fails the build.
#[test]
fn the_start_menu_layout_is_the_apps_choice() {
    let (_dir, icon) = scratch_icon();
    let mut given = vars(&icon);
    for (layout, direct) in [("folder", false), ("direct", true)] {
        given.insert("NI_SETUP_START_MENU", layout.to_owned());
        let (identity, _) = from_env(|name| given.get(name).cloned()).unwrap();
        assert_eq!(identity.start_menu_direct, direct, "{layout}");
        let compiled_in = format!("start_menu_direct: {direct} ");
        assert!(identity.to_rust().contains(&compiled_in));
    }
    given.insert("NI_SETUP_START_MENU", "Desktop".to_owned());
    let problem = from_env(|name| given.get(name).cloned()).unwrap_err();
    assert!(problem.contains("NI_SETUP_START_MENU"), "{problem}");

    let direct = Identity {
        start_menu_direct: true,
        ..NOTEWELL
    };
    assert!(spec(&direct, &sample_ico()).extras.start_menu_direct);
    assert!(!spec(&NOTEWELL, &sample_ico()).extras.start_menu_direct);
}

/// A build with variables missing or wrong fails, naming every one of them.
#[test]
fn every_missing_or_wrong_variable_is_named() {
    let problem = from_env(|_| None).unwrap_err();
    for (name, _) in crate::identity::VARS {
        let expected = !matches!(name, "NI_SETUP_PUBLISHER" | "NI_SETUP_START_MENU");
        assert_eq!(problem.contains(name), expected, "{name}: {problem}");
    }

    let (_dir, icon) = scratch_icon();
    let mut given = vars(&icon);
    given.insert("NI_SETUP_NAME", r"Note\well".to_owned());
    given.insert("NI_SETUP_ID", "NoteWell".to_owned());
    given.insert("NI_SETUP_EXE", "bin/notewell.exe".to_owned());
    given.insert("NI_SETUP_VERSION", "1.x".to_owned());
    given.insert("NI_SETUP_GUID", "{not-a-guid}".to_owned());
    given.insert("NI_SETUP_ICON", "notewell.ico".to_owned());
    let problem = from_env(|name| given.get(name).cloned()).unwrap_err();
    for name in [
        "NI_SETUP_NAME",
        "NI_SETUP_ID",
        "NI_SETUP_EXE",
        "NI_SETUP_VERSION",
        "NI_SETUP_GUID",
        "NI_SETUP_ICON",
    ] {
        assert!(problem.contains(name), "{name}: {problem}");
    }
    assert!(!problem.contains("NI_SETUP_PUBLISHER"), "{problem}");

    given = vars(&icon);
    given.insert(
        "NI_SETUP_ICON",
        icon.with_extension("png").display().to_string(),
    );
    assert!(from_env(|name| given.get(name).cloned())
        .unwrap_err()
        .contains("NI_SETUP_ICON"));
}

#[test]
fn a_version_is_up_to_four_numbers_and_a_suffix() {
    assert_eq!(numeric_version("0.1.0"), Some([0, 1, 0, 0]));
    assert_eq!(numeric_version("2"), Some([2, 0, 0, 0]));
    assert_eq!(numeric_version("1.2.3.4"), Some([1, 2, 3, 4]));
    assert_eq!(numeric_version("1.2.3-beta.1"), Some([1, 2, 3, 0]));
    assert_eq!(numeric_version("1.2.3+build.7"), Some([1, 2, 3, 0]));
    for bad in [
        "",
        "1.2.3.4.5",
        "1..2",
        "v1.2",
        "1.2-",
        "65536.0",
        "1.2-be ta",
    ] {
        assert_eq!(numeric_version(bad), None, "{bad:?}");
    }
}

/// A desktop app under Program Files\<name>, with no logon task, no data folder, the family's
/// magic, and the app's icon on the wizard's window.
#[test]
fn the_spec_is_a_desktop_app_under_program_files() {
    let spec = spec(&NOTEWELL, &sample_ico());
    assert_eq!(spec.app_name, "Notewell");
    assert_eq!(spec.app_exe, "notewell.exe");
    assert_eq!(spec.version, "0.1.0");
    assert_eq!(spec.uninstall_guid, NOTEWELL.guid);
    assert_eq!(spec.payload_magic, ni_payload::RUST_APPS_MAGIC);
    assert!(spec.default_dir().ends_with("Notewell"));
    assert_eq!(spec.account_key, r"SOFTWARE\Lars Brubaker\Notewell");
    assert_eq!(spec.task_name, "Lars Brubaker Notewell");
    assert_eq!(
        spec.installed_files(),
        ["notewell.exe", NOTO_LICENSE, "uninstall.exe"]
    );
    assert!(spec.data_dir.is_none());
    assert!(spec.extras.no_logon_task);
    assert_eq!(spec.extras.problem(), None);
    assert!(
        spec.extras.entry_icon.is_none(),
        "the uninstaller's icon, which is the app's"
    );
    assert_eq!(spec.the_app(), "Notewell");
    assert_eq!(spec.publisher_and_name(), "Lars Brubaker Notewell");
    let icon = spec.extras.window_icon.as_ref().unwrap();
    assert_eq!((icon.width, icon.height), (32, 32));
}

/// The pages read as a desktop app's, with no sentence left dangling.
#[test]
fn the_welcome_and_finish_pages_read_whole() {
    let spec = Arc::new(spec(&NOTEWELL, &sample_ico()));
    let welcome = demo_wizard(Arc::clone(&spec), "welcome").unwrap();
    assert_eq!(welcome.title(), "Install Notewell 0.1.0");
    assert_eq!(
        welcome.intro(),
        "Installs Notewell 0.1.0 for everyone who uses this PC."
    );
    assert!(welcome.settings_note().contains("Start menu"));
    let finished = demo_wizard(Arc::clone(&spec), "finished").unwrap();
    assert_eq!(finished.title(), "Notewell is installed");
    assert_eq!(
        spec.extras.finish_note,
        Some("You will find Notewell in the Start menu and on the desktop.")
    );
}

#[test]
fn each_demo_page_is_the_page_it_names() {
    let spec = Arc::new(spec(&NOTEWELL, &sample_ico()));
    let pages: Vec<(Page, bool, Option<String>)> = DEMO_PAGES
        .iter()
        .map(|page| {
            let wizard = demo_wizard(Arc::clone(&spec), page).unwrap();
            (wizard.page, wizard.uninstalling, wizard.previous_version)
        })
        .collect();
    assert_eq!(
        pages,
        [
            (Page::Welcome, false, None),
            (Page::Welcome, false, Some("0.0.9".to_owned())),
            (Page::Working, false, None),
            (Page::Finished, false, None),
            (Page::ConfirmUninstall, true, Some("0.1.0".to_owned())),
        ]
    );
    assert!(
        demo_wizard(Arc::clone(&spec), "Finished").is_ok(),
        "any case"
    );
    let problem = demo_wizard(spec, "nope").unwrap_err();
    assert!(problem.contains("welcome, upgrade"), "{problem}");
}

/// The window takes the largest image of 64 pixels or less: a PNG decoded, or a 32-bit DIB
/// turned right way up and into RGBA.
#[test]
fn the_window_icon_is_the_largest_small_image() {
    let icon = window_icon(&sample_ico()).unwrap();
    assert_eq!((icon.width, icon.height), (32, 32));
    assert_eq!(&icon.rgba[..4], &[10, 20, 30, 255]);

    // BGRA red along the bottom row, green above: the first RGBA row is the top, green.
    let only_dib = ico(&[(16, 32, dib(16, [0, 0, 255, 255], [0, 255, 0, 128]))]);
    let icon = window_icon(&only_dib).unwrap();
    assert_eq!((icon.width, icon.height), (16, 16));
    assert_eq!(icon.rgba.len(), 16 * 16 * 4);
    assert_eq!(&icon.rgba[..4], &[0, 255, 0, 128]);
    assert_eq!(&icon.rgba[icon.rgba.len() - 4..], &[255, 0, 0, 255]);

    assert!(window_icon(&ico(&[(256, 32, png(256, [0; 4]))])).is_none());
    assert!(window_icon(b"not an icon").is_none());
}

#[test]
fn an_icon_file_is_read_image_by_image() {
    let file = sample_ico();
    let images = icon_images(&file).unwrap();
    let sizes: Vec<(u32, bool)> = images.iter().map(|i| (i.width, i.is_png())).collect();
    assert_eq!(sizes, [(16, false), (32, true), (256, true)]);
    assert!(icon_images(&file[..30]).unwrap_err().contains("cut short"));
    assert!(icon_images(&[0, 0, 1, 0, 0, 0])
        .unwrap_err()
        .contains("no images"));
    assert!(icon_images(b"MZ").is_err());
}

/// One resource of a `.res` file, as the linker reads it.
#[derive(Debug)]
struct Resource {
    kind: u16,
    name: u16,
    language: u16,
    data: Vec<u8>,
}

/// The resources of a `.res` file with ordinal types and names, checking each starts on a
/// 4-byte boundary.
fn read_res(bytes: &[u8]) -> Vec<Resource> {
    let u16_at = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let mut at = 0;
    let mut out = Vec::new();
    while at < bytes.len() {
        assert_eq!(at % 4, 0);
        let size = u32_at(at) as usize;
        let header = u32_at(at + 4) as usize;
        assert_eq!(header, 32);
        assert_eq!((u16_at(at + 8), u16_at(at + 12)), (0xFFFF, 0xFFFF));
        out.push(Resource {
            kind: u16_at(at + 10),
            name: u16_at(at + 14),
            language: u16_at(at + 22),
            data: bytes[at + header..at + header + size].to_vec(),
        });
        at += (header + size).div_ceil(4) * 4;
    }
    assert_eq!(at, bytes.len());
    out
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// The `.res` holds the empty marker, each image, the icon's directory naming them, and the
/// version resource.
#[test]
fn the_resource_file_holds_the_icon_and_the_version() {
    let file = sample_ico();
    let strings = [("ProductName", "Notewell"), ("FileVersion", "0.1.0")];
    let res = res_file(&file, [0, 1, 0, 0], &strings).unwrap();
    let resources = read_res(&res);
    let kinds: Vec<(u16, u16)> = resources.iter().map(|r| (r.kind, r.name)).collect();
    assert_eq!(
        kinds,
        [
            (0, 0),
            (RT_ICON, 1),
            (RT_ICON, 2),
            (RT_ICON, 3),
            (RT_GROUP_ICON, 1),
            (RT_VERSION, 1)
        ]
    );
    assert!(resources[0].data.is_empty());
    let images = icon_images(&file).unwrap();
    for (resource, image) in resources[1..4].iter().zip(&images) {
        assert_eq!(resource.data, image.data);
        assert_eq!(resource.language, 0x0409);
    }

    // GRPICONDIR: reserved, type 1, count, then 14 bytes an image ending in its resource id.
    let group = &resources[4].data;
    assert_eq!(&group[..6], &[0, 0, 1, 0, 3, 0]);
    assert_eq!(group.len(), 6 + 14 * 3);
    let entry = |i: usize| &group[6 + 14 * i..6 + 14 * (i + 1)];
    assert_eq!(entry(0)[0], 16);
    assert_eq!(entry(2)[0], 0, "256 pixels is written as 0");
    assert_eq!(&entry(1)[12..], &2u16.to_le_bytes());
    assert_eq!(
        u32::from_le_bytes(entry(1)[8..12].try_into().unwrap()) as usize,
        images[1].data.len()
    );

    let version = &resources[5].data;
    assert_eq!(version, &version_info([0, 1, 0, 0], &strings));
    assert!(icon_images(b"no").is_err() && res_file(b"no", [0; 4], &strings).is_err());
}

/// VS_VERSIONINFO: its length, the fixed block after the key, the numbers in it, the strings in
/// UTF-16 under the US English Unicode table, and the translation.
#[test]
fn the_version_resource_carries_the_numbers_and_strings() {
    let info = version_info([1, 2, 3, 4], &[("ProductName", "Notewell")]);
    let u16_at = |at: usize| u16::from_le_bytes([info[at], info[at + 1]]);
    let u32_at = |at: usize| u32::from_le_bytes(info[at..at + 4].try_into().unwrap());
    assert_eq!(usize::from(u16_at(0)), info.len());
    assert_eq!(u16_at(2), 52, "sizeof(VS_FIXEDFILEINFO)");
    assert_eq!(u16_at(4), 0, "binary");
    assert_eq!(&info[6..6 + 32], utf16("VS_VERSION_INFO\0").as_slice());
    // 6 + 32 = 38, padded to 40.
    let fixed = 40;
    assert_eq!(u32_at(fixed), 0xFEEF_04BD);
    assert_eq!(u32_at(fixed + 8), (1 << 16) | 2);
    assert_eq!(u32_at(fixed + 12), (3 << 16) | 4);
    assert_eq!(u32_at(fixed + 16), (1 << 16) | 2, "product version too");

    let find = |needle: &[u8]| info.windows(needle.len()).position(|w| w == needle);
    let table = find(&utf16("040904B0")).expect("the string table");
    let key = find(&utf16("ProductName")).expect("the key");
    let value = find(&utf16("Notewell\0")).expect("the value");
    assert!(table < key && key < value);
    assert_eq!(value % 4, 0, "a value starts on a 4-byte boundary");
    // The string's own node: its length covers its key and value; its value length counts
    // UTF-16 units with the zero.
    let node = key - 6;
    assert_eq!(u16_at(node + 2), 9);
    assert_eq!(u16_at(node + 4), 1, "text");
    assert_eq!(usize::from(u16_at(node)), value + 18 - node);
    let translation = find(&utf16("Translation")).expect("the translation");
    assert_eq!(&info[info.len() - 4..], &[0x09, 0x04, 0xB0, 0x04]);
    assert!(translation > value);
}
