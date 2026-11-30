# TeXIDE (`texide`)

Lightweight, 100% offline, keyboard-first **3-in-1 LaTeX Editor, HiDPI PDF Viewer, and PDF Converter** built with Rust and GTK4 (`io.github.capdmarshal.TeXIDE`).

## Capabilities

1. **LaTeX Editor (`GtkSourceView 5`)**
   - LaTeX syntax highlighting with automatic dark/light theme detection (`Adwaita-dark` / `Adwaita`)
   - Integrated Find & Replace (`Ctrl+F`, `Ctrl+H`, `Esc`)
   - Collapsible multi-file project sidebar (`Ctrl+\`) with directory expanders, auto-collapsed asset folders, and configurable Main Root `.tex`
   - Clickable build & LSP diagnostics panel jumping directly to referenced files and lines
   - Optional local `texlab` LSP integration (stdio JSON-RPC) for `\cite` / `\ref` / `\begin` completions and real-time diagnostics

2. **HiDPI PDF Viewer (`poppler-rs` + Cairo)**
   - Lazy viewport rendering (visible pages ±1 buffer) backed by a bounded 6-page LRU surface cache
   - Crisp 2x HiDPI rendering calibrated to physical monitor DPI (`gdk4::Monitor`)
   - **Split** (`Ctrl+1`), **Editor-Only** (`Ctrl+2`), and **Viewer-Only** (`Ctrl+3` / `texide --view file.tex`) modes
   - Bidirectional SyncTeX: Forward Search (`Ctrl+J`) with timed highlight overlay and Inverse Search (`Ctrl+Click`)

3. **LaTeX-to-PDF Converter (`latexmk`)**
   - Clean `.build/` artifact isolation (`-outdir=.build`) keeping source directories free of `.aux`/`.log`/`.synctex.gz` clutter
   - Supports `pdflatex`, `xelatex`, and `lualatex`, with a 60-second runaway-macro timeout guard and cancel-on-rebuild
   - GUI **Quick Export** (`Ctrl+Shift+E`), **Export As...** (`Ctrl+E`) with custom destination/filename, and **Auto-Export** toggle
   - Purely headless CLI converter (`texide convert`) with zero GTK4/display dependencies

---

## System Dependencies

### Arch / Omarchy Linux
```bash
sudo pacman -S rustup gtk4 gtksourceview5 poppler-glib pkgconf \
  texlive-basic texlive-latexrecommended texlive-binextra texlab
rustup default stable
```

### Ubuntu / Debian / Fedora
Install development headers for `gtk4` (`>= 4.14`), `gtksourceview-5`, `poppler-glib`, `pkg-config`, plus TeX Live (`latexmk`, `pdflatex`/`xelatex`/`lualatex`, `synctex`) and optionally `texlab`.

---

## Installation

### Prebuilt Release Tarball (Recommended, No Rust Required)
Download `texide-vX.Y.Z-x86_64-linux-gnu.tar.gz` and `SHA256SUMS` from [GitHub Releases](https://github.com/CapDMarshal/TeXIDE/releases), verify the checksum, and run the bundled installer:
```bash
sha256sum -c SHA256SUMS
tar -xzf texide-v*-x86_64-linux-gnu.tar.gz
cd texide-v*-x86_64-linux-gnu
./scripts/install.sh --prebuilt ./texide
```

### Build & Install from Source
```bash
./scripts/install.sh
```
Installs `texide` into `~/.local/bin/`, the `.desktop` entry into `~/.local/share/applications/`, and all `hicolor` PNG icons (`48x48`–`512x512`) into `~/.local/share/icons/hicolor/`.

To uninstall:
```bash
./scripts/install.sh --uninstall
```

### Arch Linux Package (`PKGBUILD`)
```bash
cd packaging/arch
makepkg -si
```

---

## CLI Usage

```bash
texide                        # Launch GUI in Split mode
texide main.tex               # Open main.tex (or project folder) in Split mode
texide --view main.tex        # Launch directly in Viewer-Only mode and compile
texide convert main.tex --engine xelatex -o output.pdf
texide convert main.tex --keep-build
```

---

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Ctrl+O` / `Ctrl+S` / `Ctrl+Shift+S` | Open / Save / Save As |
| `Ctrl+F` / `Ctrl+H` / `Esc` | Find / Replace / Dismiss Bar or Popup |
| `Ctrl+B` | Build (`latexmk`) |
| `Ctrl+Shift+E` / `Ctrl+E` | Quick Export / Export As (Custom Output) |
| `Ctrl+1` / `Ctrl+2` / `Ctrl+3` | Split / Editor-Only / Viewer-Only |
| `Ctrl+\` | Toggle Project Sidebar |
| `Ctrl+J` / `Ctrl+Click` | Forward SyncTeX / Inverse SyncTeX |
| `Ctrl+Space` | Trigger `texlab` Completion |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom In / Zoom Out / Fit Width |
| `F6` / `Shift+F6` / `Ctrl+Shift+1..4` | Cycle or Jump Focus Across Panes |

Configuration is persisted at `~/.config/texide/config.toml` and editable via the Preferences popover in the header bar.
