# ni-installer

A pure-Rust Windows installer engine, part of
[NativeInstaller](https://github.com/larsbrubaker/NativeInstaller). A product's setup exe is a
thin stub binary calling `ni_installer::run` with the product's `InstallerSpec`, with the files
packed onto it by [`ni-payload`](https://crates.io/crates/ni-payload).

- One exe installs, upgrades and, copied in as `uninstall.exe`, removes the product, with a
  three-page wizard drawn with agg-gui or none at all (`/SILENT`, `/VERYSILENT`).
- Never half installed: every new file is written beside the old one and verified, and only then
  swapped in; a failed swap puts the old files back.
- Elevated with care: the DLL search path is hardened first, and the app itself runs as the
  signed-in user, unelevated.
- Optional extras behind the spec: Start menu and desktop shortcuts, Apps & Features entry, file
  types and an Explorer thumbnail handler, a logon task, unattended updates, prerequisites.

No C or assembly anywhere in its dependency tree. See the
[repository README](https://github.com/larsbrubaker/NativeInstaller#readme) for how a product
adopts it.

Licensed under either of Apache License 2.0 or MIT, at your option.
