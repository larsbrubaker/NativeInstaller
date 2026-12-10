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
//! both as they were packed, so the uninstaller still matches its SHA-256.
//!
//! The stub may be signed too, so the uninstaller it becomes carries a signature of its own.
//! [`pack`] then writes its CheckSum and security directory into the setup exe as zeros (an
//! unsigned file to signtool, which would otherwise take the stub's certificate table for the
//! setup exe's) and keeps their values in the manifest ([`StubSignature`]); its certificate table
//! rides along as the stub's last bytes. [`copy_stub`] puts the values back, so the uninstaller
//! is the signed stub, byte for byte.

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
    /// The signed stub's header fields, which the setup exe carries as zeros. Absent for an
    /// unsigned stub, so its manifest reads as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stub_signature: Option<StubSignature>,
    pub files: Vec<Entry>,
}

/// A signed stub's header fields that [`pack`] zeroes in the setup exe and [`copy_stub`] writes
/// back: its CheckSum, and its security directory (where its certificate table starts in the
/// stub, and its length; the table is the stub's last bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StubSignature {
    pub checksum: u32,
    pub certificates_at: u32,
    pub certificates_len: u32,
}

impl StubSignature {
    /// The security directory's 8 bytes, as they sit in the header.
    fn directory(&self) -> [u8; 8] {
        let mut bytes = [0u8; 8];
        bytes[..4].copy_from_slice(&self.certificates_at.to_le_bytes());
        bytes[4..].copy_from_slice(&self.certificates_len.to_le_bytes());
        bytes
    }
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
    // signtool rewrites the CheckSum and security directory of the setup exe it signs, so both
    // are packed as zeros. An unsigned stub's SHA-256 is taken with them zeroed: the uninstaller
    // copied out of a signed setup exe (both read as zeros) still matches it. A signed stub's is
    // taken as it is, and `copy_stub` writes its values back. Only drivers and boot-time images
    // have their CheckSum checked.
    let mut stub_sha256 = None;
    let mut stub_signature = None;
    if let Some(header) = pe_header(&mut io::Cursor::new(&stub_bytes)) {
        let (checksum, security) = (header.checksum_at as usize, header.security_at as usize);
        let field =
            |at: usize| u32::from_le_bytes(stub_bytes[at..at + 4].try_into().expect("4 bytes"));
        let (certificates_at, certificates_len) = (field(security), field(security + 4));
        if certificates_at != 0 || certificates_len != 0 {
            // Its certificate table must end it: then the table is part of the stub's bytes, and
            // signing the setup exe adds the setup exe's own after the payload.
            ensure!(
                u64::from(certificates_at) + u64::from(certificates_len) == stub_bytes.len() as u64,
                "{} is signed, but its certificate table does not end the file",
                stub.display()
            );
            stub_sha256 = Some(sha256_hex(&stub_bytes));
            stub_signature = Some(StubSignature {
                checksum: field(checksum),
                certificates_at,
                certificates_len,
            });
            stub_bytes[security..security + 8].fill(0);
        }
        stub_bytes[checksum..checksum + 4].fill(0);
    }
    let mut options = Lzma2Options::with_preset(PRESET);
    options.lzma_options.dict_size = DICT_SIZE;
    let manifest = Manifest {
        format: FORMAT,
        app_version: app_version.to_owned(),
        dict_size: options.lzma_options.dict_size,
        stub_sha256: stub_sha256.unwrap_or_else(|| sha256_hex(&stub_bytes)),
        stub_signature,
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
///
/// The header fields signing the setup exe rewrote are read as they were packed: as zeros, or,
/// for a signed stub, as the stub's own ([`StubSignature`]), so the uninstaller is signed too.
pub fn copy_stub<R: Read + Seek>(
    exe: &mut R,
    located: &Located,
    to: &mut dyn Write,
) -> anyhow::Result<()> {
    let damaged = "the setup file is damaged (its uninstaller does not match): download it again";
    let patches = match (&located.manifest.stub_signature, located.signed) {
        (Some(signature), _) => {
            let header = pe_header(exe).context(damaged)?;
            vec![
                (
                    header.checksum_at,
                    signature.checksum.to_le_bytes().to_vec(),
                ),
                (header.security_at, signature.directory().to_vec()),
            ]
        }
        (None, Some(header)) => vec![
            (header.checksum_at, vec![0; 4]),
            (header.security_at, vec![0; 8]),
        ],
        (None, None) => Vec::new(),
    };
    exe.seek(SeekFrom::Start(0))?;
    let mut stub = Hashing {
        inner: Patching {
            inner: exe.take(located.stub_len),
            at: 0,
            patches,
        },
        hash: Sha256::new(),
        read: 0,
    };
    io::copy(&mut stub, to)?;
    if stub.read != located.stub_len
        || hex(&stub.hash.finalize_reset()) != located.manifest.stub_sha256
    {
        bail!(damaged);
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

/// A reader of a setup exe's stub that reads the header fields signing the setup exe rewrote as
/// they were packed (`patches`: each field's offset in the file and its bytes), giving back the
/// stub: the uninstaller, signed or not as the stub was.
struct Patching<R> {
    inner: R,
    /// Where in the file the next byte read comes from.
    at: u64,
    patches: Vec<(u64, Vec<u8>)>,
}

impl<R: Read> Read for Patching<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        let read = self.at..self.at + n as u64;
        for (start, bytes) in &self.patches {
            let end = start + bytes.len() as u64;
            for at in (*start).max(read.start)..end.min(read.end) {
                buf[(at - read.start) as usize] = bytes[(at - start) as usize];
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
mod tests;
