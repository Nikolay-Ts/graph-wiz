//! Lossless JSON graph state serialization & deserialization.
//!
//! Supports two complementary JSON shapes on import:
//! 1. Full lossless `graphviz-state` snapshots exported by the app (including every node's
//!    stable `uid`, `name`, `rel_path`, `aliases`, `authors`, `tags`, `url`, typed `links`,
//!    filter/layout `config`, and saved `(x, y)` node coordinates).
//! 2. Minimal hand-authored custom maps:
//!    ```json
//!    {
//!      "nodes": [
//!        { "uid": "n1", "name": "Consensus", "links": ["n2", "n3"], "tags": ["systems"] },
//!        { "uid": "n2", "name": "Raft", "links": ["n3"] },
//!        { "uid": "n3", "name": "Paxos" }
//!      ]
//!    }
//!    ```

use crate::graph::{FilterConfig, KnowledgeGraph, RawVault};
use crate::layout::LayoutParams;
use crate::parser::{ParsedNote, RawLink, RawLinkKind};
use crate::types::ColorMode;
#[cfg(not(target_arch = "wasm32"))]
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
#[cfg(not(target_arch = "wasm32"))]
use std::fs;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
use std::path::PathBuf;

pub const STATE_FORMAT: &str = "graphviz-state";
pub const STATE_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphState {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default = "default_format")]
    pub format: String,
    #[serde(default)]
    pub config: Option<StateConfig>,
    #[serde(default)]
    pub nodes: Vec<StateNode>,
    /// Optional saved coordinates for virtual nodes (citations, URLs, unresolved links) keyed by stable node key.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub positions: HashMap<String, [f32; 2]>,
}

fn default_version() -> u32 {
    STATE_VERSION
}

fn default_format() -> String {
    STATE_FORMAT.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateConfig {
    #[serde(default)]
    pub research_mode: bool,
    #[serde(default = "default_true")]
    pub show_cluster_bubbles: bool,
    #[serde(default = "default_true")]
    pub include_orphans: bool,
    #[serde(default)]
    pub include_images: bool,
    #[serde(default = "default_true")]
    pub include_urls: bool,
    #[serde(default = "default_true")]
    pub include_unresolved: bool,
    #[serde(default = "default_true")]
    pub include_pdf_sources: bool,
    #[serde(default = "default_min_citations")]
    pub min_shared_citations: usize,
    #[serde(default = "default_max_sources")]
    pub max_sources_per_paper: usize,
    #[serde(default = "default_one")]
    pub spread: f32,
    #[serde(default = "default_looseness")]
    pub looseness: f32,
    #[serde(default = "default_one")]
    pub cluster_strength: f32,
    #[serde(default)]
    pub color_mode: ColorMode,
}

fn default_true() -> bool {
    true
}
fn default_min_citations() -> usize {
    1
}
fn default_max_sources() -> usize {
    10
}
fn default_one() -> f32 {
    1.0
}
fn default_looseness() -> f32 {
    1.35
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateNode {
    /// Stable unique identifier (e.g. `note:path/to/file.md` or custom UID like `n1`).
    #[serde(alias = "id")]
    pub uid: String,
    /// Human-readable display name / title.
    #[serde(alias = "title", alias = "label")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rel_path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<StateLink>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StateLink {
    /// Minimal hand-authored link: just the target UID or node name.
    Uid(String),
    /// Lossless structured link preserving kind and display label.
    Detailed {
        target: String,
        #[serde(default = "default_link_kind")]
        kind: StateLinkKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display: Option<String>,
    },
}

fn default_link_kind() -> StateLinkKind {
    StateLinkKind::WikiLink
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StateLinkKind {
    WikiLink,
    NoteEmbed,
    PdfEmbed,
    MarkdownLink,
    ImageEmbed,
    ExternalUrl,
    Citation,
}

impl From<RawLinkKind> for StateLinkKind {
    fn from(k: RawLinkKind) -> Self {
        match k {
            RawLinkKind::WikiLink => Self::WikiLink,
            RawLinkKind::NoteEmbed => Self::NoteEmbed,
            RawLinkKind::PdfEmbed => Self::PdfEmbed,
            RawLinkKind::MarkdownLink => Self::MarkdownLink,
            RawLinkKind::ImageEmbed => Self::ImageEmbed,
            RawLinkKind::ExternalUrl => Self::ExternalUrl,
            RawLinkKind::Citation => Self::Citation,
        }
    }
}

impl From<StateLinkKind> for RawLinkKind {
    fn from(k: StateLinkKind) -> Self {
        match k {
            StateLinkKind::WikiLink => Self::WikiLink,
            StateLinkKind::NoteEmbed => Self::NoteEmbed,
            StateLinkKind::PdfEmbed => Self::PdfEmbed,
            StateLinkKind::MarkdownLink => Self::MarkdownLink,
            StateLinkKind::ImageEmbed => Self::ImageEmbed,
            StateLinkKind::ExternalUrl => Self::ExternalUrl,
            StateLinkKind::Citation => Self::Citation,
        }
    }
}

/// Builds a lossless `GraphState` from the current vault, visible graph, layout positions,
/// and configuration. Contains zero raw note body text — only metadata, links, and positions.
pub fn build_state_snapshot(
    vault: &RawVault,
    graph: &KnowledgeGraph,
    positions: &[[f32; 2]],
    filter: &FilterConfig,
    params: &LayoutParams,
    show_cluster_bubbles: bool,
    color_mode: ColorMode,
) -> GraphState {
    let mut pos_by_key: HashMap<String, [f32; 2]> = HashMap::with_capacity(graph.nodes.len());
    for (idx, node) in graph.nodes.iter().enumerate() {
        if let Some(&p) = positions.get(idx) {
            if p[0].is_finite() && p[1].is_finite() {
                pos_by_key.insert(node.key.clone(), [round2(p[0]), round2(p[1])]);
            }
        }
    }

    let mut note_uids: HashMap<String, String> = HashMap::with_capacity(vault.notes.len());
    let mut state_nodes: Vec<StateNode> = Vec::with_capacity(vault.notes.len());

    for note in &vault.notes {
        let uid = format!("note:{}", note.rel_path.to_ascii_lowercase());
        note_uids.insert(note.rel_path.to_ascii_lowercase(), uid.clone());
        let saved_pos = pos_by_key.remove(&uid);

        let links: Vec<StateLink> = note
            .links
            .iter()
            .map(|l| StateLink::Detailed {
                target: l.target.clone(),
                kind: l.kind.clone().into(),
                display: l.display.clone(),
            })
            .collect();

        state_nodes.push(StateNode {
            uid,
            name: note.title.clone(),
            rel_path: Some(note.rel_path.clone()),
            aliases: note.aliases.clone(),
            authors: note.authors.clone(),
            tags: note.tags.clone(),
            url: note.url.clone(),
            x: saved_pos.map(|p| p[0]),
            y: saved_pos.map(|p| p[1]),
            links,
        });
    }

    GraphState {
        version: STATE_VERSION,
        format: STATE_FORMAT.to_string(),
        config: Some(StateConfig {
            research_mode: filter.research_mode,
            show_cluster_bubbles,
            include_orphans: filter.include_orphans,
            include_images: filter.include_images,
            include_urls: filter.include_urls,
            include_unresolved: filter.include_unresolved,
            include_pdf_sources: filter.include_pdf_sources,
            min_shared_citations: filter.min_shared_citations,
            max_sources_per_paper: filter.max_sources_per_paper,
            spread: round2(params.spread),
            looseness: round2(params.looseness),
            cluster_strength: round2(params.cluster_strength),
            color_mode,
        }),
        nodes: state_nodes,
        positions: pos_by_key,
    }
}

pub fn render_state_json(
    vault: &RawVault,
    graph: &KnowledgeGraph,
    positions: &[[f32; 2]],
    filter: &FilterConfig,
    params: &LayoutParams,
    show_cluster_bubbles: bool,
    color_mode: ColorMode,
) -> String {
    let state = build_state_snapshot(
        vault,
        graph,
        positions,
        filter,
        params,
        show_cluster_bubbles,
        color_mode,
    );
    serde_json::to_string_pretty(&state).unwrap_or_else(|_| "{}".to_string())
}

#[cfg(not(target_arch = "wasm32"))]
pub fn export_state_json(
    path: &Path,
    vault: &RawVault,
    graph: &KnowledgeGraph,
    positions: &[[f32; 2]],
    filter: &FilterConfig,
    params: &LayoutParams,
    show_cluster_bubbles: bool,
    color_mode: ColorMode,
) -> Result<usize> {
    let state = build_state_snapshot(
        vault,
        graph,
        positions,
        filter,
        params,
        show_cluster_bubbles,
        color_mode,
    );
    let count = state.nodes.len();
    let json = serde_json::to_string(&state)?;
    fs::write(path, json)
        .with_context(|| format!("Failed to write state JSON to {}", path.display()))?;
    Ok(count)
}

pub struct ImportedState {
    pub vault: RawVault,
    pub config: Option<StateConfig>,
    pub positions: HashMap<String, [f32; 2]>,
}

/// Parses a `GraphState` JSON string (either full exported snapshot or minimal custom map)
/// into a `RawVault`, optional `StateConfig`, and saved `(x, y)` position map keyed by node key.
pub fn parse_state_json(json_str: &str) -> Result<ImportedState, String> {
    let state: GraphState =
        serde_json::from_str(json_str).map_err(|e| format!("Invalid JSON state: {e}"))?;
    if state.nodes.is_empty() {
        return Err("JSON state contains no nodes.".to_string());
    }

    let mut notes: Vec<ParsedNote> = Vec::with_capacity(state.nodes.len());
    let mut positions: HashMap<String, [f32; 2]> = state.positions;

    for (idx, sn) in state.nodes.into_iter().enumerate() {
        let clean_uid = sn.uid.trim().to_string();
        let uid = if clean_uid.is_empty() {
            format!("node-{}", idx + 1)
        } else {
            clean_uid
        };
        let clean_name = sn.name.trim().to_string();
        let title = if clean_name.is_empty() {
            uid.clone()
        } else {
            clean_name
        };

        let rel_path = sn
            .rel_path
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| {
                uid.strip_prefix("note:")
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("{uid}.md"))
            });

        let node_key = format!("note:{}", rel_path.to_ascii_lowercase());
        if let (Some(x), Some(y)) = (sn.x, sn.y) {
            if x.is_finite() && y.is_finite() {
                positions.insert(node_key, [x, y]);
            }
        }

        let mut aliases = sn.aliases;
        // Register UID (both raw and stripped of `note:` prefix) so links by UID always resolve!
        push_unique_ci(&mut aliases, &uid);
        if let Some(stripped) = uid.strip_prefix("note:") {
            push_unique_ci(&mut aliases, stripped);
        }

        let links: Vec<RawLink> = sn
            .links
            .into_iter()
            .filter_map(|l| match l {
                StateLink::Uid(t) => {
                    let target = t.trim().to_string();
                    if target.is_empty() {
                        None
                    } else {
                        let kind = infer_link_kind(&target);
                        Some(RawLink {
                            target,
                            display: None,
                            kind,
                        })
                    }
                }
                StateLink::Detailed {
                    target,
                    kind,
                    display,
                } => {
                    let target = target.trim().to_string();
                    if target.is_empty() {
                        None
                    } else {
                        Some(RawLink {
                            target,
                            display,
                            kind: kind.into(),
                        })
                    }
                }
            })
            .collect();

        notes.push(ParsedNote {
            path: PathBuf::new(),
            rel_path,
            title,
            aliases,
            authors: sn.authors,
            tags: sn.tags,
            links,
            url: sn.url,
        });
    }

    Ok(ImportedState {
        vault: RawVault::new(notes, PathBuf::from("imported-state")),
        config: state.config,
        positions,
    })
}

fn infer_link_kind(target: &str) -> RawLinkKind {
    let low = target.to_ascii_lowercase();
    if low.starts_with("doi:") || low.starts_with("arxiv:") || low.starts_with("ref:") {
        RawLinkKind::Citation
    } else if low.starts_with("http://") || low.starts_with("https://") {
        RawLinkKind::ExternalUrl
    } else if low.ends_with(".pdf") {
        RawLinkKind::PdfEmbed
    } else {
        RawLinkKind::WikiLink
    }
}

fn push_unique_ci(vec: &mut Vec<String>, val: &str) {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return;
    }
    let low = trimmed.to_ascii_lowercase();
    if !vec.iter().any(|x| x.to_ascii_lowercase() == low) {
        vec.push(trimmed.to_string());
    }
}

fn round2(v: f32) -> f32 {
    (v * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::ForceLayout;
    use crate::parser::parse_markdown_content;

    #[test]
    fn roundtrips_full_state_and_imports_minimal_custom_map() {
        let notes = vec![
            parse_markdown_content(
                "#consensus See [[Raft]] and https://raft.github.io/",
                PathBuf::from("Overview.md"),
                "Overview.md".into(),
                "Overview".into(),
            ),
            parse_markdown_content(
                "#consensus Builds on [[Overview]]",
                PathBuf::from("Raft.md"),
                "Raft.md".into(),
                "Raft".into(),
            ),
        ];
        let vault = RawVault::new(notes, PathBuf::from("."));
        let filter = FilterConfig::default();
        let params = LayoutParams::default();
        let graph = vault.build_graph(&filter);
        let mut layout = ForceLayout::new(&graph, &params);
        layout.run_iterations(&graph, &params, 20);

        let json = render_state_json(
            &vault,
            &graph,
            &layout.positions,
            &filter,
            &params,
            true,
            ColorMode::Cluster,
        );
        let imported = parse_state_json(&json).expect("roundtrip parse");
        assert_eq!(imported.vault.notes.len(), 2);
        assert!(imported.positions.len() >= 2);
        assert_eq!(imported.config.as_ref().map(|c| c.research_mode), Some(false));

        // Minimal custom map using bare string UIDs
        let custom = r#"{
            "nodes": [
                { "uid": "u1", "name": "Alpha", "links": ["u2", "https://example.com"], "tags": ["core"] },
                { "uid": "u2", "name": "Beta", "links": ["u1"] }
            ]
        }"#;
        let custom_imp = parse_state_json(custom).expect("minimal custom map");
        let custom_graph = custom_imp.vault.build_graph(&FilterConfig::default());
        assert_eq!(custom_graph.stats.visible_notes, 2);
        assert_eq!(custom_graph.stats.visible_urls, 1);
        assert!(custom_graph.edges.len() >= 2);
    }
}
