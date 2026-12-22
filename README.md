# NativeInstaller

A Windows installer engine in pure Rust: one setup exe that installs, upgrades and (as
`uninstall.exe`) removes a product, with a three-page wizard or none at all (`/SILENT`,
`/VERYSILENT`).

| Crate | What it is |
|-------|------------|
| `crates/ni-payload` | The payload appended to a setup stub: packed by the product's build step, located, verified and extracted by the engine, or unpacked into a folder by another program (`unpack`) |
| `crates/ni-installer` | The engine, a library: command line, install/upgrade/uninstall, the staged file swap, the logon task, unattended updates, registry, permissions, the wizard |
| `crates/ni-setup` | A tool, `publish = false`: the one setup stub of the rust-apps family's desktop apps, each app's identity fixed at build time from `NI_SETUP_*` ([below](#releasing-a-rust-apps-app)) |
| `crates/ni-pack` | A tool, `publish = false`: `ni-pack --stub <ni-setup.exe> --dir <folder> --version <v> --out <setup.exe>` packs a folder (and the Noto font's license) onto a stub |

## Payload format

A setup exe is the product's stub with a payload appended:

```text
[ stub exe ][ payload ][ trailer, 32 bytes ][ Authenticode signature, once signed ]
payload = manifest length (u32 LE) + manifest (JSON) + one LZMA2 stream
          holding every file's bytes, one after another, in manifest order
          + up to 7 zeros, so the trailer ends on an 8-byte boundary
trailer = magic (8 bytes) + format (u32 LE) + 0 (u32) + payload offset (u64 LE)
          + payload length (u64 LE)
```

- Windows runs the stub and ignores what follows it. The stub alone is the uninstaller.
- The **magic** is each product's own (`SMPSETUP`, say), passed to
  `ni_payload::pack` and `ni_payload::locate`: no product's installer mistakes another product's
  setup exe for its own.
- The manifest carries the SHA-256 (RustCrypto's `sha2`, pure Rust) of the stub and of every
  file. `verify` checks all of them before anything is touched, so a damaged download changes
  nothing.
- **Sign the setup exe after packing** (`signtool sign` on the packed file). signtool appends its
  certificate table after the trailer and points the PE security directory at it; `locate` reads
  that directory and looks for the trailer where the table starts (allowing up to 7 zeros of
  signtool's padding, for a setup exe packed before the trailer was aligned), and otherwise at
  the end of the file. The signature covers the payload: the Authenticode hash includes every byte
  after the last section. Signing also rewrites the header's CheckSum and security directory;
  `pack` stores the stub with both zeroed and `copy_stub` reads them as they were packed, so the
  uninstaller copied out of a signed setup exe is the packed stub. A setup exe packed before
  `pack` zeroed the CheckSum, from a stub whose linker set one, does not install once signed (its
  uninstaller no longer matches); one left unsigned still does. Pack it again with this version.
- **Sign the stub before packing** too, for a signed uninstaller (its UAC prompt then names the
  publisher). Its certificate table must end it, as signtool leaves it. `pack` keeps the stub's
  bytes, table and all, writes its CheckSum and security directory into the setup exe as zeros
  (so to signtool the setup exe is unsigned and gets a signature of its own) and records their
  values in the manifest (`stub_signature`); `copy_stub` writes them back, so `uninstall.exe` is
  the signed stub, byte for byte, its SHA-256 checked as before. An unsigned stub's manifest has
  no `stub_signature` and reads as it always did. Only the setup exe's own engine copies its stub
  out; the launcher's `unpack` and an installed update helper only locate and extract, so older
  ones handle a setup exe packed from a signed stub.
- One solid LZMA2 stream with a 64 MiB dictionary, so an exe and its `.pdb` compress against each
  other. Installing needs that much memory.
- Paths are relative with `/` separators; anything that could escape the install dir is refused.

## What the engine guarantees

- **Never half-installed.** Every new file is written beside the old one (`<name>.ni-new`) and
  verified; only then are the old ones swapped out, and a failed swap puts them back. A file still
  in use is renamed aside and deleted at the next restart.
- **Elevated, and careful about it.** The stub hardens the DLL search path first, before anything
  else runs. The uninstaller copies itself into a fresh admin-only `%TEMP%` folder before it runs
  elevated.
- **The app runs as one account, unelevated.** On a first install that is whoever is signed in to
  the desktop (never the administrator who approved the prompt); Setup records the account's SID
  under the product's HKLM key, and upgrades trust only that record. A logon Scheduled Task
  (`InteractiveToken`, `LeastPrivilege`, no time limit) starts the app at logon. Run as SYSTEM
  with no one signed in, Setup installs the program and reports the account steps as left to do.
  A desktop app (`no_logon_task`, below) has no task; its finish page starts it as a child of
  the desktop's shell, so as the signed-in user and unelevated, never from elevated Setup.
- **A private data folder**, for a product that has one. `%ProgramData%\...` is made, owned by the
  Administrators and limited to SYSTEM, the Administrators and the app's account (which cannot
  delete or rename the folder itself). A junction or link in place of the folder or its parent is
  refused. Uninstall leaves it, so a reinstall carries on. A product without one
  (`data_dir: None`) still has its account recorded.
- **Task Scheduler can hang**; every call has a 30 s limit, and after one timeout no more are made.
- **Everything is logged** (`%TEMP%\<Name>-setup-<when>.log`, or `/LOG=<file>`), and every error an
  operator must act on is shown on the wizard's last page.
- **An upgrade puts the app back.** Setup stops the running app first; a failed upgrade starts
  it again, and so does a successful one run with `/RESTARTAPPLICATIONS` (Inno Setup's name).
- Exit codes as Inno Setup's: 0 done, 1 could not start, 2 cancelled, 4 failed.

## Design

- `InstallerSpec` (`spec.rs`) is everything product-specific: names, the uninstall GUID, the
  install, data and registry locations, the task name, the payload magic, the fallback file list,
  the wording the engine's sentences need, the welcome page's lines, two callbacks, and the
  optional capabilities (`extras`, below). `post_install` is the product's own step, given an
  `Installing` (the install dir, the secured data folder, the version, the product's switches and
  its pages' choices; writing its first `config.toml`, say); `pre_uninstall` is
  optional and runs before the uninstaller changes anything. Nothing else in the engine names a
  product.
- `install.rs` and `uninstall.rs` are the steps. Everything they do outside the install dir and
  the data folder's files goes through the **`Platform` trait** (`platform.rs`): stopping and
  starting the app, the logon task, the recorded account, securing the data folder, shortcuts,
  the Apps & Features entry, deletes at restart, file types, a replaced installer's entry.
  `Host` implements it on Windows
  (`system/`, where all the crate's `unsafe` is); the tests run the real steps against a recording
  fake.
- `wizard/` is the agg-gui window: `model.rs` the pages and rules with no UI, `view.rs` the widget
  tree (tested headless), `mod.rs` the window and the worker thread, `plain.rs` the Windows message
  that offers a standard install or uninstall when the window can't open (no graphics device). The
  window's font, Noto Sans, is compiled in.

## Optional capabilities (`extras`)

`InstallerSpec::extras` (`extras.rs`) turns on what not every product needs; `Extras::default()`
turns everything off:

| Field | What it does |
|-------|--------------|
| `prerequisites` | Third-party installers under `prerequisites/` in the payload (`prerequisites.rs`): unpacked into an admin-only scratch folder (never the install dir or its record), each run when its marker file is missing, with its silent arguments, in its own folder, in a job object stopped after 5 minutes. A failure is reported, not fatal. |
| `switches`, `check_switches` | The product's own `/NAME=value` switches (`/CONFIG=`), claimed from the command line (`Args::claim`), checked before Setup changes anything (an `Err` is shown and Setup exits 1), and handed to `post_install` (`Installing::switches`). |
| `pages` | The product's own wizard pages between the welcome page and the progress page (`wizard/pages.rs`, the `ProductPages` trait): the engine keeps the window, header, Back / Next / Cancel and the question sheet; the pages give the titles, their content, where Next and Back go, their questions, and what was chosen (`Chosen`: the desktop shortcut, and `Choices` for `post_install`). Slow work runs on the product's own thread and is taken in by `poll`. |
| `choose_dir` | The welcome page's install folder is a box on a first install (an empty one is refused). |
| `window_size`, `window_icon` | The wizard window's size (for taller product pages) and icon. |
| `supervisor` | A program in the install dir that starts the app and starts it again when it dies (a watcher). The logon task, the shortcuts and so the restart after an upgrade run it instead of the app exe, and Setup stops it before the app exe so it cannot restart the app in between. A running supervisor counts as the app running, so a Setup run while it waits to restart a crashed app starts the app again afterwards. The app exe still names everything else and is what the update helper looks for to tell whether the app runs. |
| `launch_through` | A `System32` program that runs the app with its quoted path, for the logon task and the shortcuts (`conhost.exe`, for a console app). |
| `also_stop` | More programs to stop after the app exe (what the app keeps running). |
| `writable_dirs` | Folders under the install dir the app writes in: made, and they and the install dir opened to `BUILTIN\Users` (Modify) through a handle that refuses a junction. Off, the install dir stays read-only for users. |
| `obsolete_files` | Another installer's leftovers in the install dir, removed on install (Inno Setup's `unins000.*`). |
| `uninstall_files`, `uninstall_dirs` | What the app leaves in the install dir that the uninstaller removes too. |
| `start_menu_direct` | The app's shortcut goes straight into the Start menu's Programs folder, so Start lists the app itself with its icon, and there is no "Uninstall" shortcut (Apps & Features removes the app). Off, both go in a folder named after the app, which Start lists as a closed folder. An upgrade from either layout removes the other's shortcuts. |
| `entry_icon`, `shortcut_icon` | The Apps & Features entry's icon (default: the uninstaller's) and the app shortcuts' (default: the app exe's). |
| `update` | Unattended updates (below): the update task's name, the product's first version with them (`min_version`), and `find`, which says which build to install. Not with `writable_dirs`, nor with `no_logon_task` (the task runs for the logon task's account and restarts the app through it). |

### Unattended updates

An app that runs unelevated and downloads its own updates still needs an elevated Setup to
install them. With `update` set, Setup registers a second Scheduled Task (`update_task.rs`) for
the app's account (its recorded SID) next to the logon task: it runs the installed
`uninstall.exe /APPLYUPDATE` as SYSTEM, only when asked (no trigger), one at a time, for at most
an hour, and its security descriptor gives the Administrators and SYSTEM full control and the
app's account read and run only (`D:(A;;FA;;;BA)(A;;FA;;;SY)(A;;FRFX;;;<SID>)`), so that account
can change neither what it runs nor as whom. The app installs an update by running the task
(`schtasks /Run /TN "<name>"`), which passes it nothing. Uninstall removes the task.

The program the task runs must be one only administrators can change. Before any file goes in,
Setup makes the install folder admin-only (owned by the Administrators; full control for SYSTEM,
the Administrators and TrustedInstaller; read and run for Users; nothing passed down from the
folder above, so `/DIR=C:\SampleApp` under `C:\`'s "Authenticated Users: Modify" is as safe as
Program Files). Before registering the task it checks `uninstall.exe`, the folder and every
folder above it (`admin_only.rs`): no junction or link on the path; no owner but SYSTEM, the
Administrators or TrustedInstaller; and no one else allowed to change the program or its folder,
or to delete, rename or take over a folder above it. If that fails, the task is not registered,
one an earlier install left is removed, and the operator is told. `update` together with
`writable_dirs` (which opens the install folder to every user), or with `no_logon_task` (no
logon task, so no account to register the update task for and no task to restart the app
through), is a setup built wrong: Setup does not start.

The helper (`apply_update.rs`) works in a new admin-only folder in SYSTEM's `%TEMP%`
(`<app>-update-<uuid>`: its log `update.log`, made new, and Setup's `setup.log`) and trusts
nothing the app's account can write:

1. The product's `find` (run as SYSTEM) says which build to install, from a source that account
   cannot change, and where the app left it (inside the product's data folder): the product's
   own server, say, asked at one of its built-in addresses only, for the version, SHA-256 and
   size it publishes.
2. The version must be plain (letters, digits, `.`, `_`, `-`), not the one installed, and not
   older than `min_version`, the product's first that installs updates by itself (an older
   Setup would leave the task running an uninstaller that does not know `/APPLYUPDATE`).
3. The installer is opened only inside the data folder, by plain names, with no junction or link
   on the way, as a client a named pipe's server cannot impersonate, read only with no one else
   writing, and only if the open handle is a file on disk whose resolved path is the one named
   (`system/staged_file.rs`). Every way that fails reads the same: "can't read the downloaded
   installer". It is copied into the work folder, and the copy is checked: its size, its
   SHA-256, and that its payload is this product's setup for that version. Only the checked copy
   runs.
4. Steps 1 to 3 must be done within 5 minutes of the helper starting (the product's question and
   the copy run on threads that are given up on then); otherwise Setup does not run. The app's
   own wait for the installer is longer (10 minutes, say), so Setup never
   stops an app that has stopped waiting for it.
5. The copy runs `/VERYSILENT /RESTARTAPPLICATIONS /LOG=<work>\setup.log` for at most 45
   minutes. However Setup ends, the helper then starts the app through its logon task if it is not
   running within 20 seconds.
6. The result goes to HKLM: `UpdateResult` under the product's key, a JSON
   `{"version", "installed", "detail", "at", "log"}` that the app reads (`detail` is a few words
   for its screen; `at` tells two results apart). Never a file in the data folder, where the
   app's account could plant a link for SYSTEM to write through.
7. The copy is removed; the work folder keeps the two logs. The helper exits 0 when the update
   installed, 4 when not.

A desktop app, started by its user rather than running all day, adds these:

| Field | What it does |
|-------|--------------|
| `no_logon_task` | No logon Scheduled Task: an install registers none and removes one an earlier install left under `task_name` (uninstall still removes it too). The finish page's "Start <app> now" (ticked; a `/SILENT` or `/VERYSILENT` install starts nothing) starts the app as a child of the desktop's shell (Explorer), so as the signed-in user, unelevated, in that user's environment; with no one signed in it is not started. A failed upgrade restarts it the same way. Without a data folder no account is recorded, as nothing would use it. |
| `file_types` | `FileType { extension: ".sdoc", prog_id: "SampleDraw.sdoc", description: "SampleDraw Document" }`s, registered for every user under `HKLM\SOFTWARE\Classes`: the ProgID's name, its icon (the app exe's first) and its open command (`"<app exe>" "%1"`), and the ProgID as a value in `.<ext>\OpenWithProgids`. Explorer is told (`SHChangeNotify`). The uninstaller removes the ProgID's key and that one value, never the extension's key or another app's value. |
| `obsolete_dirs` | Folders another installer left in the install dir (`plugins`, `OldData`): on every install, every file in them this install did not put there goes, then the folders left empty. Links and junctions are never followed. |
| `previous_entry` | The Apps & Features key name of the installer this one replaces (an Inno Setup `{GUID}_is1`): removed on install from HKLM, its 32-bit view and HKCU. Its uninstaller is never run. |
| `previous_shortcuts` | That installer's shortcuts, `(Folder::Programs, r"SampleDraw\SampleDraw.lnk")` or `(Folder::Desktop, ...)`: `.lnk` files only, removed on install before this install adds its own, with their folder when left empty. |
| `finish_note` | A line on the finish page under "Start <app> now" (where the user finds the app). With `no_logon_task` the pages also use a desktop app's words: "Upgrade <app>" / "From <old> to <new>" and an Upgrade button, "<app> <version> for this PC." while installing, "<app> is installed" / "Version <v> is ready to use." with the log's path at the bottom of the finish page. |
| `side_panel` | The side-panel look (`side_panel.rs`, `wizard/side_view.rs`): a picture per page down the window's left edge (`Picture::from_png(bytes)?.at(x, y, w, h).with_opacity(o)`, decoded with the pure-Rust `png` crate), the product's mark and wordmark over it, and the page in the column to its right in the product's `PageColors`. Off, the engine's own look is unchanged, pixel for pixel (`wizard/look_tests.rs`). |

For a product's own pages, `wizard::window_tree` builds the window's widget tree exactly as the
window draws it, so the product's headless tests lay its pages out inside the engine's header and
buttons; and `wizard::demo` shows a wizard the product set up on any page with nothing behind it
(Install and Uninstall pretend), with an optional screenshot (a product's stub can run it from a
switch such as `/DEMO=<page> /SCREENSHOT=<png>`).

## How a product adopts it

1. **Submodule** this repo at the product's repo root:
   `git submodule add https://github.com/larsbrubaker/NativeInstaller.git NativeInstaller`.
   After a clone: `git submodule update --init`.
2. **Path dependencies**, and keep the submodule out of the product's workspace (Cargo would
   otherwise make the path dependencies members of it):

   ```toml
   [workspace]
   exclude = ["NativeInstaller"]
   ```
   ```toml
   ni-installer = { path = "../../NativeInstaller/crates/ni-installer" }
   ni-payload = { path = "../NativeInstaller/crates/ni-payload" }   # in the xtask
   ```
3. **A spec**: the product's installer crate builds its `InstallerSpec` (`version` from its own
   `CARGO_PKG_VERSION`; `extras: Extras::default()` unless it needs a capability above). Its tests
   pin the values that must never change (the uninstall GUID, the registry key, the task name, the
   magic).
4. **A thin stub binary** in the product's repo. Its `main` calls
   `ni_installer::system::harden_dll_search()` first, then
   `ni_installer::run(spec, Args::parse(std::env::args().skip(1)))`. Its `build.rs` embeds the
   product's icon and version resources and links an administrator manifest into the binary only
   (`cargo:rustc-link-arg-bins`, with `/DEPENDENTLOADFLAG:0x800`); give the binary `test = false`.
5. **A pack step** (`cargo xtask installer`): build the release binaries, then
   `ni_payload::pack(stub, files, version, &MAGIC, out)` with the product's magic.
6. **Ship the font's license**: the setup exe and `uninstall.exe` carry Noto Sans, so the payload
   includes `Noto-LICENSE-OFL.txt` (SIL OFL 1.1; a copy is in `crates/ni-installer/assets/fonts`).
7. **Link the C runtime statically** in the product's `.cargo/config.toml`. The setup exe is the
   first program run on a fresh PC, which may not have the Visual C++ redistributable:

   ```toml
   [target.'cfg(all(windows, target_env = "msvc"))']
   rustflags = ["-C", "target-feature=+crt-static"]
   ```

   This workspace's own `.cargo/config.toml` cannot do it for the product: rustflags come from
   the configuration of the directory cargo runs in (the product's), not from a dependency. (It
   does it for what is built here, `ni-setup`.) A `RUSTFLAGS` environment variable replaces
   them, so a build with it set must add the flag itself.

The release profile here (line tables kept, nothing stripped, `panic = "unwind"`) applies only
when this workspace builds on its own; a product's own profile governs its setup exe.

## Installing from your own program

A program that downloads a product's setup exe (a launcher, say) can install its files itself,
in-process, with no wizard and no second process. `ni-payload` is pure Rust with no Windows
dependencies, so this works on macOS and Linux too. The setup exe must be a seekable file, so
save a download to disk first:

```rust
let manifest = ni_payload::unpack(
    &mut std::fs::File::open(&setup_exe)?,
    &MAGIC,                           // the product's magic
    &apps.join(id).join(version),     // the folder to install into
    &mut |phase, fraction| reporter.report(phase, Some(fraction)),
    &cancel,                          // an AtomicBool another thread may set
)?;
println!("installed {}", manifest.app_version);
```

- **Files only.** It writes the payload's files into the folder and nothing else: no
  `uninstall.exe`, shortcuts, registry entries, Apps & Features entry, logon task or data folder.
  Deleting the folder removes the install.
- **All or nothing.** Files go to `<dir>.ni-staging` beside the folder, each checked against its
  size and SHA-256 as it streams, and only then replace the folder (an existing one is moved to
  `<dir>.ni-old` and deleted once the new one is in). A damaged download, an I/O error or a
  cancel removes the staging folder and leaves the folder as it was. A crash mid-swap (a
  `<dir>.ni-old` and a `<dir>.ni-staging` with no folder) is undone first: the old folder is put
  back. A `<dir>.ni-old` without a staging folder is only a leftover, and is removed. This
  holds for errors and cancels, not for power loss: nothing is synced to disk.
- **One call per folder at a time.** Two calls for the same folder share its staging folder and
  spoil each other's files. `unpack` does not lock; the caller must not overlap them.
- **Progress** is `("Unpacking", fraction)`: the share of all the files' bytes written, from 0.0
  to 1.0, every 64 KiB. The cancel flag is checked as often.
- **Errors** are `UnpackError` (`#[non_exhaustive]`): `Cancelled`, `NotASetup` (no payload under
  this magic: the wrong file, another product's setup, or a download cut short) or `Failed` (the
  reason as text). Its `Display` is a short sentence to show the user.

### The rust-apps family

The apps of [rust-apps](https://github.com/larsbrubaker/rust-apps) share one magic,
`ni_payload::RUST_APPS_MAGIC` (`RUSTAPPS`), so the family's launcher can unpack any of them. An
app's release ships its Windows setup exe beside its zip, named
`<app>-<version>-windows-x86_64-setup.exe` (beside `<app>-<version>-windows-x86_64.zip`); the
launcher installs from the setup exe when a release has one and from the zip otherwise.

### Releasing a rust-apps app

A desktop app of the family writes no installer code of its own. Its `.github/workflows/release.yml`
calls this repo's reusable workflow, `.github/workflows/rust-app-release.yml` (its inputs are
listed at the top of that file):

```yaml
name: Release

on:
  push:
    tags: ["v*"]
  workflow_dispatch:

permissions:
  contents: write

jobs:
  release:
    uses: larsbrubaker/NativeInstaller/.github/workflows/rust-app-release.yml@main
    with:
      name: Notewell
      id: notewell
      package: notewell-native
      bin: notewell
      siblings: agg-gui agg-rust tess2-rust     # cloned beside the app for its [patch] paths
      ico: assets/icon/notewell.ico
      png: assets/icon/notewell-1024.png
      # The app's own Apps & Features key: made once per app ([guid]::NewGuid()), never changed.
      uninstall-guid: "{6B1E5A0C-3F2D-4C8E-9A71-2D5E8F4B0C13}"
      linux-packages: libgtk-3-dev
```

A `v*` tag (which must match the package's version) builds and publishes a release with
`<id>-<version>-linux-x86_64.tar.gz`, `<id>-<version>-windows-x86_64.zip`,
`<id>-<version>-windows-x86_64-setup.exe` and `<Name>-<version>-macos-universal.zip`; a manual
run only keeps them as workflow artifacts. `platforms: macos` builds one platform only.
`source-archive: true` adds `<id>-<version>-source.tar.gz`, the committed source with its
submodules' files (`scripts/source-archive.sh`), for an app that must ship its source next to the
binary, such as one that links an LGPL library in statically.

**Crash reports.** An app that uses the
[crash-report](https://github.com/larsbrubaker/crash-report-rust) crate passes its CrashReporter
ingest key, a repository secret, with `secrets: { CRASH_REPORTER_KEY: ${{ secrets.CRASH_REPORTER_KEY }} }`
beside `with:`. The key is then compiled into the release build only; the build carries line
tables; and `scripts/upload-symbols.sh` sends each binary's Breakpad symbols (made by `dump_syms`
from the PDB, the two macOS dSYMs, or the Linux ELF, which is stripped afterwards) to the service,
which names the raw frames crash reports carry. No debug information ships.

Every package carries the same third-party notices, chosen in one place,
`scripts/add-notices.sh`: for an app that uses agg-gui, `agg-gui-THIRD_PARTY_NOTICES.md` and
agg-gui's font licenses (`FontAwesome-`, `Noto-` and `NotoSansSymbols2-LICENSE-OFL.txt`). An app
that already ships one of those names with the same text keeps its copy, and one with a different
text gets agg-gui's beside it as `agg-gui-<name>`.

The Windows app exe is built with the C runtime linked statically, as the setup exe is (a fresh
PC may not have the Visual C++ redistributable): the workflow sets
`CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS=-C target-feature=+crt-static` for that build.
Cargo joins it to an app's own `target.<triple>.rustflags` and `target.'cfg(...)'.rustflags`, but
it replaces an app's `build.rustflags`, and a `RUSTFLAGS` variable replaces it in turn: an app
with either must put the flag there itself.

The pieces it uses, each runnable by hand:

- **`ni-setup`**, the setup stub: one source for every app, a desktop app's `InstallerSpec`
  (installed in `Program Files\<name>`, no logon task, the finish page's "Start <name> now",
  Start menu and desktop shortcuts, an Apps & Features entry with the app's icon, no data folder,
  `RUST_APPS_MAGIC`). The app's identity is read when it is built, from `NI_SETUP_NAME`,
  `NI_SETUP_ID`, `NI_SETUP_EXE`, `NI_SETUP_PUBLISHER` (default `Lars Brubaker`),
  `NI_SETUP_VERSION`, `NI_SETUP_GUID` and `NI_SETUP_ICON` (the `.ico`'s absolute path), and
  optionally `NI_SETUP_START_MENU` (`direct` for `start_menu_direct`, above); the build fails
  naming any that is missing or wrong. Its build script writes the icon and version
  resources as a `.res` file in plain Rust (no rc.exe) for the linker, with the administrator
  manifest and `/DEPENDENTLOADFLAG:0x800`. The binary needs the `stub` feature:

  ```powershell
  $env:NI_SETUP_NAME = "Notewell"; $env:NI_SETUP_ID = "notewell"; $env:NI_SETUP_EXE = "notewell.exe"
  $env:NI_SETUP_VERSION = "0.1.0"; $env:NI_SETUP_GUID = "{...}"; $env:NI_SETUP_ICON = "C:\...\notewell.ico"
  cargo build --release -p ni-setup --features stub
  ```

  `ni-setup.exe /DEMO=<page> /SCREENSHOT=<png>` shows a wizard page (`welcome`, `upgrade`,
  `working`, `finished`, `uninstall`) with nothing behind it and saves it. The exe asks to be
  elevated like any setup exe; to look at pages without that, run it with the environment
  variable `__COMPAT_LAYER=RunAsInvoker`. From Git Bash, write the switches with `-`
  (`-DEMO=welcome -SCREENSHOT=<png>`): it rewrites an argument starting with `/` into a path, and
  the stub then sees no demo switch and says it is a setup program without its files.
- **`ni-pack`**: `ni-pack --stub ni-setup.exe --dir <folder of the app's files> --version <v>
  --out <setup.exe>` packs the folder onto the stub with `RUST_APPS_MAGIC` (`--magic` for
  another) and adds `Noto-LICENSE-OFL.txt`. `ni-pack --uninstaller <setup.exe> --out <file>`
  checks a setup exe's whole payload and writes out the uninstaller it would install.
- **`scripts/package-macos.sh`**: builds `<Name>.app` (universal, ad-hoc signed) and its zip; its
  options are at the top of the file.

### Signing the Windows packages

With `sign-windows: true` the workflow Authenticode-signs the app exe and the setup stub (before
they are zipped and packed, so the zip and the installed app carry the signed exe, and the
installed `uninstall.exe` is the signed stub) and the setup exe (after packing, so the signature
covers the payload), with Microsoft's
[Azure Artifact Signing](https://learn.microsoft.com/azure/artifact-signing/overview) (formerly
Trusted Signing). Microsoft keeps the key and GitHub logs in to Azure with OIDC without a
long-lived client secret. The certificate is in the publisher's own name. It does not clear
SmartScreen at once: reputation builds up as signed files are downloaded, and it stays with that
identity across apps and versions.

Signing runs in the `windows-package` job, which only signs, zips and packs what the `windows` job
built: no build script from the app's dependencies runs while the Azure login is live. Each file
is timestamped, so its signature stays valid after the short-lived certificate expires. Before
uploading, the job writes out the uninstaller the signed setup exe would install
(`ni-pack --uninstaller`) and checks the signatures of the app exe, the setup exe and that
uninstaller.

**Once, in Azure** (individual developers must be in the US or Canada; the subscription's billing
account must be of type Individual, its name and address matching a government ID):

```bash
az login
az provider register --namespace Microsoft.CodeSigning
az extension add --name artifact-signing
az group create -n rust-apps-signing -l westus2
az artifact-signing create -n <account> -g rust-apps-signing -l westus2 --sku Basic
account_id="$(az artifact-signing show -n <account> -g rust-apps-signing --query id -o tsv)"
az role assignment create --assignee <your sign-in> --role "Artifact Signing Identity Verifier" --scope "$account_id"
```

Then, in the Azure portal, the account's **Identity validations**: Individual, **New identity**,
Public, and verify with Microsoft Authenticator. Once it is Completed, the certificate profile and
the app registration GitHub logs in as, allowed to sign with that profile only:

```bash
az artifact-signing certificate-profile create -g rust-apps-signing --account-name <account> \
  -n <profile> --profile-type PublicTrust --identity-validation-id <id from the portal>
app_id="$(az ad app create --display-name rust-apps-github-signing --query appId -o tsv)"
az ad sp create --id "$app_id"
az role assignment create --assignee "$app_id" --role "Artifact Signing Certificate Profile Signer" \
  --scope "$account_id/certificateProfiles/<profile>"
```

**Once per app repo**, `SIGNING_APP_ID=$app_id scripts/windows-signing-repo.sh <repo>...` adds
the repo's federated credential (subject `repo:<owner>/<repo>:environment:windows-signing`), its
`windows-signing` environment (deployable from `v*` tags and `main` only) and that environment's
three `AZURE_*` secrets. An app registration holds at most 20 federated credentials. Then the
app's `release.yml`:

```yaml
permissions:
  contents: write
  id-token: write          # the Azure login

jobs:
  release:
    uses: larsbrubaker/NativeInstaller/.github/workflows/rust-app-release.yml@main
    with:
      # ...
      sign-windows: true
      windows-signing-endpoint: https://wus2.codesigning.azure.net  # West US 2 example
      windows-signing-account: <account>
      windows-signing-profile: <profile>
```

A manual run from `main` signs too, so try one before tagging a release.

## Gates

`cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and
`cargo test --workspace`, on Windows (`.github/workflows/ci.yml`). Some permission tests have
ELEVATED-ONLY branches that run only on the elevated CI runner. Every `.rs` file starts with a
header comment and stays under 800 non-empty lines (a product's own file-compliance gate may also
scan this submodule).

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without
any additional terms or conditions.
