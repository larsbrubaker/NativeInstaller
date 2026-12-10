// ni-setup's binary: an app's setup stub. It hardens where Windows loads DLLs from before
// anything else runs, then hands the app's identity (compiled in by build.rs from NI_SETUP_*) and
// the command line to `ni_setup::main`: the engine's install, upgrade or uninstall, or a demo page.
// Its build script gives it the app's icon, version resources and the administrator manifest.

// No console window behind the wizard (the engine logs to a file and reports in its window).
#![windows_subsystem = "windows"]

use std::process::ExitCode;

use ni_setup::Identity;

// `IDENTITY` (the checked NI_SETUP_* values) and `ICO` (the app's icon file's bytes).
include!(concat!(env!("OUT_DIR"), "/identity.rs"));

fn main() -> ExitCode {
    ni_installer::system::harden_dll_search();
    ExitCode::from(ni_setup::main(&IDENTITY, ICO, std::env::args().skip(1)))
}
