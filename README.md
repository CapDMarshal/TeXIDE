<div align="center">
  <img src="assets/icons/hicolor/128x128/apps/io.github.capdmarshal.TeXIDE.png" alt="TeXIDE Icon" width="96" height="96" />

  <h1>TeXIDE (<code>texide</code>)</h1>

  <p>
    <strong>A lightweight, 100% offline, keyboard-first 3-in-1 LaTeX Editor, HiDPI PDF Viewer, and PDF Converter for Linux and Windows.</strong>
  </p>

  <p>
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-blue.svg" alt="MIT License" /></a>
    <img src="https://img.shields.io/badge/Built%20with-Rust%20%2B%20GTK4-orange.svg" alt="Rust + GTK4" />
    <img src="https://img.shields.io/badge/Network-100%25%20Offline-brightgreen.svg" alt="100% Offline" />
    <img src="https://img.shields.io/badge/Telemetry-Zero-success.svg" alt="Zero Telemetry" />
    <a href="https://github.com/CapDMarshal/TeXIDE/releases"><img src="https://img.shields.io/github/v/release/CapDMarshal/TeXIDE?label=Release" alt="Latest Release" /></a>
  </p>
</div>

<!-- Uncomment after adding your screenshot to docs/screenshots/preview.png
<div align="center">
  <img src="docs/screenshots/preview.png" alt="TeXIDE Split View Preview" width="920" />
</div>
-->

---

## Privacy, Freedom & Offline-First Guarantee

Your unpublished research, thesis, and private documents belong strictly on your machine. **TeXIDE is built from the ground up with zero compromises on privacy:**

- **100% Offline by Architecture:** Zero network calls at runtime. The Tokio background runtime is compiled **without networking features**, there are no HTTP clients, no remote fonts/CDNs, and no embedded WebViews/Electron.
- **Zero Spyware, Telemetry, or Data Selling:** No analytics, no crash-reporting phone-homes, no tracking IDs, no mandatory accounts, and no cloud paywalls or compile-time limits.
- **Fully Open Source (MIT):** Every line of code is inspectable, auditable, and modifiable under the [MIT License](LICENSE).

---

## Capabilities

1. **LaTeX Editor (`GtkSourceView 5`)**
   - LaTeX syntax highlighting with automatic system dark/light theme detection (`Adwaita-dark` / `Adwaita`)
   - Integrated Find & Replace (`Ctrl+F`, `Ctrl+H`, `Esc`)
   - Collapsible multi-file project sidebar (`Ctrl+\`) with directory expanders, auto-collapsed asset folders, and configurable **Main Root `.tex`**
   - Clickable build & LSP diagnostics panel jumping directly to referenced files and lines
   - Optional local `texlab` LSP integration (stdio JSON-RPC) for `\cite` / `\ref` / `\begin` completions and real-time diagnostics

2. **HiDPI PDF Viewer (`poppler-rs` + Cairo)**
   - Lazy viewport rendering (visible pages ±1 buffer) backed by a bounded 6-page LRU surface cache
   - Crisp 2x HiDPI rendering calibrated to physical monitor DPI (`gdk4::Monitor`) for true 1:1 paper sizing at 100%
   - **Split** (`Ctrl+1`), **Editor-Only** (`Ctrl+2`), and **Viewer-Only** (`Ctrl+3` / `texide --view file.tex`) modes
   - Bidirectional SyncTeX: Forward Search (`Ctrl+J`) with timed highlight overlay and Inverse Search (`Ctrl+Click`)

3. **LaTeX-to-PDF Converter (`latexmk`)**
   - Clean `.build/` artifact isolation (`-outdir=.build`) keeping source directories free of `.aux`/`.log`/`.synctex.gz` clutter
   - Supports `pdflatex`, `xelatex`, and `lualatex`, with a 60-second runaway-macro timeout guard and instant cancel-on-rebuild
   - GUI **Quick Export** (`Ctrl+Shift+E`), **Export As...** (`Ctrl+E`) with custom destination/filename, and **Auto-Export** toggle
   - Purely headless CLI converter (`texide convert`) with zero GTK4/display dependencies—works over SSH, TTY, and CI pipelines

---

## System Dependencies

TeXIDE relies on your system's native GTK4/Poppler libraries and local TeX Live installation.

### Arch / Omarchy Linux
```bash
sudo pacman -S gtk4 gtksourceview5 poppler-glib \
  texlive-basic texlive-latexrecommended texlive-binextra
# Optional: local LSP autocompletion
sudo pacman -S texlab
# Only needed if building from source:
sudo pacman -S rustup pkgconf && rustup default stable
```

### Ubuntu 24.04+ / Debian 13+
```bash
# Runtime dependencies (for prebuilt release tarball):
sudo apt update && sudo apt install \
  libgtk-4-1 libgtksourceview-5-0 libpoppler-glib8 \
  texlive-latex-base texlive-latex-recommended latexmk

# Additional headers (only needed if building from source):
sudo apt install libgtk-4-dev libgtksourceview-5-dev libpoppler-glib-dev pkg-config
```

### Fedora 40+
```bash
# Runtime + build dependencies:
sudo dnf install gtk4 gtksourceview5 poppler-glib texlive-scheme-basic latexmk
# Additional headers (only needed if building from source):
sudo dnf install gtk4-devel gtksourceview5-devel poppler-glib-devel pkgconf-pkg-config
```

### Windows (`x86_64`)
- **`TeXIDE-vX.Y.Z-x86_64-setup.exe` (Recommended Full Offline Installer):** Bundles GTK4, GtkSourceView 5, Poppler, **TinyTeX** (`latexmk`, `pdflatex`, `xelatex`, `lualatex`, `synctex`, and core LaTeX/thesis packages), and **`texlab`**—zero external TeX installation required.
- **`texide-vX.Y.Z-x86_64-windows.zip` (Lite Portable):** Lightweight archive bundling only TeXIDE + GTK4/Poppler DLLs for systems that already have **TeX Live** or **MiKTeX** (+ Strawberry Perl for `latexmk`) installed.

---

## Installation

### Windows Installer or Portable ZIP
Download either release artifact from [GitHub Releases](https://github.com/CapDMarshal/TeXIDE/releases):
- **Full Offline Installer (`TeXIDE-vX.Y.Z-x86_64-setup.exe`, Recommended):** Per-user install without admin rights including TinyTeX + `texlab`, optional Start Menu shortcut, `PATH` entry, and `.tex` file association. Works offline right after install.
- **Lite Portable (`texide-vX.Y.Z-x86_64-windows.zip`):** Extract anywhere and run `bin\texide.exe` (uses your existing system TeX Live / MiKTeX installation on `PATH`).

### Linux Prebuilt Release Tarball (Recommended — No Rust Required)
Download `texide-vX.Y.Z-x86_64-linux-gnu.tar.gz` and `SHA256SUMS` from [GitHub Releases](https://github.com/CapDMarshal/TeXIDE/releases), verify the checksum, and run the bundled installer:
```bash
sha256sum -c SHA256SUMS
tar -xzf texide-v*-x86_64-linux-gnu.tar.gz
cd texide-v*-x86_64-linux-gnu
./scripts/install.sh --prebuilt ./texide
```

### Build & Install from Source
```bash
git clone [https://github.com/CapDMarshal/TeXIDE.git](https://github.com/CapDMarshal/TeXIDE.git)
cd TeXIDE
./scripts/install.sh
```
Installs:
- Binary -> `~/.local/bin/texide`
- Desktop entry -> `~/.local/share/applications/io.github.capdmarshal.TeXIDE.desktop`
- App icons (`48x48`–`512x512`) -> `~/.local/share/icons/hicolor/`

To uninstall cleanly:
```bash
./scripts/install.sh --uninstall
```

### Arch / Omarchy Linux Package (`PKGBUILD`)
```bash
cd packaging/arch
makepkg -si
```

---

## Usage (GUI & Headless CLI)

```bash
# GUI Modes
texide                        # Launch GUI in Split mode
texide main.tex               # Open main.tex (or a project folder) in Split mode
texide --view main.tex        # Launch directly in Viewer-Only mode and compile

# Headless CLI Converter (no GTK4 / Wayland / X11 required)
texide convert main.tex --engine pdflatex
texide convert main.tex --engine xelatex -o final_paper.pdf
texide convert main.tex --keep-build
```

---

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Ctrl+O` / `Ctrl+S` / `Ctrl+Shift+S` | Open / Save / Save As |
| `Ctrl+F` / `Ctrl+H` / `Esc` | Find / Replace / Dismiss Bar or Popup |
| `Ctrl+B` | Build (`latexmk`) |
| `Ctrl+Shift+E` / `Ctrl+E` | Quick Export / Export As (Custom Output & Rename) |
| `Ctrl+1` / `Ctrl+2` / `Ctrl+3` | Split / Editor-Only / Viewer-Only |
| `Ctrl+\` | Toggle Project Sidebar |
| `Ctrl+J` / `Ctrl+Click` | Forward SyncTeX / Inverse SyncTeX |
| `Ctrl+Space` | Trigger `texlab` Autocompletion |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom In / Zoom Out / Fit Width |
| `F6` / `Shift+F6` / `Ctrl+Shift+1..4` | Cycle or Jump Focus Across Panes |
| `F1` / `Ctrl+?` | Open Help & Command Reference |

---

## Configuration

Preferences can be edited via the **Preferences** popover in the header bar or directly in `~/.config/texide/config.toml`:

```toml
default_engine = "pdflatex"        # "pdflatex" | "xelatex" | "lualatex"
editor_font_family = "monospace"
editor_font_size_pt = 12
auto_compile = true
auto_compile_debounce_ms = 500
default_layout_mode = "split"      # "split" | "editor_only" | "viewer_only"
enable_texlab_lsp = true           # Gracefully disabled if texlab is not installed
auto_export_pdf = false
# color_scheme = "Adwaita-dark"    # Optional GtkSourceView5 scheme override
```

---

## Architecture Highlights

- **Non-Blocking UI:** GTK4 runs strictly on the main thread; all `latexmk` builds, atomic PDF exports, file watching (`notify`), SyncTeX calls, and `texlab` JSON-RPC I/O run on a dedicated Tokio worker communicating via `async-channel`.
- **Subprocess Hygiene:** Child processes spawn with `kill_on_drop(true)` and `CancellationToken` cancellation, leaving zero zombie processes on rapid edits.
- **Portable Baseline:** Targets GTK `4.14+` without compositor-specific APIs, running natively on Wayland (Hyprland, GNOME, KDE) and X11 across Arch/Omarchy, Ubuntu, Debian, and Fedora.

---

## License

Released under the [MIT License](LICENSE). Copyright © 2026 CapDMarshal.
