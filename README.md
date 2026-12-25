# graph-viz (Obsidian & Research Citation Graph — CLI + WASM Web App)

A Rust **CLI tool** and **WebAssembly (WASM) web application** that scans Obsidian Markdown vaults and academic research papers (`.pdf`, `.md`, `.bib`, DOIs, and paper URLs), detects topical communities via **Louvain clustering** (with bibliographic coupling), exports **SVG / PNG / CSV / JSON**, and lets you explore and stream citation networks interactively.

## Workspace Layout

- **Core Library (`src/lib.rs`)**: Pure-Rust Markdown/Research/BibTeX/PDF-text parser, graph builder, Louvain clustering, logarithmic `in_degree` sizing, force-directed physics + organic motion, convex cluster bubbles, SVG/CSV exporters, and randomized Distributed Systems showcase generator.
- **Native CLI & Live Desktop GUI (`src/main.rs`)**: Full CLI + `eframe`/`egui` live desktop window with Wayland pinch-to-zoom, Go-style concurrent streaming worker pool for remote DOIs/URLs & citation depth, and double-click to open documents.
- **WASM Web App Module (`web-app/` + `web/`)**: Separate `wasm32-unknown-unknown` crate compiled to `web/graph_viz_web.wasm`, paired with an interactive browser studio featuring a randomized Distributed Systems research hero graph, document/DOI/URL uploader, concurrent streaming worker pool, loading overlay, dismissible error toasts, and SVG/PNG/CSV export.

## Features

- **Flexible inputs**: pass individual `.md` files, one or more directories, or mix directories (`--dir` or positional) with extra `.md` files.
- **Obsidian-aware Markdown parser**:
  - Wikilinks `[[Note]]`, `[[Folder/Note#Heading|Alias]]`, note embeds `![[Note]]`, and YAML frontmatter `aliases` & `tags` + inline `#tags`.
  - Standard Markdown links `[text](note.md)`, pasted images `![[Pasted image ...png]]` / `![alt](img.png)`, and external HTTP/HTTPS URLs.
  - Ignores code blocks and inline code spans.
- **Connection-based coloring**:
  - Colors nodes and edges by detected knowledge cluster and degree intensity (hubs shine brighter and scale larger; cross-cluster bridge edges blend both cluster colors).
  - Switchable coloring modes: `cluster` (default), `degree` (heatmap), or `kind`.
- **Filtering & layout controls**:
  - Pasted images and image attachments are **ignored by default** when creating the graph (use `--include-images` or the live sidebar checkbox to include them).
  - File/node names are **hidden by default in static image (SVG) mode** for a clean visual layout (pass `--labels` to show them; in `--live` mode hovering/inspecting nodes always shows names).
  - `--no-orphans`: hide notes with zero remaining connections.
  - `--no-urls`: exclude external URL nodes and links.
  - `--no-unresolved`: exclude links to missing/unscanned notes.
  - `--spread <FLOAT>`: control how spread out or compact the layout is.
  - `--cluster-strength <FLOAT>`: control how tightly connected notes and shared sources pull into visible bubbles of knowledge.
- **Knowledge cluster background bubbles (`--cluster-bubbles` / `-b`)**:
  - Draws a smooth translucent background bubble around each cluster labeled with its **most common `#tag`** (falling back to the cluster's central hub note if untagged).
- **Research Paper & Publication Mode (`--research` / `-r`)**:
  - Pass `.pdf` papers, `.md` literature notes, `.bib` BibTeX files, or directories of papers.
  - Automatically extracts DOIs, arXiv IDs, Pandoc `@citekey` citations, and full `References`/`Bibliography` sections (using `pdftotext`/`pdfinfo` for PDFs), normalizing different citation formats so papers link to their **common sources** and directly to each other.
  - Focuses clustering (strong bibliographic coupling) and bubble labels on academic topics, methods, and venues (filtering out generic meta-tags like `#paper`/`#source`) and displays common cited sources as amber hexagons (double-click to open DOIs/arXiv links in your browser or papers in your default viewer).
  - Control shared-source filtering with `--min-citations <N>` (auto-defaults to `2+` shared citations across multi-paper sets) or the live sidebar slider.
- **Live interactive window (`--live` / `-l`)**:
  - Opens a separate native desktop window with real-time sliders & checkboxes for every filter, spread, cluster pull, color mode, cluster bubbles, search highlighting, node dragging, zoom/pan, node inspector, and one-click SVG export.

## Build & Run the WASM Web App

```bash
# Build the Rust WASM module (requires wasm32-unknown-unknown target)
cargo build -p graph-viz-web --target wasm32-unknown-unknown --release
cp target/wasm32-unknown-unknown/release/graph_viz_web.wasm web/graph_viz_web.wasm

# Serve the web app locally
python3 -m http.server 8080 --directory web
# Then open http://localhost:8080 in your browser
```

## Build the CLI Tool

```bash
cargo build --release
```

The binary is placed at `target/release/graph-viz`.

## Usage Examples

```bash
# Scan a vault directory and export an SVG with cluster background bubbles & top tags
cargo run --release -- examples/demo_vault --cluster-bubbles -o graph.svg

# Mix a directory with additional explicit .md files, hiding orphans, pasted images, and URLs
cargo run --release -- examples/demo_vault "examples/Extra Standalone Note.md" \
  --no-orphans --no-images --no-urls \
  --spread 1.5 --cluster-bubbles -o clean.svg

# Or pass a list of individual Markdown files directly
cargo run --release -- note1.md note2.md note3.md --spread 1.2 -o notes.svg

# Launch the live interactive desktop window to tweak all settings in real time
cargo run --release -- examples/demo_vault "examples/Extra Standalone Note.md" \
  --cluster-bubbles --live

# Research paper citation mode: pass PDFs, MD notes, BibTeX, URLs, or DOIs
cargo run --release -- --research examples/research_papers 10.1145/3293611.3331591 https://arxiv.org/abs/1706.03762 --cluster-bubbles --live

# Or use explicit --doi / --url flags
cargo run --release -- -r --doi 10.1145/3293611.3331591 --url https://arxiv.org/abs/2307.08691 --live

# Static SVG of research papers & common sources (or --min-citations 1 to show every reference)
cargo run --release -- -r examples/research_papers --cluster-bubbles -o research.svg

# Export graph + clusters + coordinates as JSON or CSV
cargo run --release -- examples/demo_vault -o graph.json
cargo run --release -- -r examples/research_papers -o papers.csv
```

## CLI Options

Run `graph-viz --help` for the full reference:

| Flag | Description |
| --- | --- |
| `<PATH>...` | Markdown files and/or directories to scan |
| `-d, --dir <DIR>` | Additional directory to recursively scan (repeatable) |
| `--no-orphans` | Exclude notes with no remaining connections |
| `--include-images` | Include pasted-in images and image embeds (ignored by default) |
| `--no-urls` | Exclude external HTTP/HTTPS URLs |
| `--no-unresolved` | Exclude unresolved wikilinks |
| `--no-pdf-source` | Exclude PDF source notes (`#source` files containing a `![[...]]` embed) |
| `-r, --research` | Research paper mode (`.pdf`, `.md`, `.bib`, URLs, DOIs): link papers via common sources & research tags |
| `--paper-url / --doi / --url <REF>` | (Research mode) Paper URL or DOI to fetch via OpenAlex/CrossRef (repeatable; also accepted positionally) |
| `--min-citations <N>` | (Research mode) Minimum citing papers for external sources (`0` = auto shared `>= 2`) |
| `-s, --spread <FLOAT>` | Graph spread multiplier (default: `1.0`) |
| `--cluster-strength <FLOAT>` | Strength of clustering force (default: `1.0`) |
| `-b, --cluster-bubbles` | Draw translucent cluster bubbles labeled with the most common `#tag` |
| `-l, --live` | Open a separate interactive window to tweak settings live |
| `--color-mode <MODE>` | `cluster` (default), `degree`, or `kind` |
| `-o, --output <PATH>` | Output `.svg` or `.json` file path (default: `graph.svg`) |
| `--iterations <N>` | Layout iterations for static export (default: `550`) |
| `--width <PX>` / `--height <PX>` | SVG canvas dimensions (default: `1800x1200`) |
| `--labels` | Show file/node names in static SVG export (hidden by default) |
# graph-wiz
