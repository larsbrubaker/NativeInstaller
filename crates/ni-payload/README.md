# ni-payload

The files a self-extracting setup exe carries, and how they ride on it: part of
[NativeInstaller](https://github.com/larsbrubaker/NativeInstaller), a pure-Rust Windows installer
engine.

- `pack` appends a program's files to a setup stub as one LZMA2 stream, with a JSON manifest
  holding every file's size and SHA-256 and a 32-byte trailer marked with the product's 8-byte
  magic. Sign the exe afterwards; the payload survives Authenticode signing.
- `locate`, `verify`, `extract` and `copy_stub` find the payload again (signed or not) and check
  every byte before anything is written.
- `unpack` installs a setup's files into a folder from your own program, in-process: progress as
  a fraction of the bytes, a cancel flag checked every 64 KiB, and all or nothing (staged beside
  the folder, swapped in only once every file is verified).

Pure Rust (sha2, lzma-rust2, serde): no C, no Windows APIs, so `unpack` runs on macOS and Linux
too.

```rust
let manifest = ni_payload::unpack(
    &mut std::fs::File::open(&setup_exe)?,
    &ni_payload::RUST_APPS_MAGIC,      // or your product's own magic
    &install_dir,
    &mut |phase, fraction| println!("{phase} {:.0}%", fraction * 100.0),
    &cancel,                           // an AtomicBool another thread may set
)?;
```

Licensed under either of Apache License 2.0 or MIT, at your option.
