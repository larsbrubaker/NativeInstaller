//! The stub's Windows resources, written in plain Rust as a compiled resource file (`.res`) that
//! the MSVC linker takes as an input like an object file: the app's icon (`RT_ICON` images and
//! the `RT_GROUP_ICON` directory Explorer, the taskbar and Apps & Features show) and its version
//! information (`RT_VERSION`, Properties > Details). No resource compiler (rc.exe) runs and
//! nothing is compiled from C.
//!
//! Plain `std` only: `build.rs` includes this file (`#[path]`) to write the `.res`; the library
//! reads icons with [`icon_images`] for the wizard window's icon, and tests the format.
//!
//! A `.res` file is a run of resources, each a header (its data size, header size, type, name,
//! memory flags and language) and its data, both padded to 4 bytes, after one empty header that
//! marks the file as 32-bit.

/// `RT_ICON`: one image of the icon.
pub const RT_ICON: u16 = 3;
/// `RT_GROUP_ICON`: the icon's directory of images.
pub const RT_GROUP_ICON: u16 = 14;
/// `RT_VERSION`: `VS_VERSIONINFO`.
pub const RT_VERSION: u16 = 16;
/// US English, the language every resource is written in.
pub const LANGUAGE: u16 = 0x0409;
/// The version strings' code page: Unicode (UTF-16).
const CODE_PAGE: u16 = 1200;

/// One image of an `.ico` file: its directory entry's fields and its bytes (a DIB, or a PNG).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IconImage<'a> {
    /// In pixels; the file's 0 means 256.
    pub width: u32,
    pub height: u32,
    pub color_count: u8,
    pub planes: u16,
    pub bit_count: u16,
    pub data: &'a [u8],
}

impl IconImage<'_> {
    /// A PNG-compressed image (Vista's format, usual for 256 pixels) rather than a DIB.
    pub fn is_png(&self) -> bool {
        self.data.starts_with(b"\x89PNG\r\n\x1a\n")
    }
}

/// The images of an `.ico` file, in its order.
pub fn icon_images(ico: &[u8]) -> Result<Vec<IconImage<'_>>, String> {
    let u16_at = |at: usize| {
        ico.get(at..at + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    };
    let u32_at = |at: usize| {
        ico.get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    if u16_at(0) != Some(0) || u16_at(2) != Some(1) {
        return Err("it is not an .ico file (its header is not an icon's)".into());
    }
    let count = usize::from(u16_at(4).unwrap_or(0));
    if count == 0 {
        return Err("the .ico file holds no images".into());
    }
    let mut images = Vec::with_capacity(count);
    for index in 0..count {
        let entry = 6 + 16 * index;
        let cut = || format!("the .ico file is cut short in image {}", index + 1);
        let header = ico.get(entry..entry + 16).ok_or_else(cut)?;
        let size = u32_at(entry + 8).ok_or_else(cut)? as usize;
        let offset = u32_at(entry + 12).ok_or_else(cut)? as usize;
        let data = offset
            .checked_add(size)
            .and_then(|end| ico.get(offset..end))
            .ok_or_else(cut)?;
        let pixels = |byte: u8| if byte == 0 { 256 } else { u32::from(byte) };
        images.push(IconImage {
            width: pixels(header[0]),
            height: pixels(header[1]),
            color_count: header[2],
            planes: u16_at(entry + 4).ok_or_else(cut)?,
            bit_count: u16_at(entry + 6).ok_or_else(cut)?,
            data,
        });
    }
    Ok(images)
}

/// What the version resource says besides the numbers: `(key, value)` pairs such as
/// `("ProductName", "Notewell")`, shown by Explorer's Properties > Details.
pub type VersionStrings<'a> = [(&'a str, &'a str)];

/// The `.res` file: the icon from `ico` (its images as icon 1, named 1 to n) and the version
/// resource with `version` as both the file and product version and `strings`.
pub fn res_file(
    ico: &[u8],
    version: [u16; 4],
    strings: &VersionStrings,
) -> Result<Vec<u8>, String> {
    let images = icon_images(ico)?;
    let mut out = Vec::new();
    // The empty first resource that marks a 32-bit `.res`.
    resource(&mut out, 0, 0, 0, 0, &[]);
    let mut group = Vec::new();
    group.extend_from_slice(&0u16.to_le_bytes());
    group.extend_from_slice(&1u16.to_le_bytes());
    group.extend_from_slice(&(images.len() as u16).to_le_bytes());
    for (index, image) in images.iter().enumerate() {
        let id = index as u16 + 1;
        // MOVEABLE | DISCARDABLE, as rc.exe writes icons.
        resource(&mut out, RT_ICON, id, 0x1010, LANGUAGE, image.data);
        // GRPICONDIRENTRY: the .ico's entry with the image's resource id for its offset.
        let byte = |pixels: u32| if pixels >= 256 { 0 } else { pixels as u8 };
        group.extend_from_slice(&[byte(image.width), byte(image.height), image.color_count, 0]);
        group.extend_from_slice(&image.planes.to_le_bytes());
        group.extend_from_slice(&image.bit_count.to_le_bytes());
        group.extend_from_slice(&(image.data.len() as u32).to_le_bytes());
        group.extend_from_slice(&id.to_le_bytes());
    }
    // MOVEABLE | PURE | DISCARDABLE.
    resource(&mut out, RT_GROUP_ICON, 1, 0x1030, LANGUAGE, &group);
    resource(
        &mut out,
        RT_VERSION,
        1,
        0x0030,
        LANGUAGE,
        &version_info(version, strings),
    );
    Ok(out)
}

/// One resource with an ordinal type and name: its header, its data, padding to 4 bytes.
fn resource(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, language: u16, data: &[u8]) {
    // Data size, header size (32 with ordinals), type and name as 0xFFFF + ordinal, data
    // version, memory flags, language, version, characteristics.
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    for ordinal in [kind, name] {
        out.extend_from_slice(&0xFFFFu16.to_le_bytes());
        out.extend_from_slice(&ordinal.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&language.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(data);
    pad(out);
}

fn pad(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn utf16z(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// One node of `VS_VERSIONINFO`: `wLength`, `wValueLength`, `wType` (1 text, 0 binary), the key,
/// padding, the value, then the children, each starting on a 4-byte boundary. `wLength` counts
/// everything but the padding after the last child.
fn node(key: &str, value: &[u8], value_length: u16, text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0, 0];
    out.extend_from_slice(&value_length.to_le_bytes());
    out.extend_from_slice(&u16::from(text).to_le_bytes());
    out.extend_from_slice(&utf16z(key));
    pad(&mut out);
    out.extend_from_slice(value);
    for child in children {
        pad(&mut out);
        out.extend_from_slice(child);
    }
    let length = out.len() as u16;
    out[..2].copy_from_slice(&length.to_le_bytes());
    out
}

/// `VS_VERSIONINFO`: `VS_FIXEDFILEINFO` with `version`, the strings in one US English Unicode
/// table, and the translation that names that table.
pub fn version_info(version: [u16; 4], strings: &VersionStrings) -> Vec<u8> {
    let ms = (u32::from(version[0]) << 16) | u32::from(version[1]);
    let ls = (u32::from(version[2]) << 16) | u32::from(version[3]);
    let fixed: Vec<u8> = [
        0xFEEF_04BD, // signature
        0x0001_0000, // structure version
        ms,
        ls, // file version
        ms,
        ls,          // product version
        0x3F,        // file flags mask
        0,           // file flags
        0x0004_0004, // VOS_NT_WINDOWS32
        1,           // VFT_APP
        0,           // subtype
        0,
        0, // date
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect();
    let entries: Vec<Vec<u8>> = strings
        .iter()
        .map(|(key, value)| {
            // A string's wValueLength counts its UTF-16 units, the terminating zero included.
            let units = value.encode_utf16().count() as u16 + 1;
            node(key, &utf16z(value), units, true, &[])
        })
        .collect();
    let table_key = format!("{LANGUAGE:04X}{CODE_PAGE:04X}");
    let table = node(&table_key, &[], 0, true, &entries);
    let string_info = node("StringFileInfo", &[], 0, true, &[table]);
    let translation: Vec<u8> = [LANGUAGE, CODE_PAGE]
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect();
    let var = node("Translation", &translation, 4, false, &[]);
    let var_info = node("VarFileInfo", &[], 0, true, &[var]);
    node(
        "VS_VERSION_INFO",
        &fixed,
        fixed.len() as u16,
        false,
        &[string_info, var_info],
    )
}
