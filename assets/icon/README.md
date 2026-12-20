# App icon

`icon.svg` (64 px and up) and `icon-small.svg` (16–48 px, fewer and
thicker shapes) are the sources. Everything else here is rendered from them
on a square canvas, cropped with these SVG `viewBox` values:

| Output | Sizes | Source | viewBox | Margin left/right |
|---|---|---|---|---|
| `rust-pane.icns` (macOS) | 16, 32 | small | `-64.62 -64.62 1153.24 1153.24` | Apple grid: 100/1024 |
| `rust-pane.icns` (macOS) | 64–1024 | large | `-24.86 -24.86 1073.72 1073.72` | Apple grid: 100/1024 |
| `rust-pane.ico` (Windows) | 16–48 | small | `-15.25 -15.25 1054.5 1054.5` | 6% (1–3 px) |
| `rust-pane.ico` (Windows) | 64–256 | large | `52.43 52.43 919.15 919.15` | 3% |
| `icon-1024.png` | 1024 | large | as macOS | |
| `icon-256.png` (window icon) | 256 | large | as Windows | |

The picture is a landscape window (large: 864 × 680 on the 1024 canvas,
small: 928 × 704). ICO and ICNS hold PNG images (Windows Vista+, macOS
10.7+). `tests/icon.rs` checks the files are well formed.
