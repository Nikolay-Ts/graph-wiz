//! WebAssembly (`wasm32-unknown-unknown`) web application module for `obsidian-graph-viz`.
//!
//! Exposes a clean, zero-bundler C-ABI interface to the browser frontend (`web/app.js`),
//! running the exact same Rust Markdown/Research/BibTeX/PDF parser, Louvain clustering,
//! force-directed physics, Minkowski convex bubble geometry, SVG exporter, and CSV exporter
//! natively inside WebAssembly.

use obsidian_graph_viz::bib_export::{
    collect_bib_entries, render_bibtex_string, render_obsidian_markdown_string,
};
use obsidian_graph_viz::bubbles::compute_cluster_bubbles;
use obsidian_graph_viz::clustering::{edge_color, node_color, node_radius};
use obsidian_graph_viz::csv_export::render_csv_string;
use obsidian_graph_viz::graph::{FilterConfig, KnowledgeGraph, RawVault};
use obsidian_graph_viz::layout::{ForceLayout, LayoutParams};
use obsidian_graph_viz::parser::{ParsedNote, RawLink, RawLinkKind};
use obsidian_graph_viz::research;
use obsidian_graph_viz::state_io::{parse_state_json, render_state_json};
use obsidian_graph_viz::svg_export::{ExportOptions, render_svg_string};
use obsidian_graph_viz::types::ColorMode;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::slice;

thread_local! {
    static ENGINE: RefCell<WebEngine> = RefCell::new(WebEngine::new());
    static OUT_BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

struct WebEngine {
    vault: RawVault,
    graph: KnowledgeGraph,
    layout: ForceLayout,
    filter: FilterConfig,
    params: LayoutParams,
    color_mode: ColorMode,
    show_cluster_bubbles: bool,
    organic_motion: bool,
    organic_activity: f32,
}

impl WebEngine {
    fn new() -> Self {
        let filter = FilterConfig {
            research_mode: false,
            include_orphans: true,
            include_images: false,
            include_urls: true,
            include_unresolved: true,
            include_pdf_sources: true,
            min_shared_citations: 1,
            max_sources_per_paper: 10,
        };
        let params = LayoutParams::default();
        let vault = RawVault::new(Vec::new(), PathBuf::from("obsidian-vault"));
        let graph = vault.build_graph(&filter);
        let layout = ForceLayout::new(&graph, &params);

        Self {
            vault,
            graph,
            layout,
            filter,
            params,
            color_mode: ColorMode::Cluster,
            show_cluster_bubbles: true,
            organic_motion: true,
            organic_activity: 0.85,
        }
    }

    fn rebuild_preserving_positions(&mut self) {
        let old_keys: Vec<String> = self.graph.nodes.iter().map(|n| n.key.clone()).collect();
        self.graph = self.vault.build_graph(&self.filter);
        self.layout
            .sync_with_graph(&self.graph, &old_keys, &self.params);
    }

    fn upsert_local_note(&mut self, note: ParsedNote) {
        let mut notes = self.vault.notes.clone();
        let target_rel = note.rel_path.to_ascii_lowercase();
        if let Some(existing) = notes
            .iter_mut()
            .find(|n| n.rel_path.to_ascii_lowercase() == target_rel)
        {
            *existing = note;
        } else {
            notes.push(note);
        }
        self.vault = RawVault::new(notes, self.vault.root.clone());
        self.rebuild_preserving_positions();
    }

    fn upsert_local_notes(&mut self, incoming: Vec<ParsedNote>) {
        if incoming.is_empty() {
            return;
        }
        let mut notes = self.vault.notes.clone();
        for note in incoming {
            let target_rel = note.rel_path.to_ascii_lowercase();
            if let Some(existing) = notes
                .iter_mut()
                .find(|n| n.rel_path.to_ascii_lowercase() == target_rel)
            {
                *existing = note;
            } else {
                notes.push(note);
            }
        }
        self.vault = RawVault::new(notes, self.vault.root.clone());
        self.rebuild_preserving_positions();
    }
}

#[derive(Deserialize)]
struct JsRemotePaper {
    id: String,
    title: String,
    #[serde(default)]
    authors: Vec<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    links: Vec<JsRemoteLink>,
}

#[derive(Deserialize)]
struct JsRemoteLink {
    target: String,
    #[serde(default)]
    display: Option<String>,
}

#[derive(Serialize)]
struct FrameSnapshot {
    nodes: Vec<RenderNode>,
    edges: Vec<RenderEdge>,
    clusters: Vec<RenderCluster>,
    bubbles: Vec<RenderBubble>,
    stats: obsidian_graph_viz::graph::GraphStats,
    energy: f32,
}

#[derive(Serialize)]
struct RenderNode {
    id: usize,
    key: String,
    label: String,
    full_title: String,
    kind: obsidian_graph_viz::graph::NodeKind,
    x: f32,
    y: f32,
    radius: f32,
    color: [u8; 3],
    authors: Vec<String>,
    year: Option<String>,
    doi: Option<String>,
    arxiv: Option<String>,
    tags: Vec<String>,
    cluster_id: usize,
    in_degree: usize,
    out_degree: usize,
    degree: usize,
    rel_path: Option<String>,
    url: Option<String>,
}

#[derive(Serialize)]
struct RenderEdge {
    source: usize,
    target: usize,
    kind: obsidian_graph_viz::graph::EdgeKind,
    color: [u8; 3],
    weight: f32,
    bidirectional: bool,
    same_cluster: bool,
}

#[derive(Serialize)]
struct RenderCluster {
    id: usize,
    label: String,
    top_tag: Option<String>,
    node_count: usize,
    color: [u8; 3],
    is_orphan_cluster: bool,
}

#[derive(Serialize)]
struct RenderBubble {
    cluster_id: usize,
    label: String,
    node_count: usize,
    color: [u8; 3],
    polygon: Vec<[f32; 2]>,
    label_pos: [f32; 2],
}

fn read_utf8(ptr: *const u8, len: usize) -> String {
    if ptr.is_null() || len == 0 {
        return String::new();
    }
    let bytes = unsafe { slice::from_raw_parts(ptr, len) };
    String::from_utf8_lossy(bytes).into_owned()
}

fn store_output(s: String) -> usize {
    let bytes = s.into_bytes();
    let len = bytes.len();
    OUT_BUF.with(|b| {
        *b.borrow_mut() = bytes;
    });
    len
}

#[unsafe(no_mangle)]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    let mut buf = Vec::<u8>::with_capacity(len);
    let ptr = buf.as_mut_ptr();
    std::mem::forget(buf);
    ptr
}

#[unsafe(no_mangle)]
pub extern "C" fn dealloc(ptr: *mut u8, len: usize) {
    if !ptr.is_null() && len > 0 {
        unsafe {
            let _ = Vec::from_raw_parts(ptr, 0, len);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn last_str_ptr() -> *const u8 {
    OUT_BUF.with(|b| b.borrow().as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn last_str_len() -> usize {
    OUT_BUF.with(|b| b.borrow().len())
}

#[unsafe(no_mangle)]
pub extern "C" fn clear_vault(research_mode: i32) {
    ENGINE.with(|e| {
        let mut eng = e.borrow_mut();
        eng.filter.research_mode = research_mode != 0;
        eng.vault = RawVault::new(Vec::new(), PathBuf::from("web-upload"));
        eng.graph = eng.vault.build_graph(&eng.filter);
        eng.layout = ForceLayout::new(&eng.graph, &eng.params);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn add_markdown(
    name_ptr: *const u8,
    name_len: usize,
    content_ptr: *const u8,
    content_len: usize,
    as_research: i32,
) {
    let name = read_utf8(name_ptr, name_len);
    let content = read_utf8(content_ptr, content_len);
    let stem = Path::new(&name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&name)
        .to_string();

    // Always parse DOIs, arXiv IDs, YAML metadata, @citekeys, and ## References from Markdown
    // notes (while preserving all Obsidian [[wikilinks]], embeds, URLs, and #tags) so Markdown
    // uploads support BibTeX export cleanly in both Research and Obsidian note modes!
    let _ = as_research;
    let note = research::parse_research_markdown_content(&content, PathBuf::new(), name, stem);

    ENGINE.with(|e| {
        e.borrow_mut().upsert_local_note(note);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn add_bibtex(
    name_ptr: *const u8,
    name_len: usize,
    content_ptr: *const u8,
    content_len: usize,
) {
    let name = read_utf8(name_ptr, name_len);
    let content = read_utf8(content_ptr, content_len);
    let parsed = research::parse_bibtex_content(&content, Path::new(""), &name);

    ENGINE.with(|e| {
        e.borrow_mut().upsert_local_notes(parsed);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn add_pdf_text(
    name_ptr: *const u8,
    name_len: usize,
    text_ptr: *const u8,
    text_len: usize,
) {
    let name = read_utf8(name_ptr, name_len);
    let text = read_utf8(text_ptr, text_len);
    let note = research::parse_research_pdf_text(&text, &name);

    ENGINE.with(|e| {
        e.borrow_mut().upsert_local_note(note);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn add_remote_paper_json(json_ptr: *const u8, json_len: usize) -> i32 {
    let raw = read_utf8(json_ptr, json_len);
    let Ok(p) = serde_json::from_str::<JsRemotePaper>(&raw) else {
        return 0;
    };
    let clean_id = p.id.trim().to_string();
    let clean_title = p.title.trim().to_string();
    if clean_id.is_empty() || clean_title.is_empty() {
        return 0;
    }

    let links: Vec<RawLink> = p
        .links
        .into_iter()
        .filter_map(|l| {
            let target = l.target.trim().to_string();
            if target.is_empty() {
                None
            } else {
                Some(RawLink {
                    target,
                    display: l.display.and_then(|d| {
                        let t = d.trim().to_string();
                        if t.is_empty() { None } else { Some(t) }
                    }),
                    kind: RawLinkKind::Citation,
                })
            }
        })
        .collect();

    let note = ParsedNote {
        path: PathBuf::new(),
        rel_path: format!("remote/{clean_id}"),
        title: clean_title,
        aliases: p.aliases,
        authors: p.authors,
        tags: p.tags,
        links,
        url: p.url,
    };

    let incoming_dois: Vec<String> = note
        .aliases
        .iter()
        .map(|a| a.trim().to_ascii_lowercase())
        .filter(|a| a.starts_with("doi:"))
        .collect();

    let inserted = ENGINE.with(|e| {
        let mut eng = e.borrow_mut();
        let target_rel = note.rel_path.to_ascii_lowercase();
        let already_exists = eng.vault.notes.iter().any(|n| {
            if n.rel_path.to_ascii_lowercase() == target_rel {
                return true;
            }
            if !incoming_dois.is_empty() {
                return n.aliases.iter().any(|a| {
                    let al = a.trim().to_ascii_lowercase();
                    incoming_dois.contains(&al)
                });
            }
            false
        });
        if already_exists {
            return false;
        }
        let mut notes = eng.vault.notes.clone();
        notes.push(note);
        eng.vault = RawVault::new(notes, eng.vault.root.clone());
        eng.rebuild_preserving_positions();
        true
    });
    if inserted { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "C" fn set_config_json(json_ptr: *const u8, json_len: usize) {
    let raw = read_utf8(json_ptr, json_len);
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return;
    };

    ENGINE.with(|e| {
        let mut eng = e.borrow_mut();
        let mut filter_changed = false;

        if let Some(v) = map.get("include_orphans").and_then(|v| v.as_bool()) {
            filter_changed |= eng.filter.include_orphans != v;
            eng.filter.include_orphans = v;
        }
        if let Some(v) = map.get("include_images").and_then(|v| v.as_bool()) {
            filter_changed |= eng.filter.include_images != v;
            eng.filter.include_images = v;
        }
        if let Some(v) = map.get("include_urls").and_then(|v| v.as_bool()) {
            filter_changed |= eng.filter.include_urls != v;
            eng.filter.include_urls = v;
        }
        if let Some(v) = map.get("include_unresolved").and_then(|v| v.as_bool()) {
            filter_changed |= eng.filter.include_unresolved != v;
            eng.filter.include_unresolved = v;
        }
        if let Some(v) = map.get("include_pdf_sources").and_then(|v| v.as_bool()) {
            filter_changed |= eng.filter.include_pdf_sources != v;
            eng.filter.include_pdf_sources = v;
        }
        if let Some(v) = map.get("research_mode").and_then(|v| v.as_bool()) {
            filter_changed |= eng.filter.research_mode != v;
            eng.filter.research_mode = v;
        }
        if let Some(v) = map.get("min_shared_citations").and_then(|v| v.as_u64()) {
            let v = (v as usize).min(20);
            filter_changed |= eng.filter.min_shared_citations != v;
            eng.filter.min_shared_citations = v;
        }
        if let Some(v) = map.get("max_sources_per_paper").and_then(|v| v.as_u64()) {
            let v = (v as usize).min(200);
            filter_changed |= eng.filter.max_sources_per_paper != v;
            eng.filter.max_sources_per_paper = v;
        }

        let mut layout_changed = false;
        if let Some(v) = map.get("spread").and_then(|v| v.as_f64()).map(|v| v as f32) {
            if v.is_finite() {
                eng.params.spread = v.clamp(0.2, 4.0);
                layout_changed = true;
            }
        }
        if let Some(v) = map.get("looseness").and_then(|v| v.as_f64()).map(|v| v as f32) {
            if v.is_finite() {
                eng.params.looseness = v.clamp(0.3, 3.5);
                layout_changed = true;
            }
        }
        if let Some(v) = map.get("cluster_strength").and_then(|v| v.as_f64()).map(|v| v as f32) {
            if v.is_finite() {
                eng.params.cluster_strength = v.clamp(0.0, 2.5);
                layout_changed = true;
            }
        }
        if let Some(v) = map.get("center_gravity").and_then(|v| v.as_f64()).map(|v| v as f32) {
            if v.is_finite() {
                eng.params.center_gravity = v.clamp(0.002, 0.06);
                layout_changed = true;
            }
        }
        if let Some(v) = map.get("show_cluster_bubbles").and_then(|v| v.as_bool()) {
            eng.show_cluster_bubbles = v;
        }
        if let Some(val) = map.get("color_mode") {
            if let Ok(cm) = serde_json::from_value::<ColorMode>(val.clone()) {
                eng.color_mode = cm;
            }
        }
        if let Some(v) = map.get("organic_motion").and_then(|v| v.as_bool()) {
            eng.organic_motion = v;
        }
        if let Some(v) = map.get("organic_activity").and_then(|v| v.as_f64()).map(|v| v as f32) {
            if v.is_finite() {
                eng.organic_activity = v.clamp(0.1, 3.0);
            }
        }

        if filter_changed {
            eng.rebuild_preserving_positions();
        } else if layout_changed {
            eng.layout.energy = eng.layout.energy.max(0.8);
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn step_physics(dt: f32, organic_time: f32) -> f32 {
    let safe_dt = if dt.is_finite() { dt } else { 0.5 };
    let safe_time = if organic_time.is_finite() { organic_time } else { 0.0 };
    ENGINE.with(|e| {
        let eng = &mut *e.borrow_mut();
        if eng.graph.nodes.is_empty() {
            eng.layout.energy = 0.0;
            return 0.0;
        }
        if eng.organic_motion {
            let activity = eng.organic_activity;
            let spread = eng.params.spread;
            eng.layout
                .apply_organic_motion(&eng.graph, safe_time, activity, spread);
            eng.layout.step(&eng.graph, &eng.params, safe_dt.clamp(0.1, 0.7));
        } else if eng.layout.energy > 0.015 {
            eng.layout.step(&eng.graph, &eng.params, safe_dt.clamp(0.1, 0.8));
        }
        eng.layout.energy
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn reheat() {
    ENGINE.with(|e| {
        e.borrow_mut().layout.reheat();
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn drag_node(id: usize, x: f32, y: f32, dx: f32, dy: f32) {
    if !x.is_finite() || !y.is_finite() || !dx.is_finite() || !dy.is_finite() {
        return;
    }
    ENGINE.with(|e| {
        let eng = &mut *e.borrow_mut();
        if id < eng.layout.positions.len() {
            eng.layout.pinned[id] = true;
            eng.layout.positions[id] = [x, y];
            eng.layout.velocities[id] = [0.0, 0.0];
            eng.layout.apply_drag_follow(&eng.graph, id, [dx, dy]);
            eng.layout.energy = 1.0;
            eng.layout.step(&eng.graph, &eng.params, 0.55);
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn release_node(id: usize) {
    ENGINE.with(|e| {
        let mut eng = e.borrow_mut();
        if id < eng.layout.pinned.len() {
            eng.layout.pinned[id] = false;
        }
    });
}

fn extract_render_meta(
    n: &obsidian_graph_viz::graph::GraphNode,
) -> (String, Vec<String>, Option<String>, Option<String>, Option<String>) {
    let doi = research::find_first_doi(&n.key)
        .or_else(|| n.target_url.as_deref().and_then(research::find_first_doi))
        .or_else(|| n.aliases.iter().find_map(|a| research::find_first_doi(a)))
        .or_else(|| research::find_first_doi(&n.label));

    let arxiv = research::find_first_arxiv_id(&n.key)
        .or_else(|| n.target_url.as_deref().and_then(research::find_first_arxiv_id))
        .or_else(|| n.aliases.iter().find_map(|a| research::find_first_arxiv_id(a)))
        .or_else(|| research::find_first_arxiv_id(&n.label))
        .or_else(|| research::find_bare_arxiv_id(&n.label));

    // Extract year from label `(YYYY)` or key/aliases `ref:YYYY:...`
    let mut year: Option<String> = None;
    let mut parsed_author: Option<String> = None;
    let trimmed = n.label.trim();

    if let Some(lp) = trimmed.find(" (") {
        let after = &trimmed[lp + 2..];
        if after.len() >= 5
            && after.as_bytes()[4] == b')'
            && after[..4].chars().all(|c| c.is_ascii_digit())
        {
            year = Some(after[..4].to_string());
            let rest = after[5..].trim();
            if rest.starts_with(':') {
                let auth = trimmed[..lp].trim();
                if !auth.is_empty() {
                    parsed_author = Some(auth.to_string());
                }
            }
        }
    }
    if year.is_none() && trimmed.starts_with('(') && trimmed.len() >= 6 {
        if let Some(rp) = trimmed.find(')') {
            let y = &trimmed[1..rp];
            if y.len() == 4 && y.chars().all(|c| c.is_ascii_digit()) {
                year = Some(y.to_string());
            }
        }
    }
    if year.is_none() {
        let extract_seg_year = |s: &str| -> Option<String> {
            s.split(':')
                .find(|seg| {
                    seg.len() == 4
                        && seg.chars().all(|c| c.is_ascii_digit())
                        && (seg.starts_with("19") || seg.starts_with("20") || seg.starts_with("18"))
                })
                .map(|seg| seg.to_string())
        };
        year = extract_seg_year(&n.key).or_else(|| n.aliases.iter().find_map(|a| extract_seg_year(a)));
    }

    let mut authors = n.authors.clone();
    if authors.is_empty() {
        if let Some(a) = parsed_author {
            authors.push(a);
        }
    }

    // Prefer the longest human-readable alias if the canvas label was truncated with `…`
    let full_title = if n.label.ends_with('…') {
        let prefix = n.label.trim_end_matches('…');
        n.aliases
            .iter()
            .filter(|a| {
                let low = a.to_ascii_lowercase();
                !low.starts_with("doi:")
                    && !low.starts_with("arxiv:")
                    && !low.starts_with("ref:")
                    && !low.starts_with("oa:")
                    && !low.starts_with("http://")
                    && !low.starts_with("https://")
                    && !low.starts_with("note:")
                    && !a.starts_with('@')
            })
            .find(|a| a.starts_with(prefix) && a.len() > n.label.len())
            .cloned()
            .unwrap_or_else(|| n.label.clone())
    } else {
        n.label.clone()
    };

    (full_title, authors, year, doi, arxiv)
}

#[unsafe(no_mangle)]
pub extern "C" fn get_snapshot_json() -> usize {
    let json = ENGINE.with(|e| {
        let eng = e.borrow();
        let nodes: Vec<RenderNode> = eng
            .graph
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let p = eng.layout.positions.get(i).copied().unwrap_or([0.0, 0.0]);
                let (full_title, authors, year, doi, arxiv) = extract_render_meta(n);
                RenderNode {
                    id: n.id,
                    key: n.key.clone(),
                    label: n.label.clone(),
                    full_title,
                    kind: n.kind,
                    x: p[0],
                    y: p[1],
                    radius: node_radius(n, eng.graph.max_in_degree),
                    color: node_color(n, &eng.graph.clusters, eng.graph.max_degree, eng.color_mode),
                    authors,
                    year,
                    doi,
                    arxiv,
                    tags: n.tags.clone(),
                    cluster_id: n.cluster_id,
                    in_degree: n.in_degree,
                    out_degree: n.out_degree,
                    degree: n.degree,
                    rel_path: n.rel_path.clone(),
                    url: n.target_url.clone(),
                }
            })
            .collect();

        let edges: Vec<RenderEdge> = eng
            .graph
            .edges
            .iter()
            .map(|ed| {
                let src = &eng.graph.nodes[ed.source];
                let dst = &eng.graph.nodes[ed.target];
                RenderEdge {
                    source: ed.source,
                    target: ed.target,
                    kind: ed.kind,
                    color: edge_color(
                        ed,
                        src,
                        dst,
                        &eng.graph.clusters,
                        eng.graph.max_degree,
                        eng.color_mode,
                    ),
                    weight: ed.weight,
                    bidirectional: ed.bidirectional,
                    same_cluster: src.cluster_id == dst.cluster_id,
                }
            })
            .collect();

        let clusters: Vec<RenderCluster> = eng
            .graph
            .clusters
            .iter()
            .filter(|c| c.is_orphan_cluster || c.member_ids.len() >= 2)
            .map(|c| RenderCluster {
                id: c.id,
                label: c.display_label.clone(),
                top_tag: c.top_tag.clone(),
                node_count: c.member_ids.len(),
                color: c.color,
                is_orphan_cluster: c.is_orphan_cluster,
            })
            .collect();

        let bubbles: Vec<RenderBubble> = compute_cluster_bubbles(
            &eng.graph,
            &eng.layout.positions,
            eng.params.spread,
            eng.show_cluster_bubbles,
        )
        .into_iter()
        .map(|b| RenderBubble {
            cluster_id: b.cluster_id,
            label: b.label,
            node_count: b.node_count,
            color: b.color,
            polygon: b.polygon,
            label_pos: b.label_pos,
        })
        .collect();

        let snap = FrameSnapshot {
            nodes,
            edges,
            clusters,
            bubbles,
            stats: eng.graph.stats.clone(),
            energy: eng.layout.energy,
        };
        serde_json::to_string(&snap).unwrap_or_else(|_| "{}".to_string())
    });

    store_output(json)
}

#[unsafe(no_mangle)]
pub extern "C" fn export_svg(width: f32, height: f32, show_labels: i32) -> usize {
    let safe_w = if width.is_finite() {
        width.clamp(600.0, 16384.0)
    } else {
        1800.0
    };
    let safe_h = if height.is_finite() {
        height.clamp(400.0, 16384.0)
    } else {
        1200.0
    };
    let svg = ENGINE.with(|e| {
        let eng = e.borrow();
        let opts = ExportOptions {
            width: safe_w,
            height: safe_h,
            show_cluster_bubbles: eng.show_cluster_bubbles,
            show_labels: show_labels != 0,
            color_mode: eng.color_mode,
            spread: eng.params.spread,
        };
        render_svg_string(&eng.graph, &eng.layout.positions, &opts)
    });
    store_output(svg)
}

#[unsafe(no_mangle)]
pub extern "C" fn export_csv() -> usize {
    let csv = ENGINE.with(|e| render_csv_string(&e.borrow().graph));
    store_output(csv)
}

#[unsafe(no_mangle)]
pub extern "C" fn get_bibtex_entries_json() -> usize {
    let json = ENGINE.with(|e| {
        let eng = e.borrow();
        // Build with min_shared_citations = 1 and unlimited max_sources_per_paper so every
        // referenced source is available in the BibTeX picker if the user wants to enable it
        let mut bib_filter = eng.filter.clone();
        bib_filter.min_shared_citations = 1;
        bib_filter.max_sources_per_paper = 0;
        let bib_graph = eng.vault.build_graph(&bib_filter);
        let entries = collect_bib_entries(&bib_graph);
        serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_string())
    });
    store_output(json)
}

#[unsafe(no_mangle)]
pub extern "C" fn export_bibtex_json(keys_ptr: *const u8, keys_len: usize) -> usize {
    let raw = read_utf8(keys_ptr, keys_len);
    let selected: Option<HashSet<String>> = if raw.trim().is_empty() {
        None
    } else {
        serde_json::from_str::<Vec<String>>(&raw)
            .ok()
            .map(|v| v.into_iter().collect())
    };
    let bib = ENGINE.with(|e| {
        let eng = e.borrow();
        let mut bib_filter = eng.filter.clone();
        bib_filter.min_shared_citations = 1;
        bib_filter.max_sources_per_paper = 0;
        let bib_graph = eng.vault.build_graph(&bib_filter);
        render_bibtex_string(&bib_graph, selected.as_ref())
    });
    store_output(bib)
}

#[unsafe(no_mangle)]
pub extern "C" fn export_obsidian_md_json(keys_ptr: *const u8, keys_len: usize) -> usize {
    let raw = read_utf8(keys_ptr, keys_len);
    let selected: Option<HashSet<String>> = if raw.trim().is_empty() {
        None
    } else {
        serde_json::from_str::<Vec<String>>(&raw)
            .ok()
            .map(|v| v.into_iter().collect())
    };
    let md = ENGINE.with(|e| {
        let eng = e.borrow();
        let mut bib_filter = eng.filter.clone();
        bib_filter.min_shared_citations = 1;
        bib_filter.max_sources_per_paper = 0;
        let bib_graph = eng.vault.build_graph(&bib_filter);
        render_obsidian_markdown_string(&bib_graph, selected.as_ref())
    });
    store_output(md)
}

#[unsafe(no_mangle)]
pub extern "C" fn export_state_json() -> usize {
    let json = ENGINE.with(|e| {
        let eng = e.borrow();
        render_state_json(
            &eng.vault,
            &eng.graph,
            &eng.layout.positions,
            &eng.filter,
            &eng.params,
            eng.show_cluster_bubbles,
            eng.color_mode,
        )
    });
    store_output(json)
}

#[unsafe(no_mangle)]
pub extern "C" fn import_state_json(json_ptr: *const u8, json_len: usize) -> i32 {
    let raw = read_utf8(json_ptr, json_len);
    let imported = match parse_state_json(&raw) {
        Ok(s) => s,
        Err(err) => {
            store_output(err);
            return 0;
        }
    };

    let cfg_json = ENGINE.with(|e| {
        let eng = &mut *e.borrow_mut();
        if let Some(cfg) = imported.config {
            eng.filter.research_mode = cfg.research_mode;
            eng.filter.include_orphans = cfg.include_orphans;
            eng.filter.include_images = cfg.include_images;
            eng.filter.include_urls = cfg.include_urls;
            eng.filter.include_unresolved = cfg.include_unresolved;
            eng.filter.include_pdf_sources = cfg.include_pdf_sources;
            eng.filter.min_shared_citations = cfg.min_shared_citations.clamp(1, 20);
            eng.filter.max_sources_per_paper = cfg.max_sources_per_paper.min(200);
            eng.params.spread = cfg.spread.clamp(0.2, 4.0);
            eng.params.looseness = cfg.looseness.clamp(0.3, 3.5);
            eng.params.cluster_strength = cfg.cluster_strength.clamp(0.0, 2.5);
            eng.show_cluster_bubbles = cfg.show_cluster_bubbles;
            eng.color_mode = cfg.color_mode;
        } else {
            // Minimal custom map defaults: clean Obsidian/custom-map mode
            eng.filter.research_mode = false;
            eng.filter.include_orphans = true;
            eng.filter.include_urls = true;
            eng.filter.include_unresolved = true;
            eng.filter.include_pdf_sources = true;
            eng.filter.min_shared_citations = 1;
        }

        eng.vault = imported.vault;
        eng.graph = eng.vault.build_graph(&eng.filter);
        eng.layout = ForceLayout::new(&eng.graph, &eng.params);

        let mut restored = 0usize;
        for (i, node) in eng.graph.nodes.iter().enumerate() {
            if let Some(&pos) = imported.positions.get(&node.key) {
                if pos[0].is_finite() && pos[1].is_finite() {
                    eng.layout.positions[i] = pos;
                    restored += 1;
                }
            }
        }
        if restored * 2 >= eng.graph.nodes.len() && restored > 0 {
            // Already has saved layout coordinates — settle gently without scrambling
            eng.layout.energy = 0.08;
        } else {
            // Minimal custom map without coordinates — run force layout so it opens crisp
            eng.layout.run_iterations(&eng.graph, &eng.params, 220);
            eng.layout.energy = 0.35;
        }

        serde_json::json!({
            "research_mode": eng.filter.research_mode,
            "show_cluster_bubbles": eng.show_cluster_bubbles,
            "include_orphans": eng.filter.include_orphans,
            "include_urls": eng.filter.include_urls,
            "include_unresolved": eng.filter.include_unresolved,
            "include_pdf_sources": eng.filter.include_pdf_sources,
            "min_shared_citations": eng.filter.min_shared_citations,
            "max_sources_per_paper": eng.filter.max_sources_per_paper,
            "spread": eng.params.spread,
            "looseness": eng.params.looseness,
            "cluster_strength": eng.params.cluster_strength,
            "color_mode": eng.color_mode,
        })
        .to_string()
    });

    store_output(cfg_json);
    1
}
