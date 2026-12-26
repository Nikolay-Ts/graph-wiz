use clap::Parser;
use obsidian_graph_viz::types::ColorMode;
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(
    name = "graph-viz",
    version,
    about = "Scan Obsidian Markdown vaults and research papers (.pdf, .md, .bib, DOIs, URLs), cluster them into size-ordered knowledge bubbles, export SVG/BibTeX/JSON/CSV/state snapshots, or explore them in a live window.",
    after_long_help = "\
Examples:
  # Render an SVG graph with cluster background bubbles from an Obsidian vault
  graph-viz /path/to/vault -b -o graph.svg

  # Launch the live interactive desktop explorer
  graph-viz /path/to/vault -b --live

  # Build a research citation graph from PDFs, notes, DOIs, or arXiv URLs
  graph-viz -r /path/to/papers 10.1145/3465084.3467905 -b --live

  # Export published BibTeX citations from Obsidian notes or a folder of PDFs
  graph-viz --bib refs.bib /path/to/vault
  graph-viz --bib refs.bib /path/to/pdfs

  # Include local notes / unpublished PDFs, or skip online metadata lookups
  graph-viz --bib refs.bib --local-too --offline /path/to/vault

  # Export a lossless JSON state snapshot for the web app
  graph-viz --export-state web/default-vault.json /path/to/vault"
)]
pub struct Cli {
    /// Files, directories (.md vaults or folders of .pdf/.bib papers), paper URLs, or DOIs
    #[arg(value_name = "PATH_OR_REF")]
    pub inputs: Vec<PathBuf>,

    /// Additional directory to recursively scan for notes or papers (can be repeated)
    #[arg(short = 'd', long = "dir", value_name = "DIR")]
    pub dirs: Vec<PathBuf>,

    /// Exclude orphan notes (notes with no remaining connections)
    #[arg(long = "no-orphans")]
    pub no_orphans: bool,

    /// Include pasted-in images and image attachments (ignored by default)
    #[arg(long = "include-images")]
    pub include_images: bool,

    /// Exclude pasted-in images and image attachments (default behavior)
    #[arg(long = "no-images", hide = true)]
    pub no_images: bool,

    /// Exclude external HTTP/HTTPS URL links
    #[arg(long = "no-urls")]
    pub no_urls: bool,

    /// Exclude unresolved wikilinks pointing to notes outside the scanned files
    #[arg(long = "no-unresolved")]
    pub no_unresolved: bool,

    /// Exclude PDF source notes (Markdown files tagged #source containing a ![[...]] embed)
    #[arg(long = "no-pdf-source")]
    pub no_pdf_source: bool,

    /// Research paper & publication mode: accepts .pdf, .md, and .bib papers, links them through common sources (DOIs, arXiv, citations, bibliography), and focuses clustering & tags on research topics
    #[arg(short = 'r', long = "research")]
    pub research: bool,

    /// (Research mode) Paper URL or DOI to fetch and include (can be repeated; also accepted as positional arguments)
    #[arg(long = "paper-url", alias = "doi", alias = "url", value_name = "URL_OR_DOI")]
    pub paper_urls: Vec<String>,

    /// (Research mode) Minimum number of papers citing an external source to display it (0 = auto: 2+ shared sources when available, else 1)
    #[arg(long = "min-citations", default_value_t = 0)]
    pub min_citations: usize,

    /// (Research mode) Maximum cited sources kept per paper, strictly prioritizing shared sources (0 = unlimited, default = 10)
    #[arg(long = "max-sources", default_value_t = 10)]
    pub max_sources: usize,

    /// Controls how spread out the graph layout is (default: 1.0, e.g. 0.5 = compact, 2.5 = wide)
    #[arg(short = 's', long = "spread", default_value_t = 1.0)]
    pub spread: f32,

    /// Strength of clustering forces pulling densely connected notes into visible bubbles (default: 1.0)
    #[arg(long = "cluster-strength", default_value_t = 1.0)]
    pub cluster_strength: f32,

    /// Draw a translucent background bubble around each cluster labeled with its most common #tag
    #[arg(short = 'b', long = "cluster-bubbles")]
    pub cluster_bubbles: bool,

    /// Launch a live interactive desktop window to tweak all settings in real time
    #[arg(short = 'l', long = "live")]
    pub live: bool,

    /// Coloring strategy for nodes and edges
    #[arg(long = "color-mode", value_enum, default_value_t = ColorMode::Cluster)]
    pub color_mode: ColorMode,

    /// Output file path for static export (.svg, .json, .csv, or .bib)
    #[arg(short = 'o', long = "output", default_value = "graph.svg")]
    pub output: PathBuf,

    /// Export all referenced sources & cited documents as a BibTeX (.bib) file (works for both research papers and Markdown notes; defaults to references.bib if no path is given)
    #[arg(long = "bib", value_name = "BIB_PATH", num_args = 0..=1, default_missing_value = "references.bib")]
    pub bib: Option<PathBuf>,

    /// Skip online CrossRef / OpenAlex / arXiv metadata lookups when exporting BibTeX
    #[arg(long = "offline")]
    pub offline: bool,

    /// Also include local Markdown notes and non-academic web links in BibTeX export (by default only published articles, conference papers, journals, books, and preprints are exported)
    #[arg(long = "local-too")]
    pub local_too: bool,

    /// Export lossless graph state snapshot (metadata, links, tags, settled positions — no raw note bodies) as JSON for web app import or default vault bundling
    #[arg(long = "export-state", value_name = "STATE_JSON_PATH")]
    pub export_state: Option<PathBuf>,

    /// Number of layout simulation iterations for static export
    #[arg(long = "iterations", default_value_t = 550)]
    pub iterations: usize,

    /// Canvas width in pixels for SVG export
    #[arg(long = "width", default_value_t = 1800.0)]
    pub width: f32,

    /// Canvas height in pixels for SVG export
    #[arg(long = "height", default_value_t = 1200.0)]
    pub height: f32,

    /// Show file/node names in static image export (hidden by default in image mode)
    #[arg(long = "labels")]
    pub labels: bool,
}
