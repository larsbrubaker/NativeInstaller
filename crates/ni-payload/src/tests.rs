// Tests for ni-payload: packing, locating, verifying and extracting a payload, on a bare stub
// and on a PE stub, signed or not, and a setup exe signed after packing.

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

/// The uninstaller copied out of a setup exe packed from a signed stub is that signed stub,
/// byte for byte, whether the setup exe is then signed or not. The setup exe carries the
/// stub's CheckSum and security directory as zeros, so to signtool it is unsigned.
#[test]
fn a_signed_stub_stays_signed_as_the_uninstaller() {
    let dir = tempfile::tempdir().unwrap();
    let stub = sign(pe_stub());
    let security = OPTIONAL + 112 + 4 * 8;
    let unsigned = pack_onto(dir.path(), &stub, FILES);
    assert_eq!(&unsigned[security..security + 8], &[0; 8]);
    assert_eq!(&unsigned[OPTIONAL + 64..OPTIONAL + 68], &[0; 4]);
    // The stub's certificate table rides along as the stub's last bytes.
    assert_eq!(
        &unsigned[stub.len() - 40..stub.len()],
        &stub[stub.len() - 40..]
    );
    let json = serde_json::to_value(&unpacks(&unsigned).manifest).unwrap();
    assert_eq!(
        json["stub_signature"],
        serde_json::json!({
            "checksum": 0x0abc_def0u32,
            "certificates_at": stub.len() - 40,
            "certificates_len": 40,
        })
    );

    for exe in [unsigned.clone(), sign(unsigned)] {
        let located = unpacks(&exe);
        assert_eq!(located.stub_len, stub.len() as u64);
        let mut uninstaller = Vec::new();
        copy_stub(&mut Cursor::new(&exe), &located, &mut uninstaller).unwrap();
        assert_eq!(uninstaller, stub);
        // Run as uninstall.exe, it carries no payload.
        assert!(locate(&mut Cursor::new(&uninstaller), MAGIC)
            .unwrap()
            .is_none());
        // A changed byte of the stub's certificate table is a damaged uninstaller.
        let mut damaged = exe.clone();
        damaged[stub.len() - 1] ^= 0x01;
        let mut file = Cursor::new(damaged);
        let located = locate(&mut file, MAGIC).unwrap().unwrap();
        let err = verify(&mut file, &located).unwrap_err();
        assert!(
            err.to_string().contains("uninstaller does not match"),
            "{err}"
        );
    }
}

/// An unsigned stub's manifest has no `stub_signature`, as before it existed, and a manifest
/// written before it existed reads as an unsigned stub's.
#[test]
fn an_unsigned_stubs_manifest_reads_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let located = unpacks(&pack_onto(dir.path(), &pe_stub(), FILES));
    assert_eq!(located.manifest.stub_signature, None);
    let json = serde_json::to_string(&located.manifest).unwrap();
    assert!(!json.contains("stub_signature"), "{json}");
    let old = r#"{"format":1,"app_version":"1.0.0","dict_size":8,"stub_sha256":"ab","files":[]}"#;
    let manifest: Manifest = serde_json::from_str(old).unwrap();
    assert_eq!(manifest.stub_signature, None);
}

/// A signed stub whose certificate table is not its last bytes (something appended after
/// signing) is refused: the table would not ride along as part of the stub.
#[test]
fn a_signed_stub_with_bytes_after_its_signature_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let stub_path = dir.path().join("signed-stub.exe");
    let mut stub = sign(pe_stub());
    stub.extend_from_slice(b"appended");
    std::fs::write(&stub_path, stub).unwrap();
    let out = dir.path().join("setup.exe");
    let err = pack(&stub_path, &[], "1.2.3", MAGIC, &out).unwrap_err();
    assert!(
        format!("{err:#}").contains("its certificate table does not end the file"),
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
