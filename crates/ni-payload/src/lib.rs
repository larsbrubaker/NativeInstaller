//! The files a setup exe carries, and how they ride on it. A product's build step (`cargo
//! xtask installer`) packs, `ni-installer` locates, verifies and extracts.
//!
//! A product's setup exe is its setup stub with a payload appended, the way self-extracting
//! installers have always done it:
//!
//! ```text
//! [ stub exe ][ payload ][ trailer, 32 bytes ][ Authenticode signature, once signed ]
//! payload = manifest length (u32 LE) + manifest (JSON) + one LZMA2 stream
//!           holding every file's bytes, one after another, in manifest order
//!           + zeros so the trailer ends on an 8-byte boundary
//! trailer = magic (8 bytes) + format (u32 LE) + 0 (u32) + payload offset (u64 LE)
//!           + payload length (u64 LE)
//! ```
//!
//! The magic is the product's own (`SMPSETUP`, say), passed to [`pack`] and [`locate`], so no
//! product's installer mistakes another's setup exe for its own.
//!
//! Windows runs the stub and ignores what follows it. The stub alone, without the payload, is
//! the uninstaller ([`Located::stub_len`], [`copy_stub`]). The stub and each file carry their
//! SHA-256, so a damaged download is caught by [`verify`] before anything is installed.
//!
//! A setup exe may be Authenticode-signed after packing. signtool appends its certificate table
//! (`WIN_CERTIFICATE`s, 8-byte aligned) after the trailer and points the PE header's security
//! directory at it, so [`locate`] looks for the trailer where that table starts. The signature
//! still protects the payload: the Authenticode hash covers every byte after the last section up
//! to the certificate table, which is the payload and its trailer. Signing also rewrites the
//! header's CheckSum and security directory, which that hash leaves out; [`copy_stub`] reads
//! both as zeros, as they were packed, so the uninstaller still matches its SHA-256.

use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, ensure, Context};
use lzma_rust2::{Lzma2Options, Lzma2Reader, Lzma2Writer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod unpack;
pub use unpack::{unpack, UnpackError};

/// The trailer's first eight bytes: each product's own (`SMPSETUP`, say), so no installer
/// mistakes another product's setup exe for its own.
pub type Magic = [u8; 8];
/// The magic every app of Lars Brubaker's rust-apps family packs its setup with, so the family's
/// launcher can unpack any of them without knowing each app's own.
pub const RUST_APPS_MAGIC: Magic = *b"RUSTAPPS";
/// This layout. A stub refuses a payload of any other format.
pub const FORMAT: u32 = 1;
pub const TRAILER_LEN: u64 = 32;
/// The LZMA2 preset the payload is packed with: xz's default. Higher ones gain nothing on these
/// files and take longer.
pub const PRESET: u32 = 6;
/// The dictionary: big enough that the solid stream sees the repeats between the exe and its
/// debug symbols (4.5 MB saved over the preset's 8 MiB, measured on one product). The installer
/// needs this much memory to unpack.
pub const DICT_SIZE: u32 = 64 << 20;

/// What a payload holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    /// The version being installed (the workspace version).
    pub app_version: String,
    /// The LZMA2 dictionary size the stream was written with; the reader needs it.
    pub dict_size: u32,
    /// SHA-256 of the stub (the exe before the payload), lower-case hex: the installer copies
    /// the stub out as `uninstall.exe`, and checks it first like every other file.
    pub stub_sha256: String,
    pub files: Vec<Entry>,
}

/// One file, at `path` under the install dir.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Relative, with `/` between parts: `sample-app.exe`, `docs/readme.txt`.
    pub path: String,
    pub size: u64,
    /// SHA-256 of the file's bytes, lower-case hex.
    pub sha256: String,
}

impl Entry {
    /// Where the file goes under `dir`. Only plain relative parts are accepted, so a payload can
    /// never write outside the install dir.
    pub fn target(&self, dir: &Path) -> anyhow::Result<PathBuf> {
        let relative = Path::new(&self.path);
        ensure!(
            !self.path.is_empty()
                && !self.path.contains(['\\', ':'])
                && relative
                    .components()
                    .all(|part| matches!(part, Component::Normal(_))),
            "unsafe path in the payload: '{}'",
            self.path
        );
        Ok(self
            .path
            .split('/')
            .fold(dir.to_path_buf(), |path, part| path.join(part)))
    }
}

/// Lower-case hex of `bytes`.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// SHA-256 of `bytes`, lower-case hex.
fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Where a PE file's header fields that Authenticode signing rewrites sit, as file offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PeHeader {
    /// The optional header's CheckSum (4 bytes).
    checksum_at: u64,
    /// Data directory 4, IMAGE_DIRECTORY_ENTRY_SECURITY (8 bytes): the certificate table's file
    /// offset (not an RVA, unlike the other directories) and length.
    security_at: u64,
}

/// Read `N` bytes at `at`, `None` when the file is too short.
fn read_at<R: Read + Seek, const N: usize>(exe: &mut R, at: u64) -> Option<[u8; N]> {
    exe.seek(SeekFrom::Start(at)).ok()?;
    let mut bytes = [0u8; N];
    exe.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

/// `exe`'s PE header fields, `None` when it isn't a PE file with a security directory. Every
/// read is a few fixed-size bytes, so a malformed header costs nothing and panics nowhere.
fn pe_header<R: Read + Seek>(exe: &mut R) -> Option<PeHeader> {
    if &read_at::<_, 2>(exe, 0)? != b"MZ" {
        return None;
    }
    let pe = u64::from(u32::from_le_bytes(read_at(exe, 0x3c)?));
    if &read_at::<_, 4>(exe, pe)? != b"PE\0\0" {
        return None;
    }
    let coff = pe + 4;
    let optional_len = u64::from(u16::from_le_bytes(read_at(exe, coff + 16)?));
    let optional = coff + 20;
    // NumberOfRvaAndSizes and the data directories sit later in PE32+ (its 64-bit ImageBase).
    let (count_at, directories_at) = match u16::from_le_bytes(read_at(exe, optional)?) {
        0x10b => (92, 96),
        0x20b => (108, 112),
        _ => return None,
    };
    let security = directories_at + 4 * 8;
    if u32::from_le_bytes(read_at(exe, optional + count_at)?) <= 4 || security + 8 > optional_len {
        return None;
    }
    Some(PeHeader {
        checksum_at: optional + 64,
        security_at: optional + security,
    })
}

/// A signed setup exe's header, and where its certificate table starts: where the file ended
/// before signing. `None` when `exe` (`len` bytes) is unsigned, isn't a PE file, or its security
/// directory doesn't end the file.
fn signature<R: Read + Seek>(exe: &mut R, len: u64) -> Option<(PeHeader, u64)> {
    let header = pe_header(exe)?;
    let directory = read_at::<_, 8>(exe, header.security_at)?;
    let table = u64::from(u32::from_le_bytes(directory[..4].try_into().ok()?));
    let size = u64::from(u32::from_le_bytes(directory[4..].try_into().ok()?));
    (table != 0 && size != 0 && table + size == len).then_some((header, table))
}

/// Append a payload of `files` (each `(path in the install dir, file on disk)`) to `stub`,
/// writing the setup exe to `out`, its trailer marked with the product's `magic`.
pub fn pack(
    stub: &Path,
    files: &[(String, PathBuf)],
    app_version: &str,
    magic: &Magic,
    out: &Path,
) -> anyhow::Result<()> {
    let mut entries = Vec::with_capacity(files.len());
    for (path, source) in files {
        let bytes =
            std::fs::read(source).with_context(|| format!("reading {}", source.display()))?;
        entries.push(Entry {
            path: path.clone(),
            size: bytes.len() as u64,
            sha256: sha256_hex(&bytes),
        });
    }
    let mut stub_bytes =
        std::fs::read(stub).with_context(|| format!("reading {}", stub.display()))?;
    // signtool rewrites the CheckSum of the setup exe it signs. Packed as zero, the uninstaller
    // copied out of a signed setup exe (its CheckSum read as zero) still matches its SHA-256.
    // Only drivers and boot-time images have their CheckSum checked.
    if let Some(header) = pe_header(&mut io::Cursor::new(&stub_bytes)) {
        // `copy_stub` reads a signed setup exe's security directory as zeros too, so a stub
        // packed with one of its own would never match: the setup exe is what gets signed.
        let security = header.security_at as usize;
        ensure!(
            stub_bytes
                .get(security..security + 8)
                .is_none_or(|directory| directory.iter().all(|&b| b == 0)),
            "{} is signed: sign the setup exe after packing, not the stub",
            stub.display()
        );
        let at = header.checksum_at as usize;
        stub_bytes[at..at + 4].fill(0);
    }
    let mut options = Lzma2Options::with_preset(PRESET);
    options.lzma_options.dict_size = DICT_SIZE;
    let manifest = Manifest {
        format: FORMAT,
        app_version: app_version.to_owned(),
        dict_size: options.lzma_options.dict_size,
        stub_sha256: sha256_hex(&stub_bytes),
        files: entries,
    };
    for entry in &manifest.files {
        entry.target(Path::new("check"))?;
    }
    let mut writer = Lzma2Writer::new(Vec::new(), options);
    for (_, source) in files {
        writer.write_all(&std::fs::read(source)?)?;
    }
    let stream = writer.finish()?;

    let manifest_json = serde_json::to_vec(&manifest)?;
    let manifest_len =
        u32::try_from(manifest_json.len()).context("the payload's manifest is over 4 GB")?;
    let mut setup =
        std::fs::File::create(out).with_context(|| format!("creating {}", out.display()))?;
    setup.write_all(&stub_bytes)?;
    setup.write_all(&manifest_len.to_le_bytes())?;
    setup.write_all(&manifest_json)?;
    setup.write_all(&stream)?;
    // Zeros so the trailer ends on an 8-byte boundary: signtool then appends its certificate
    // table straight after it, with no padding of its own in between.
    let unpadded = stub_bytes.len() as u64 + 4 + manifest_json.len() as u64 + stream.len() as u64;
    let padding = (8 - unpadded % 8) % 8;
    setup.write_all(&vec![0u8; padding as usize])?;
    let payload_len = unpadded + padding - stub_bytes.len() as u64;
    setup.write_all(&trailer(magic, stub_bytes.len() as u64, payload_len))?;
    setup.sync_all()?;
    Ok(())
}

fn trailer(magic: &Magic, offset: u64, len: u64) -> [u8; TRAILER_LEN as usize] {
    let mut bytes = [0u8; TRAILER_LEN as usize];
    bytes[..8].copy_from_slice(magic);
    bytes[8..12].copy_from_slice(&FORMAT.to_le_bytes());
    bytes[16..24].copy_from_slice(&offset.to_le_bytes());
    bytes[24..32].copy_from_slice(&len.to_le_bytes());
    bytes
}

/// Where a setup exe's payload is, and what it holds.
#[derive(Debug, Clone)]
pub struct Located {
    pub manifest: Manifest,
    /// Where the stub ends and the payload starts: the stub alone is the first this many bytes.
    pub stub_len: u64,
    /// Where the LZMA2 stream starts.
    stream_offset: u64,
    /// The header fields signing rewrote, when the payload was found before a signature.
    signed: Option<PeHeader>,
}

/// The payload carried by `exe` under the product's `magic`, `None` when it carries none (the
/// uninstaller, a stub built by plain `cargo build`, another product's setup exe).
///
/// In a signed setup exe the trailer ends where the certificate table starts; one packed before
/// the trailer was aligned may have up to 7 zero bytes of signtool's padding after it.
pub fn locate<R: Read + Seek>(exe: &mut R, magic: &Magic) -> anyhow::Result<Option<Located>> {
    let len = exe.seek(SeekFrom::End(0))?;
    let found = signature(exe, len)
        .and_then(|(header, table)| {
            (0..8).find_map(|padding| {
                trailer_at(exe, table, padding, magic).map(|found| (found, Some(header)))
            })
        })
        .or_else(|| trailer_at(exe, len, 0, magic).map(|found| (found, None)));
    let Some(((trailer_start, bytes), signed)) = found else {
        return Ok(None);
    };
    let field = |range: std::ops::Range<usize>| {
        let mut value = [0u8; 8];
        value[..range.len()].copy_from_slice(&bytes[range]);
        u64::from_le_bytes(value)
    };
    let format = field(8..12);
    ensure!(
        format == u64::from(FORMAT),
        "this setup's payload has format {format}; this program reads {FORMAT}"
    );
    let (offset, payload_len) = (field(16..24), field(24..32));
    ensure!(
        offset.checked_add(payload_len) == Some(trailer_start),
        "the setup file is damaged (its payload doesn't fit it): download it again"
    );
    exe.seek(SeekFrom::Start(offset))?;
    let mut manifest_len = [0u8; 4];
    exe.read_exact(&mut manifest_len)?;
    let manifest_len = u64::from(u32::from_le_bytes(manifest_len));
    ensure!(
        4 + manifest_len <= payload_len,
        "the setup file is damaged (its manifest doesn't fit): download it again"
    );
    let mut manifest = vec![0u8; manifest_len as usize];
    exe.read_exact(&mut manifest)?;
    let manifest: Manifest =
        serde_json::from_slice(&manifest).context("the setup file's manifest is damaged")?;
    ensure!(
        manifest.format == FORMAT,
        "unknown manifest format {}",
        manifest.format
    );
    Ok(Some(Located {
        manifest,
        stub_len: offset,
        stream_offset: offset + 4 + manifest_len,
        signed,
    }))
}

/// The trailer under `magic` that ends `padding` zero bytes before `end`: where it starts, and
/// its bytes.
fn trailer_at<R: Read + Seek>(
    exe: &mut R,
    end: u64,
    padding: u64,
    magic: &Magic,
) -> Option<(u64, [u8; TRAILER_LEN as usize])> {
    let start = end.checked_sub(padding)?.checked_sub(TRAILER_LEN)?;
    let bytes = read_at::<_, { TRAILER_LEN as usize }>(exe, start)?;
    if &bytes[..8] != magic {
        return None;
    }
    let zeros = read_at::<_, 7>(exe, start + TRAILER_LEN).unwrap_or([1; 7]);
    (padding == 0 || zeros[..padding as usize].iter().all(|&byte| byte == 0))
        .then_some((start, bytes))
}

/// Read every file in the payload, handing each to `sink` with a reader of exactly its bytes;
/// each file's SHA-256 is checked once `sink` has read it. `sink` must read the whole file.
pub fn extract<R: Read + Seek>(
    exe: &mut R,
    located: &Located,
    mut sink: impl FnMut(&Entry, &mut dyn Read) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    exe.seek(SeekFrom::Start(located.stream_offset))?;
    let mut stream = Lzma2Reader::new(io::BufReader::new(exe), located.manifest.dict_size, None);
    for entry in &located.manifest.files {
        let mut file = Hashing {
            inner: (&mut stream).take(entry.size),
            hash: Sha256::new(),
            read: 0,
        };
        sink(entry, &mut file).with_context(|| entry.path.clone())?;
        // Whatever the sink left unread still counts towards the hash.
        io::copy(&mut file, &mut io::sink())?;
        if file.read != entry.size {
            bail!(
                "the setup file is damaged ({} is cut short): download it again",
                entry.path
            );
        }
        if hex(&file.hash.finalize_reset()) != entry.sha256 {
            bail!(
                "the setup file is damaged ({} does not match): download it again",
                entry.path
            );
        }
    }
    Ok(())
}

/// Copy the stub (the setup exe without its payload: the uninstaller) to `to`, checking its
/// SHA-256 on the way. On a mismatch `to` has received damaged bytes and must not be used.
pub fn copy_stub<R: Read + Seek>(
    exe: &mut R,
    located: &Located,
    to: &mut dyn Write,
) -> anyhow::Result<()> {
    exe.seek(SeekFrom::Start(0))?;
    let zeroed = located.signed.map_or_else(Vec::new, |header| {
        vec![
            header.checksum_at..header.checksum_at + 4,
            header.security_at..header.security_at + 8,
        ]
    });
    let mut stub = Hashing {
        inner: Unsigning {
            inner: exe.take(located.stub_len),
            at: 0,
            zeroed,
        },
        hash: Sha256::new(),
        read: 0,
    };
    io::copy(&mut stub, to)?;
    if stub.read != located.stub_len
        || hex(&stub.hash.finalize_reset()) != located.manifest.stub_sha256
    {
        bail!("the setup file is damaged (its uninstaller does not match): download it again");
    }
    Ok(())
}

/// Check the stub's and every file's size and SHA-256 without writing anything, so a damaged
/// download is refused before the old version is touched.
pub fn verify<R: Read + Seek>(exe: &mut R, located: &Located) -> anyhow::Result<()> {
    copy_stub(exe, located, &mut io::sink())?;
    extract(exe, located, |_, file| {
        io::copy(file, &mut io::sink())?;
        Ok(())
    })
}

/// A reader that hashes what passes through it.
struct Hashing<R> {
    inner: R,
    hash: Sha256,
    read: u64,
}

/// A reader of a signed setup exe's stub that reads the header fields signing rewrote as zeros,
/// giving back the stub as it was packed: an unsigned uninstaller.
struct Unsigning<R> {
    inner: R,
    /// Where in the file the next byte read comes from.
    at: u64,
    zeroed: Vec<std::ops::Range<u64>>,
}

impl<R: Read> Read for Unsigning<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        let read = self.at..self.at + n as u64;
        for range in &self.zeroed {
            for at in range.start.max(read.start)..range.end.min(read.end) {
                buf[(at - read.start) as usize] = 0;
            }
        }
        self.at = read.end;
        Ok(n)
    }
}

impl<R: Read> Read for Hashing<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.hash.update(&buf[..n]);
        self.read += n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A product's magic, as each passes its own.
    pub(crate) const MAGIC: &Magic = b"NITESTSU";

    pub(crate) fn setup_exe(dir: &Path, files: &[(&str, &[u8])]) -> PathBuf {
        let stub = dir.join("stub.exe");
        std::fs::write(&stub, b"MZ this is the stub").unwrap();
        let mut sources = Vec::new();
        for (index, (path, bytes)) in files.iter().enumerate() {
            let source = dir.join(format!("source{index}"));
            std::fs::write(&source, bytes).unwrap();
            sources.push((path.to_string(), source));
        }
        let out = dir.join("setup.exe");
        pack(&stub, &sources, "1.2.3", MAGIC, &out).unwrap();
        out
    }

    #[test]
    fn what_is_packed_comes_back_out_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let big: Vec<u8> = (0..300_000u32)
            .flat_map(|n| (n % 251).to_le_bytes())
            .collect();
        let exe = setup_exe(
            dir.path(),
            &[("a.exe", b"first"), ("sub/b.pdb", &big), ("empty.txt", b"")],
        );
        let bytes = std::fs::read(&exe).unwrap();
        let mut file = Cursor::new(bytes.clone());
        let located = locate(&mut file, MAGIC).unwrap().expect("a payload");
        assert_eq!(located.manifest.app_version, "1.2.3");
        assert_eq!(&bytes[..located.stub_len as usize], b"MZ this is the stub");
        assert_eq!(&bytes[bytes.len() - 32..bytes.len() - 24], MAGIC);
        // The well-known SHA-256 of "first", so the hashing is SHA-256 in lower-case hex.
        assert_eq!(
            located.manifest.files[0].sha256,
            "a7937b64b8caa58f03721bb6bacf5c78cb235febe0e70b1b84cd99541461a08e"
        );
        verify(&mut file, &located).unwrap();
        let mut seen = Vec::new();
        extract(&mut file, &located, |entry, reader| {
            let mut data = Vec::new();
            reader.read_to_end(&mut data)?;
            seen.push((entry.path.clone(), data));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen[0], ("a.exe".to_owned(), b"first".to_vec()));
        assert_eq!(seen[1], ("sub/b.pdb".to_owned(), big));
        assert_eq!(seen[2], ("empty.txt".to_owned(), Vec::new()));
        assert!(bytes.len() < 300_000, "compressed: {}", bytes.len());
    }

    #[test]
    fn a_plain_exe_has_no_payload() {
        assert!(
            locate(&mut Cursor::new(b"MZ just a program".to_vec()), MAGIC)
                .unwrap()
                .is_none()
        );
        assert!(locate(&mut Cursor::new(Vec::new()), MAGIC)
            .unwrap()
            .is_none());
    }

    /// Each product passes its own magic: one product's setup exe is no payload to another's
    /// installer, which then treats it as it would a bare stub.
    #[test]
    fn another_products_setup_exe_has_no_payload_for_this_one() {
        let dir = tempfile::tempdir().unwrap();
        let exe = setup_exe(dir.path(), &[("a.exe", b"first")]);
        let mut file = Cursor::new(std::fs::read(&exe).unwrap());
        assert!(locate(&mut file, b"SMPSETUP").unwrap().is_none());
        assert!(locate(&mut file, MAGIC).unwrap().is_some());
    }

    #[test]
    fn a_damaged_download_is_refused_before_anything_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let exe = setup_exe(
            dir.path(),
            &[("a.exe", b"first file"), ("b.exe", b"second file")],
        );
        let mut bytes = std::fs::read(&exe).unwrap();
        // Change one byte in the middle of the compressed stream.
        let stream_offset = locate(&mut Cursor::new(&bytes), MAGIC)
            .unwrap()
            .unwrap()
            .stream_offset as usize;
        let at = (stream_offset + bytes.len() - TRAILER_LEN as usize) / 2;
        bytes[at] ^= 0x55;
        let mut file = Cursor::new(bytes);
        let located = locate(&mut file, MAGIC).unwrap().unwrap();
        assert!(verify(&mut file, &located).is_err());

        let mut truncated = std::fs::read(&exe).unwrap();
        truncated.drain(30..40);
        assert!(locate(&mut Cursor::new(truncated), MAGIC).is_err());
    }

    #[test]
    fn a_damaged_stub_is_refused_and_a_good_one_copies_out() {
        let dir = tempfile::tempdir().unwrap();
        let exe = setup_exe(dir.path(), &[("a.exe", b"first file")]);
        let bytes = std::fs::read(&exe).unwrap();
        let mut file = Cursor::new(bytes.clone());
        let located = locate(&mut file, MAGIC).unwrap().unwrap();
        let mut stub = Vec::new();
        copy_stub(&mut file, &located, &mut stub).unwrap();
        assert_eq!(stub, b"MZ this is the stub");

        let mut damaged = bytes;
        damaged[3] ^= 0x20;
        let mut file = Cursor::new(damaged);
        let located = locate(&mut file, MAGIC).unwrap().unwrap();
        let err = verify(&mut file, &located).unwrap_err();
        assert!(
            err.to_string().contains("uninstaller does not match"),
            "{err}"
        );
        assert!(copy_stub(&mut file, &located, &mut Vec::new()).is_err());
    }

    /// Where the minimal PE32+ stub's optional header starts.
    const OPTIONAL: usize = 0x40 + 4 + 20;

    /// The smallest PE32+ header [`pe_header`] reads (DOS header, PE signature, COFF header,
    /// optional header with 16 data directories), a CheckSum the linker set, and an odd length,
    /// so packing must pad.
    fn pe_stub() -> Vec<u8> {
        let mut stub = vec![0u8; OPTIONAL + 240];
        stub[..2].copy_from_slice(b"MZ");
        stub[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        stub[0x40..0x44].copy_from_slice(b"PE\0\0");
        stub[0x44..0x46].copy_from_slice(&0x8664u16.to_le_bytes());
        stub[0x44 + 16..0x44 + 18].copy_from_slice(&240u16.to_le_bytes());
        stub[OPTIONAL..OPTIONAL + 2].copy_from_slice(&0x20bu16.to_le_bytes());
        stub[OPTIONAL + 64..OPTIONAL + 68].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        stub[OPTIONAL + 108..OPTIONAL + 112].copy_from_slice(&16u32.to_le_bytes());
        stub.extend_from_slice(b"code and data");
        stub
    }

    fn pack_onto(dir: &Path, stub: &[u8], files: &[(&str, &[u8])]) -> Vec<u8> {
        let stub_path = dir.join("pe-stub.exe");
        std::fs::write(&stub_path, stub).unwrap();
        let mut sources = Vec::new();
        for (index, (path, bytes)) in files.iter().enumerate() {
            let source = dir.join(format!("pe-source{index}"));
            std::fs::write(&source, bytes).unwrap();
            sources.push((path.to_string(), source));
        }
        let out = dir.join("pe-setup.exe");
        pack(&stub_path, &sources, "1.2.3", MAGIC, &out).unwrap();
        std::fs::read(out).unwrap()
    }

    /// What signtool does to `exe`: zeros up to an 8-byte boundary, a certificate table
    /// (a fake WIN_CERTIFICATE) appended, the security directory pointed at it, and the
    /// CheckSum recomputed.
    fn sign(mut exe: Vec<u8>) -> Vec<u8> {
        exe.resize(exe.len().next_multiple_of(8), 0);
        let table = exe.len() as u32;
        let mut certificate = Vec::new();
        certificate.extend_from_slice(&40u32.to_le_bytes());
        certificate.extend_from_slice(&0x0200u16.to_le_bytes());
        certificate.extend_from_slice(&0x0002u16.to_le_bytes());
        certificate.extend_from_slice(&[0xc5; 32]);
        exe.extend_from_slice(&certificate);
        let security = OPTIONAL + 112 + 4 * 8;
        exe[security..security + 4].copy_from_slice(&table.to_le_bytes());
        exe[security + 4..security + 8].copy_from_slice(&40u32.to_le_bytes());
        exe[OPTIONAL + 64..OPTIONAL + 68].copy_from_slice(&0x0abc_def0u32.to_le_bytes());
        exe
    }

    fn unpacks(exe: &[u8]) -> Located {
        let mut file = Cursor::new(exe.to_vec());
        let located = locate(&mut file, MAGIC).unwrap().expect("a payload");
        verify(&mut file, &located).unwrap();
        let mut seen = Vec::new();
        extract(&mut file, &located, |entry, reader| {
            let mut data = Vec::new();
            reader.read_to_end(&mut data)?;
            seen.push((entry.path.clone(), data));
            Ok(())
        })
        .unwrap();
        assert_eq!(
            seen,
            [
                ("a.exe".to_owned(), b"first".to_vec()),
                ("b.txt".to_owned(), b"second".to_vec())
            ]
        );
        located
    }

    const FILES: &[(&str, &[u8])] = &[("a.exe", b"first"), ("b.txt", b"second")];

    #[test]
    fn a_signed_setup_exe_installs_and_its_uninstaller_is_the_packed_stub() {
        let dir = tempfile::tempdir().unwrap();
        let stub = pe_stub();
        let unsigned = pack_onto(dir.path(), &stub, FILES);
        assert_eq!(unsigned.len() % 8, 0, "the trailer ends 8-byte aligned");
        let located = unpacks(&unsigned);
        assert_eq!(located.stub_len, stub.len() as u64);
        assert!(located.signed.is_none());

        let signed = sign(unsigned.clone());
        // signtool adds no padding: the certificate table starts right after the trailer.
        assert_eq!(signed.len(), unsigned.len() + 40);
        assert_eq!(&signed[stub.len()..unsigned.len()], &unsigned[stub.len()..]);
        let located = unpacks(&signed);
        assert!(located.signed.is_some());
        let mut uninstaller = Vec::new();
        copy_stub(&mut Cursor::new(&signed), &located, &mut uninstaller).unwrap();
        let mut packed = stub;
        packed[OPTIONAL + 64..OPTIONAL + 68].fill(0);
        assert_eq!(uninstaller, packed);
    }

    /// A signed stub is refused: `copy_stub` reads a signed setup exe's security directory as
    /// zeros, so the uninstaller copied out of it would never match a stub packed signed.
    #[test]
    fn a_signed_stub_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let stub_path = dir.path().join("signed-stub.exe");
        std::fs::write(&stub_path, sign(pe_stub())).unwrap();
        let out = dir.path().join("setup.exe");
        let err = pack(&stub_path, &[], "1.2.3", MAGIC, &out).unwrap_err();
        assert!(
            format!("{err:#}").contains("sign the setup exe after packing, not the stub"),
            "{err:#}"
        );
        assert!(!out.exists());
    }

    /// A setup exe packed before the trailer was aligned gets up to 7 zeros of signtool's padding
    /// between its trailer and the certificate table.
    #[test]
    fn a_signed_setup_exe_packed_unaligned_installs() {
        let dir = tempfile::tempdir().unwrap();
        let mut exe = pack_onto(dir.path(), &pe_stub(), FILES);
        // Lengthen the payload by 3 bytes (zeros after the stream), as an unaligned pack.
        let trailer_start = exe.len() - TRAILER_LEN as usize;
        let mut trailer = exe.split_off(trailer_start);
        exe.extend_from_slice(&[0; 3]);
        let len = u64::from_le_bytes(trailer[24..32].try_into().unwrap()) + 3;
        trailer[24..32].copy_from_slice(&len.to_le_bytes());
        exe.extend_from_slice(&trailer);
        assert_ne!(exe.len() % 8, 0);
        unpacks(&exe);

        let signed = sign(exe);
        assert!(unpacks(&signed).signed.is_some());
    }

    #[test]
    fn a_garbage_pe_header_falls_back_to_the_end_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let security = OPTIONAL + 112 + 4 * 8;
        let unsigned = pack_onto(dir.path(), &pe_stub(), FILES);
        let len = unsigned.len() as u32;
        // A security directory past the end, one ending the file but not where the trailer is,
        // one that overflows, and an e_lfanew past the end.
        for (at, value) in [
            (security, [0xff; 8]),
            (
                security,
                [(len - 16).to_le_bytes(), 16u32.to_le_bytes()]
                    .concat()
                    .try_into()
                    .unwrap(),
            ),
            (
                security,
                [(len - 5).to_le_bytes(), 5u32.to_le_bytes()]
                    .concat()
                    .try_into()
                    .unwrap(),
            ),
            (0x3c, [0xf0, 0xff, 0xff, 0xff, 0, 0, 0, 0]),
        ] {
            let mut exe = unsigned.clone();
            exe[at..at + 8].copy_from_slice(&value);
            let mut file = Cursor::new(exe);
            let located = locate(&mut file, MAGIC).unwrap().expect("a payload");
            assert!(located.signed.is_none());
        }
        // A file that is only part of a PE header carries nothing.
        let header = &pe_stub()[..OPTIONAL + 100];
        for cut in 0..header.len() {
            assert!(locate(&mut Cursor::new(&header[..cut]), MAGIC)
                .unwrap()
                .is_none());
        }
    }

    #[test]
    fn paths_stay_inside_the_install_dir() {
        let entry = |path: &str| Entry {
            path: path.to_owned(),
            size: 0,
            sha256: String::new(),
        };
        let dir = Path::new("app");
        assert_eq!(
            entry("sub/file.pdb").target(dir).unwrap(),
            dir.join("sub").join("file.pdb")
        );
        for bad in [
            "../evil.exe",
            "/abs.exe",
            "",
            "a/../../b",
            r"a\..\..\b",
            "C:/x.exe",
        ] {
            assert!(entry(bad).target(dir).is_err(), "{bad}");
        }
    }
}
