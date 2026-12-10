// ni-setup's build script. With the `stub` feature (the binary's), it reads the app's identity
// from the NI_SETUP_* environment variables and checks it (src/identity.rs: the build fails naming
// every one missing or wrong), then:
// - writes `$OUT_DIR/identity.rs`, the checked values as a constant and the `.ico` compiled in,
//   which src/main.rs includes;
// - on Windows MSVC, writes the app's icon and version resources as a `.res` file in plain Rust
//   (src/resources.rs) and hands it to the linker, and links into the binary alone an
//   administrator manifest, so Windows asks to elevate before Setup runs (it writes Program Files
//   and HKLM), and `/DEPENDENTLOADFLAG:0x800`, so the DLLs Windows loads before `main` come only
//   from System32 (a setup exe is run from a Downloads folder, where a planted DLL would otherwise
//   load elevated). The linker builds the manifest itself (`/MANIFEST:EMBED`); nothing runs rc.exe
//   or mt.exe.
// Without the feature (the workspace's own builds and tests) it does nothing.

use std::path::PathBuf;

// The build script uses part of each: the library uses (and tests) the rest.
#[allow(dead_code)]
#[path = "src/identity.rs"]
mod identity;
#[allow(dead_code)]
#[path = "src/resources.rs"]
mod resources;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/identity.rs");
    println!("cargo:rerun-if-changed=src/resources.rs");
    for (name, _) in identity::VARS {
        println!("cargo:rerun-if-env-changed={name}");
    }
    if std::env::var_os("CARGO_FEATURE_STUB").is_none() {
        return;
    }
    if let Err(problem) = stub() {
        // A build script reports failure by exiting non-zero; Cargo shows stderr.
        eprintln!("{problem}");
        std::process::exit(1);
    }
}

fn stub() -> Result<(), String> {
    let (identity, icon) = identity::from_env(|name| std::env::var(name).ok())?;
    println!("cargo:rerun-if-changed={}", icon.display());
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").ok_or("OUT_DIR is not set")?);
    let constants = format!(
        "/// The app this stub installs, from NI_SETUP_* when it was built.\n\
         const IDENTITY: Identity = {};\n\
         /// The app's icon file, for the wizard window's icon.\n\
         const ICO: &[u8] = include_bytes!({:?});\n",
        identity.to_rust(),
        icon.display().to_string()
    );
    let generated = out_dir.join("identity.rs");
    std::fs::write(&generated, constants)
        .map_err(|e| format!("writing {}: {e}", generated.display()))?;

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return Ok(());
    }
    let ico = std::fs::read(&icon).map_err(|e| format!("reading {}: {e}", icon.display()))?;
    let version = identity::numeric_version(&identity.version)
        .ok_or_else(|| format!("{:?} is not a version", identity.version))?;
    let description = format!("{} Setup", identity.name);
    let internal = format!("{}-setup", identity.id);
    let original = format!("{internal}.exe");
    let copyright = format!("Copyright \u{a9} {}", identity.publisher);
    let strings = [
        ("CompanyName", identity.publisher.as_str()),
        ("FileDescription", description.as_str()),
        ("FileVersion", identity.version.as_str()),
        ("InternalName", internal.as_str()),
        ("LegalCopyright", copyright.as_str()),
        ("OriginalFilename", original.as_str()),
        ("ProductName", identity.name.as_str()),
        ("ProductVersion", identity.version.as_str()),
    ];
    let res = resources::res_file(&ico, version, &strings)
        .map_err(|e| format!("NI_SETUP_ICON {}: {e}", icon.display()))?;
    let res_path = out_dir.join("ni-setup.res");
    std::fs::write(&res_path, res).map_err(|e| format!("writing {}: {e}", res_path.display()))?;
    // The linker takes a compiled resource file as an input, as it takes an object file.
    println!("cargo:rustc-link-arg-bins={}", res_path.display());
    for arg in [
        "/MANIFEST:EMBED",
        "/MANIFESTUAC:level='requireAdministrator' uiAccess='false'",
        "/DEPENDENTLOADFLAG:0x800",
    ] {
        println!("cargo:rustc-link-arg-bins={arg}");
    }
    Ok(())
}
