# graph-viz (Obsidian & Research Citation Graph — CLI + WASM Web App)

A Rust **CLI tool** and **WebAssembly (WASM) web application** that scans Obsidian Markdown vaults and academic research papers (`.pdf`, `.md`, `.bib`, DOIs, and paper URLs), detects topical communities via **Louvain clustering** (with bibliographic coupling), arranges larger clusters in the center and smaller ones toward the outer edges, exports **SVG / PNG / BibTeX / JSON / CSV / lossless JSON state snapshots**, and lets you explore citation networks interactively.

---

## Prerequisites

- **Rust & Cargo** (install via [rustup](https://rustup.rs/))
- **Poppler tools** (`pdftotext` & `pdfinfo`, optional — needed for CLI PDF parsing):
  - Fedora: `sudo dnf install poppler-utils`
  - Ubuntu/Debian: `sudo apt install poppler-utils`
  - macOS: `brew install poppler`
- **`curl`** (optional — used for online CrossRef / OpenAlex / arXiv BibTeX enrichment; pass `--offline` to skip)
- **`wasm32-unknown-unknown` target** (only if rebuilding the browser WASM app): `rustup target add wasm32-unknown-unknown`

---

## Build, Install & Add to Home `PATH`

### Option A — Install to `~/.local/bin` (symlink stays updated on rebuilds)

```bash
# 1. Build the optimized release binary
cargo build --release

# 2. Link (or copy) into ~/.local/bin
mkdir -p ~/.local/bin
ln -sf "$(pwd)/target/release/graph-viz" ~/.local/bin/graph-viz
```

Make sure `~/.local/bin` is on your `PATH`:

- **Bash (`~/.bashrc`)**:
  ```bash
  echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc
  source ~/.bashrc
  ```
- **Zsh (`~/.zshrc`)**:
  ```bash
  echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zshrc
  source ~/.zshrc
  ```
- **Fish**:
  ```fish
  fish_add_path ~/.local/bin
  ```

### Option B — Install with Cargo (`~/.cargo/bin`)

```bash
cargo install --path .
```

If `~/.cargo/bin` isn't already on your `PATH`, add `export PATH="$HOME/.cargo/bin:$PATH"` to `~/.bashrc` or `~/.zshrc` and reload your shell.

### Verify Installation

```bash
which graph-viz
graph-viz --help
```

---

## Running the CLI

Once `graph-viz` is on your `PATH`, you can run it from any directory:

```bash
# Scan an Obsidian vault and export an SVG with cluster background bubbles & top tags
graph-viz /path/to/vault -b -o graph.svg

# Launch the live interactive desktop window
graph-viz /path/to/vault -b --live

# Research paper citation mode: pass PDFs, MD notes, BibTeX, URLs, or DOIs
graph-viz -r /path/to/papers 10.1145/3465084.3467905 https://arxiv.org/abs/2201.05677 -b --live

# Static SVG of research papers with up to 10 shared-priority sources per paper
graph-viz -r /path/to/papers --max-sources 10 -b -o research.svg

# Export published BibTeX citations from Obsidian Markdown notes (writes references.bib by default)
graph-viz --bib /path/to/vault
graph-viz --bib refs.bib /path/to/vault

# Export published BibTeX citations directly from a folder of PDFs (excluding their internal sources)
graph-viz --bib /path/to/pdfs
graph-viz --bib refs.bib /path/to/pdfs

# Include local notes / unpublished PDFs, or skip online CrossRef/OpenAlex/arXiv lookups
graph-viz --bib refs.bib --local-too --offline /path/to/vault

# Export lossless JSON state snapshot for the web app, or raw JSON/CSV
graph-viz --export-state web/default-vault.json /path/to/vault
graph-viz /path/to/vault -o graph.json
graph-viz -r /path/to/papers -o papers.csv
```

---

## Build & Run the WASM Web App Locally

```bash
# 1. Build the Rust WASM module (requires wasm32-unknown-unknown target)
cargo build -p graph-viz-web --target wasm32-unknown-unknown --release
cp target/wasm32-unknown-unknown/release/graph_viz_web.wasm web/graph_viz_web.wasm

# 2. Optional: refresh the default bundled Obsidian vault metadata snapshot
graph-viz --export-state web/default-vault.json /path/to/obsidian/vault

# 3. Serve the web app locally
python3 -m http.server 8080 --directory web
# Open http://localhost:8080 in your browser
```

---

## Workspace Layout

- **Core Library (`src/lib.rs`)**: Pure-Rust Markdown/Research/BibTeX/PDF-text parser, graph builder, Louvain clustering, logarithmic `in_degree` sizing, concentric size-ordered force-directed physics + organic motion, convex cluster bubbles, BibTeX/SVG/CSV/JSON state exporters.
- **Native CLI & Live Desktop GUI (`src/main.rs`)**: Multi-threaded worker-pool file parser (longest-processing-time-first scheduling + fast front/back-matter extraction for >80-page textbooks), full-width left-to-right arrow terminal progress indicator, online CrossRef/OpenAlex/arXiv BibTeX enrichment, and an `eframe`/`egui` live desktop window with Wayland pinch-to-zoom and double-click to open documents.
- **WASM Web App Module (`web-app/` + `web/`)**: `wasm32-unknown-unknown` crate compiled to `web/graph_viz_web.wasm`, paired with a 2D interactive browser studio that loads your bundled metadata-only Obsidian vault (`web/default-vault.json`) on boot, supports disk uploads (PDF/MD/BibTeX/JSON), multi-select (`Shift+click` or `Multi-Select` toggle), linked BibTeX/Obsidian export with per-item filtering, and lossless JSON state import/export.

## Features

- **Flexible inputs & auto-detection**: pass individual `.md`/`.pdf`/`.bib` files, one or more directories (`--dir` or positional), or remote DOIs/arXiv/paper URLs. Folders containing only PDFs/BibTeX automatically enable research/PDF ingestion.
- **Multi-threaded CLI parsing & terminal progress**: parses files concurrently across CPU cores with deterministic output ordering and displays a full-width left-to-right arrow progress indicator (`[>>>>>>>>···]`) for both `--live` startup and static CLI exports.
- **Obsidian-aware Markdown parser**:
  - Wikilinks `[[Note]]`, `[[Folder/Note#Heading|Alias]]`, note embeds `![[Note]]`, YAML frontmatter `aliases`/`tags`, inline `#tags`, `#source` wrapper notes, standard Markdown links, images, and external URLs.
  - Ignores code blocks and inline code spans.
- **Size-ordered concentric clustering & connection coloring**:
  - Anchors the largest clusters at the center and places progressively smaller clusters and orphans toward the outer edges, with smooth translucent background bubbles (`-b` / `--cluster-bubbles`) labeled by top `#tag`.
  - Switchable coloring modes: `cluster` (default), `degree` (heatmap), or `kind`.
- **Research Paper & Publication Mode (`--research` / `-r`)**:
  - Extracts DOIs, arXiv IDs, Pandoc `@citekey` citations, and full `References`/`Bibliography` sections across IEEE, USENIX, Springer LNCS, Nature, PLOS/Vancouver, APS, MDPI, LIPIcs, author-year, and 2-column PDF layouts.
  - Caps parsed sources per paper at **10 by default** (`--max-sources`, `0` = unlimited), strictly prioritizing sources shared by the most distinct papers, and visually distinguishes original uploaded papers from shared and single-paper parsed sources.
  - Control minimum shared citations with `--min-citations <N>` (`0` = auto `2+` across multi-paper sets).
- **Published-only BibTeX export (`--bib` / `-o *.bib`)**:
  - Exports deduplicated, standards-compliant `.bib` files from Obsidian vaults (following `[[wikilinks]]` and `#source` notes) or folders of PDFs (exporting only the provided published PDFs, excluding their internal cited sources).
  - Enriches metadata online via CrossRef, OpenAlex (DOI, arXiv, and verified title match), and arXiv (`--offline` to skip).
  - Defaults to **published documents only** (articles, conference papers, books, theses, preprints); pass `--local-too` to also include local notes, lecture notes, and non-academic links.
- **Lossless JSON state snapshots (`--export-state`)**:
  - Exports metadata, links, tags, config, and settled `(x, y)` positions (without raw note bodies) to JSON for instant loading in the web app or hand-authored custom graph maps.
- **Live interactive desktop window (`--live` / `-l`)**:
  - Real-time sliders and checkboxes for every filter, spread, cluster pull, color mode, cluster bubbles, search highlighting, node dragging, zoom/pan, node inspector, and SVG export.

## CLI Options

Run `graph-viz --help` for the complete reference:

| Flag | Description |
| --- | --- |
| `<PATH_OR_REF>...` | Files, directories (`.md` vaults or folders of `.pdf`/`.bib` papers), paper URLs, or DOIs |
| `-d, --dir <DIR>` | Additional directory to recursively scan for notes or papers (repeatable) |
| `--no-orphans` | Exclude notes with no remaining connections |
| `--include-images` | Include pasted-in images and image embeds (ignored by default) |
| `--no-urls` | Exclude external HTTP/HTTPS URLs |
| `--no-unresolved` | Exclude unresolved wikilinks |
| `--no-pdf-source` | Exclude PDF source notes (`#source` files containing a `![[...]]` embed) |
| `-r, --research` | Research paper mode (`.pdf`, `.md`, `.bib`, URLs, DOIs): link papers via common sources & research tags |
| `--paper-url / --doi / --url <REF>` | (Research mode) Paper URL or DOI to fetch via OpenAlex/CrossRef (repeatable; also accepted positionally) |
| `--min-citations <N>` | (Research mode) Minimum citing papers for external sources (`0` = auto shared `>= 2`) |
| `--max-sources <N>` | (Research mode) Max cited sources kept per paper, strictly prioritizing shared sources (`0` = unlimited, default: `10`) |
| `-s, --spread <FLOAT>` | Graph spread multiplier (default: `1.0`) |
| `--cluster-strength <FLOAT>` | Strength of clustering force (default: `1.0`) |
| `-b, --cluster-bubbles` | Draw translucent cluster bubbles labeled with the most common `#tag` |
| `-l, --live` | Launch the live interactive desktop window |
| `--color-mode <MODE>` | `cluster` (default), `degree`, or `kind` |
| `-o, --output <PATH>` | Output `.svg`, `.json`, `.csv`, or `.bib` file path (default: `graph.svg`) |
| `--bib [BIB_PATH]` | Export referenced published sources as BibTeX (defaults to `references.bib`) |
| `--offline` | Skip online CrossRef / OpenAlex / arXiv metadata lookups during BibTeX export |
| `--local-too` | Also include local Markdown notes and unpublished PDFs/web links in BibTeX export |
| `--export-state <STATE_JSON_PATH>` | Export lossless metadata-only JSON graph state snapshot for web app import |
| `--iterations <N>` | Layout iterations for static export (default: `550`) |
| `--width <PX>` / `--height <PX>` | SVG canvas dimensions (default: `1800x1200`) |
| `--labels` | Show file/node names in static SVG export (hidden by default) |
