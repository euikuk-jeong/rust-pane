# rust-pane

A dual-pane desktop file manager for Windows and macOS, written in Rust with
[egui](https://github.com/emilk/egui) / eframe.

Inspired by the dual-pane workflow of Total Commander, with a modern UI.

**Status:** early skeleton. The app opens an empty window. No file features yet.

## Requirements

- Rust stable toolchain (installed via [rustup](https://rustup.rs)).
  `rust-toolchain.toml` selects stable plus `rustfmt` and `clippy`.
- Windows: MSVC build tools (Visual Studio Build Tools, "Desktop development with C++").
- macOS: Xcode Command Line Tools (`xcode-select --install`).

## Run

```sh
cargo run            # debug build
cargo run --release  # release build
```

## Check and test

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## Layout

```text
src/
├── main.rs        # entry point, window setup
├── app/           # UI state and screen composition
├── filesystem/    # file listing and operations (GUI-independent)
└── platform/      # OS-specific differences
```

Integration tests go in `tests/` when the first one is added.

## Platform support

| OS      | Build | Run | Notes |
|---------|-------|-----|-------|
| Windows | not verified yet | not verified yet | |
| macOS   | not verified yet | not verified yet | |
