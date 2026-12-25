# rust-pane

A dual-pane desktop file manager for Windows and macOS, written in Rust with
[egui](https://github.com/emilk/egui) / eframe.

Inspired by the dual-pane, keyboard-first workflow of Total Commander, with a
modern UI. The interface is in Korean.

**Status:** 0.x, in active development — basic file management (browse,
select, copy, move, rename, delete, new folder), tabs per pane, right-click
menus (with the Windows Explorer menu), preview (Markdown and HTML rendered,
JSON as a tree), list/thumbnail views, multi-rename, file search and settings
import/export. See [CHANGELOG.md](CHANGELOG.md) for each version.

## Download

Get the files from [Releases](https://github.com/euikuk-jeong/rust-pane/releases).

| OS | File | Install |
|----|------|---------|
| Windows 10/11 (64-bit) | `rust-pane-<version>-windows-x86_64.zip` | Unzip, run `rust-pane.exe` |
| macOS 11+ (Apple Silicon and Intel) | `rust-pane-<version>-macos-universal.dmg` | Open, drag `rust-pane` to `Applications` |

The `.zip` for macOS holds the same app.

### Opening an unsigned app

Releases are not code-signed or notarized yet. The OS warns on the first
start; after that the app opens normally.

- **Windows** — SmartScreen shows "Windows protected your PC": click
  **More info**, then **Run anyway**.
- **macOS** — the first open is blocked. Open **System Settings → Privacy &
  Security**, click **Open Anyway** next to rust-pane, and open it again.
  Or, in Terminal:

  ```sh
  xattr -dr com.apple.quarantine /Applications/rust-pane.app
  ```

## Keys

Keyboard first, mouse fully supported. `Cmd` on macOS, `Ctrl` on Windows.
Press `F1` in the app for the full list.

| Key | Action |
|-----|--------|
| `Tab` | Switch pane |
| `Enter` / `Alt+↑` (mac `Option+↑`, `Cmd+↑`) | Open / parent folder |
| `Space`, `Insert`, `Shift+↑/↓` | Select |
| `←/→` | Command field (list and thumbnail views: at the first or last column). `Enter` runs the command in a terminal in the folder, `Esc`/`↑`/`↓` go back. The button beside the field lists the last 20 commands |
| Typing letters | Quick search (Korean initial consonants too) |
| `F3` | Preview text or image in its own window. Markdown and HTML open rendered (no scripts, styles or images), JSON as a folding tree (arrow keys, `+`/`-` all); `M` shows the source. In text `W` wraps, `L` shows line numbers, `Cmd/Ctrl+F` finds |
| `F4` | Open in an external app (see below) |
| `F5`, `Cmd/Ctrl+R` | Refresh |
| `F6` / `Shift+F6` | Copy / move to the other pane |
| `F2` | Rename in place |
| `Ctrl+F1` (mac `Cmd+Option+S`) | Show / hide the sidebar |
| `Ctrl+M` | Multi rename (physical `Ctrl` on macOS too) |
| `Alt+F7`, `Cmd/Ctrl+F` | File search. In its window (mac `Option`): `Alt+F` name, `Alt+T` contents, `Alt+↓` past searches, `Enter`/`Alt+S` search, `Alt+L` results to a new tab |
| `F7` | New folder |
| `F8`, `Delete` / `Shift+Delete` | To trash / delete permanently |
| `Cmd/Ctrl+C`, `X`, `V` | Copy, cut, paste files (on Windows also to and from Explorer; on macOS inside the app only) |
| `Alt+Shift+Enter` | Folder size |
| `Alt+D` | Edit the path (`↓` suggests folders, `Tab` goes to the other pane) |
| `Cmd/Ctrl+1`, `2`, `3` | Details, list, thumbnail view (per tab) |

### External apps (`F4`)

`F4` opens the selected files in the OS default app. To pick apps by
extension, use ⚙ → "F4 연결 앱…" (F4 apps). Program arguments can be set only
in `config.toml` (Windows `%APPDATA%\rust-pane`, macOS
`~/Library/Application Support/rust-pane`), edited while the app is closed:

```toml
[external_apps]
# For every extension not listed below (leave out for the OS default app).
default = { program = "C:/Program Files/Notepad++/notepad++.exe" }

[[external_apps.apps]]
extensions = ["jpg", "png"]
program = "C:/Program Files/IrfanView/i_view64.exe"
args = ["%P"]
```

`%P` is the file paths: an argument that is exactly `%P` becomes one
argument per file, and an argument containing `%P` is repeated for each file.
Without `%P`, the paths go last. Files that use the same app open in one start.
On macOS a `.app` program runs as `open -a <app> <files>`. Give the full path
of the program: on Windows a `.cmd` or `.bat` file is not found by name.

### Multi rename (`Ctrl+M`)

Renames the selected files and folders (or the cursor entry) by rules, with a
live preview of every new name. Masks: `[N]` name, `[N2-5]` its characters
2 to 5, `[E]` extension, `[C]` counter (start, step, digits), `[P]` parent
folder, `[Y]` `[M]` `[D]` `[h]` `[m]` `[s]` modified time, `[[` a literal `[`.
Then search/replace (plain text or a regular expression with `$1`), then
letter case for the name and the extension. Nothing runs while two new names
clash, a name is taken or not allowed. Swaps (`a` ↔ `b`) work. The last run
can be undone from the window until the app closes. Presets are saved in
`config.toml`.

### File search (`Alt+F7`)

Searches below a start folder by name (wildcards such as `*.rs;*.toml`, or a
regular expression), contents (text or a regular expression; encoding detected,
binary files skipped), depth, hidden files, files or folders only, size and
modified date. Symbolic links are not followed. Results appear as they are
found; `Enter` shows one in the active pane, `F3`/`F4` preview or open it.
**Feed to list** opens the results in a new tab, named by their path from the
start folder, where copy, move, rename (`F2`, `Ctrl+M`), delete, preview and
drag work on the real files. Nothing can be copied into it.
With folders selected, only those folders are searched (selected files are left
out); untick the box in the window, or change the start folder, to search all.

`F7` starts the new folder name from the folder under the cursor.

## Build from source

- Rust stable toolchain (installed via [rustup](https://rustup.rs)).
  `rust-toolchain.toml` selects stable plus `rustfmt` and `clippy`.
- Windows: MSVC build tools (Visual Studio Build Tools, "Desktop development with C++").
- macOS: Xcode Command Line Tools (`xcode-select --install`).

```sh
cargo run            # debug build
cargo run --release  # release build
```

macOS app bundle (universal), as the release workflow makes it:

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo build --release --target aarch64-apple-darwin
cargo build --release --target x86_64-apple-darwin
packaging/macos/package.sh 0.1.0   # → dist/*.dmg, dist/*.zip
```

## Check and test

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo test --lib trash -- --ignored   # uses the real Recycle Bin / Trash
```

## Layout

```text
src/
├── main.rs        # entry point, window setup (thin launcher)
├── lib.rs         # library target, reachable from tests/
├── app/           # UI state and screen composition
├── config.rs      # settings file (TOML, OS config dir)
├── filesystem/    # file listing and operations (GUI-independent)
└── platform/      # OS-specific differences
tests/             # integration tests (Unicode names, long paths)
packaging/         # macOS bundle files, release notes footer
assets/icon/       # app icon: SVG sources and the rendered .png/.ico/.icns
build.rs           # Windows: puts the icon into the .exe
```

## Releases and versions

[Semantic Versioning](https://semver.org), 0.x for now: a minor version per
milestone (0.2.0, 0.3.0, …), a patch version for fixes. To release:

1. Set `version` in `Cargo.toml` and add its section to `CHANGELOG.md`.
2. Push tag `vX.Y.Z` on `main`. The release workflow builds Windows and macOS
   files and creates a **draft** release with them.
3. Check the files on real machines, then publish the draft on GitHub.

## Platform support

| OS      | Build | Run |
|---------|-------|-----|
| Windows | CI (x86_64) | manual check before each release |
| macOS   | CI (universal) | manual check before each release |

CI runs `fmt`, `clippy` and `test` on Linux, Windows and macOS for every pull
request. Linux is a development build target only, not a supported platform.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
