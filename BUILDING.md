# Build Quiet Copy

You need an ARM64 Windows 11 PC, Rust and LLVM-MinGW:

```powershell
winget install Rustlang.Rustup MartinStorsjo.LLVM-MinGW.UCRT
```

Then, in this folder:

```powershell
.\build.ps1 test
.\build.ps1 build --release
.\build.ps1 package
```

`package` writes the ZIP and its SHA-256 to `dist`. Other build output goes to `%USERPROFILE%\.cargo\target-quiet-copy`, or to `CARGO_TARGET_DIR` if you set it.

`--data <folder>` runs the program with a separate history. With `--show` as well, it opens a test window that leaves the keyboard, clipboard, shortcut and tray alone.

## Code

| File | Job |
|---|---|
| `src/main.rs` | Window, tray icon, shortcut, placing, file dialogs |
| `src/ui.rs` | Screens, keyboard, mouse, animation |
| `src/gfx.rs`, `src/glass.rs` | Drawing, and the liquid glass effect |
| `src/store.rs` | SQLite history, settings, backup |
| `src/port.rs` | Import and export |
| `src/sys.rs` | Clipboard, pasting, images, OCR, Windows settings |
| `src/text.rs` | Search, detection, text changes |
| `src/access.rs` | Screen reader announcements |

`assets/make.mjs` rebuilds the icon from `assets/icon.svg`.
