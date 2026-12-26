use crate::clustering;
use crate::parser::{ParsedNote, RawLinkKind};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum NodeKind {
    Note,
    UnresolvedNote,
    Image,
    Url,
    Citation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum EdgeKind {
    WikiLink,
    NoteEmbed,
    MarkdownLink,
    ImageEmbed,
    ExternalUrl,
    Citation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterConfig {
    pub include_orphans: bool,
    pub include_images: bool,
    pub include_urls: bool,
    pub include_unresolved: bool,
    pub include_pdf_sources: bool,
    pub research_mode: bool,
    /// Minimum number of papers citing an external source node to keep it (0 = auto: 2 when shared sources exist, else 1)
    pub min_shared_citations: usize,
    /// Maximum external cited sources kept per paper in research mode, strictly prioritizing shared sources cited by more papers (0 = unlimited, default = 10)
    pub max_sources_per_paper: usize,
}

impl Default for FilterConfig {
    fn default() -> Self {
        Self {
            include_orphans: true,
            include_images: false,
            include_urls: true,
            include_unresolved: true,
            include_pdf_sources: true,
            research_mode: false,
            min_shared_citations: 0,
            max_sources_per_paper: 10,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GraphNode {
    pub id: usize,
    pub key: String,
    pub label: String,
    pub rel_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_url: Option<String>,
    pub kind: NodeKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    pub authors: Vec<String>,
    pub tags: Vec<String>,
    pub cluster_id: usize,
    pub in_degree: usize,
    pub out_degree: usize,
    pub degree: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct GraphEdge {
    pub source: usize,
    pub target: usize,
    pub kind: EdgeKind,
    pub weight: f32,
    pub bidirectional: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClusterInfo {
    pub id: usize,
    pub member_ids: Vec<usize>,
    pub top_tag: Option<String>,
    pub top_tag_count: usize,
    pub display_label: String,
    pub color: [u8; 3],
    pub is_orphan_cluster: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct GraphStats {
    pub scanned_files: usize,
    pub visible_nodes: usize,
    pub visible_notes: usize,
    pub visible_unresolved: usize,
    pub visible_images: usize,
    pub visible_urls: usize,
    pub visible_citations: usize,
    pub visible_edges: usize,
    pub hidden_orphans: usize,
    pub hidden_images: usize,
    pub hidden_urls: usize,
    pub hidden_unresolved: usize,
    pub hidden_pdf_sources: usize,
    pub hidden_citations: usize,
    pub multi_node_clusters: usize,
    pub research_mode: bool,
    pub effective_min_citations: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct KnowledgeGraph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub clusters: Vec<ClusterInfo>,
    pub stats: GraphStats,
    pub max_degree: usize,
    pub max_in_degree: usize,
}

#[derive(Debug, Clone)]
pub struct RawVault {
    pub notes: Vec<ParsedNote>,
    #[allow(dead_code)]
    pub root: PathBuf,
    by_rel_no_ext: HashMap<String, usize>,
    by_stem: HashMap<String, Vec<usize>>,
    by_alias: HashMap<String, usize>,
}

impl RawVault {
    pub fn new(notes: Vec<ParsedNote>, root: PathBuf) -> Self {
        let mut by_rel_no_ext = HashMap::new();
        let mut by_stem: HashMap<String, Vec<usize>> = HashMap::new();
        let mut by_alias = HashMap::new();

        for (idx, note) in notes.iter().enumerate() {
            let rel_no_ext = strip_md_extension(&note.rel_path).to_ascii_lowercase();
            by_rel_no_ext.insert(rel_no_ext, idx);

            let stem_key = note.title.to_ascii_lowercase();
            by_stem.entry(stem_key).or_default().push(idx);

            for alias in &note.aliases {
                let alias_key = alias.trim().to_ascii_lowercase();
                if !alias_key.is_empty() {
                    by_alias.entry(alias_key).or_insert(idx);
                }
            }
        }

        Self {
            notes,
            root,
            by_rel_no_ext,
            by_stem,
            by_alias,
        }
    }

    fn resolve_note_target(&self, source_idx: usize, raw_target: &str) -> Option<usize> {
        let cleaned = raw_target
            .replace('\\', "/")
            .trim()
            .trim_start_matches("./")
            .to_string();
        if cleaned.is_empty() {
            return None;
        }

        let no_ext = strip_md_extension(&cleaned);
        let lower = no_ext.to_ascii_lowercase();

        // 1. Direct relative path from vault root
        if let Some(&idx) = self.by_rel_no_ext.get(&lower) {
            return Some(idx);
        }

        // 2. Relative path from source note's parent folder (handles ../ and sibling files)
        let source_rel = &self.notes[source_idx].rel_path;
        if let Some(parent) = Path::new(source_rel).parent() {
            let joined = normalize_rel_path(&parent.join(no_ext));
            if let Some(&idx) = self.by_rel_no_ext.get(&joined.to_ascii_lowercase()) {
                return Some(idx);
            }
        }

        // 3. Exact filename stem match (Obsidian shortest-path linking)
        let target_stem = Path::new(no_ext)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(no_ext)
            .to_ascii_lowercase();

        if let Some(candidates) = self.by_stem.get(&target_stem) {
            if candidates.len() == 1 {
                return Some(candidates[0]);
            }
            // If target includes subpath components, prefer suffix match
            let suffix = format!("/{lower}");
            for &cand in candidates {
                let cand_rel = strip_md_extension(&self.notes[cand].rel_path).to_ascii_lowercase();
                if cand_rel == lower || cand_rel.ends_with(&suffix) {
                    return Some(cand);
                }
            }
            // Otherwise prefer same folder as source note
            let source_parent = Path::new(source_rel).parent();
            for &cand in candidates {
                if Path::new(&self.notes[cand].rel_path).parent() == source_parent {
                    return Some(cand);
                }
            }
            return Some(candidates[0]);
        }

        // 4. Frontmatter alias match
        if let Some(&idx) = self.by_alias.get(&lower) {
            return Some(idx);
        }

        None
    }

    fn is_pdf_source_note(&self, note_idx: usize) -> bool {
        let note = &self.notes[note_idx];
        let has_source_tag = note
            .tags
            .iter()
            .any(|t| t == "source" || t == "sources" || t.starts_with("source/"));
        if !has_source_tag {
            return false;
        }
        // Matches files tagged #source that contain an Obsidian ![[...]] embed link
        // pointing to a PDF or a non-Markdown embedded file (ignoring pasted images).
        note.links.iter().any(|link| match link.kind {
            RawLinkKind::PdfEmbed => true,
            RawLinkKind::NoteEmbed => self.resolve_note_target(note_idx, &link.target).is_none(),
            _ => false,
        })
    }

    pub fn build_graph(&self, filter: &FilterConfig) -> KnowledgeGraph {
        let mut excluded_note_indices = HashSet::new();
        if !filter.include_pdf_sources {
            for idx in 0..self.notes.len() {
                if self.is_pdf_source_note(idx) {
                    excluded_note_indices.insert(idx);
                }
            }
        }

        let mut nodes: Vec<GraphNode> = Vec::with_capacity(self.notes.len());
        let mut key_to_id: HashMap<String, usize> = HashMap::new();
        let mut note_idx_to_node_id: Vec<Option<usize>> = vec![None; self.notes.len()];

        for (note_idx, note) in self.notes.iter().enumerate() {
            if excluded_note_indices.contains(&note_idx) {
                continue;
            }
            let key = format!("note:{}", note.rel_path.to_ascii_lowercase());
            let id = nodes.len();
            key_to_id.insert(key.clone(), id);
            note_idx_to_node_id[note_idx] = Some(id);
            let file_path = if note.path.as_os_str().is_empty() {
                None
            } else {
                Some(note.path.clone())
            };
            nodes.push(GraphNode {
                id,
                key,
                label: note.title.clone(),
                rel_path: Some(note.rel_path.clone()),
                file_path,
                target_url: note.url.clone(),
                kind: NodeKind::Note,
                aliases: note.aliases.clone(),
                authors: note.authors.clone(),
                tags: note.tags.clone(),
                cluster_id: 0,
                in_degree: 0,
                out_degree: 0,
                degree: 0,
            });
        }

        let mut stats = GraphStats {
            scanned_files: self.notes.len(),
            hidden_pdf_sources: excluded_note_indices.len(),
            research_mode: filter.research_mode,
            ..Default::default()
        };

        // Track hidden unique external targets for informative stats
        let mut hidden_img_keys = HashSet::new();
        let mut hidden_url_keys = HashSet::new();
        let mut hidden_unresolved_keys = HashSet::new();

        // Aggregate directed edges (source, target) -> (EdgeKind, weight)
        let mut edge_map: BTreeMap<(usize, usize), (EdgeKind, f32)> = BTreeMap::new();

        for (raw_source_idx, note) in self.notes.iter().enumerate() {
            let Some(source_id) = note_idx_to_node_id[raw_source_idx] else {
                continue;
            };
            for link in &note.links {
                let (target_id, edge_kind) = match link.kind {
                    RawLinkKind::ImageEmbed => {
                        let norm_key = format!("img:{}", link.target.to_ascii_lowercase());
                        if !filter.include_images {
                            hidden_img_keys.insert(norm_key);
                            continue;
                        }
                        let resolved_img = self.resolve_attachment_path(raw_source_idx, &link.target);
                        let tid = get_or_insert_virtual_node(
                            &mut nodes,
                            &mut key_to_id,
                            norm_key,
                            short_image_label(&link.target),
                            NodeKind::Image,
                            resolved_img,
                            None,
                        );
                        (tid, EdgeKind::ImageEmbed)
                    }
                    RawLinkKind::ExternalUrl => {
                        let norm_key = format!("url:{}", link.target.to_ascii_lowercase());
                        if !filter.include_urls {
                            hidden_url_keys.insert(norm_key);
                            continue;
                        }
                        let label = link
                            .display
                            .as_deref()
                            .filter(|d| d.len() <= 36)
                            .map(|d| d.to_string())
                            .unwrap_or_else(|| short_url_label(&link.target));
                        let tid = get_or_insert_virtual_node(
                            &mut nodes,
                            &mut key_to_id,
                            norm_key,
                            label,
                            NodeKind::Url,
                            None,
                            Some(link.target.clone()),
                        );
                        (tid, EdgeKind::ExternalUrl)
                    }
                    RawLinkKind::PdfEmbed => {
                        if !filter.include_pdf_sources {
                            continue;
                        }
                        let clean_name = link.target.replace('\\', "/").trim().to_string();
                        let norm_key = format!("unresolved:{}", clean_name.to_ascii_lowercase());
                        if !filter.include_unresolved {
                            hidden_unresolved_keys.insert(norm_key);
                            continue;
                        }
                        let label = Path::new(&clean_name)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or(&clean_name)
                            .to_string();
                        let resolved_pdf = self.resolve_attachment_path(raw_source_idx, &link.target);
                        let tid = get_or_insert_virtual_node(
                            &mut nodes,
                            &mut key_to_id,
                            norm_key,
                            label,
                            NodeKind::UnresolvedNote,
                            resolved_pdf,
                            None,
                        );
                        (tid, EdgeKind::NoteEmbed)
                    }
                    RawLinkKind::Citation => {
                        // Try matching an input paper first (by DOI, arXiv, citekey, title slug, or stem)
                        let resolved_raw = self.resolve_note_target(raw_source_idx, &link.target).or_else(|| {
                            // Also try stripped ref:title:<slug> if target was ref:<year>:<slug>
                            if let Some(rest) = link.target.strip_prefix("ref:") {
                                if let Some((_, slug)) = rest.split_once(':') {
                                    let title_alias = format!("ref:title:{slug}");
                                    return self.resolve_note_target(raw_source_idx, &title_alias);
                                }
                            }
                            None
                        });
                        if let Some(resolved_raw_idx) = resolved_raw {
                            let Some(resolved_node_id) = note_idx_to_node_id[resolved_raw_idx]
                            else {
                                continue;
                            };
                            if resolved_node_id == source_id {
                                continue;
                            }
                            (resolved_node_id, EdgeKind::Citation)
                        } else {
                            let canonical_lower = link.target.trim().to_ascii_lowercase();
                            let norm_key = format!("cite:{canonical_lower}");
                            let target_url = citation_target_url(&canonical_lower);
                            let label = link
                                .display
                                .clone()
                                .unwrap_or_else(|| prettify_citation_key(&link.target));
                            let tid = get_or_insert_virtual_node(
                                &mut nodes,
                                &mut key_to_id,
                                norm_key,
                                label.clone(),
                                NodeKind::Citation,
                                None,
                                target_url,
                            );
                            // Upgrade terse DOI:/arXiv: labels if another paper provided a richer title label
                            if let Some(existing) = nodes.get_mut(tid) {
                                if (existing.label.starts_with("DOI:")
                                    || existing.label.starts_with("arXiv:"))
                                    && !label.starts_with("DOI:")
                                    && !label.starts_with("arXiv:")
                                {
                                    existing.label = label;
                                }
                            }
                            (tid, EdgeKind::Citation)
                        }
                    }
                    RawLinkKind::WikiLink | RawLinkKind::NoteEmbed | RawLinkKind::MarkdownLink => {
                        let ek = match link.kind {
                            RawLinkKind::WikiLink => EdgeKind::WikiLink,
                            RawLinkKind::NoteEmbed => EdgeKind::NoteEmbed,
                            RawLinkKind::MarkdownLink => EdgeKind::MarkdownLink,
                            _ => EdgeKind::WikiLink,
                        };
                        if let Some(resolved_raw_idx) =
                            self.resolve_note_target(raw_source_idx, &link.target)
                        {
                            // If target was an excluded PDF source note, drop the link cleanly
                            let Some(resolved_node_id) = note_idx_to_node_id[resolved_raw_idx]
                            else {
                                continue;
                            };
                            if resolved_node_id == source_id {
                                continue;
                            }
                            (resolved_node_id, ek)
                        } else {
                            let clean_name = strip_md_extension(&link.target)
                                .replace('\\', "/")
                                .trim()
                                .to_string();
                            let norm_key = format!("unresolved:{}", clean_name.to_ascii_lowercase());
                            if !filter.include_unresolved {
                                hidden_unresolved_keys.insert(norm_key);
                                continue;
                            }
                            let label = Path::new(&clean_name)
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or(&clean_name)
                                .to_string();
                            let tid = get_or_insert_virtual_node(
                                &mut nodes,
                                &mut key_to_id,
                                norm_key,
                                label,
                                NodeKind::UnresolvedNote,
                                None,
                                None,
                            );
                            (tid, ek)
                        }
                    }
                };

                if target_id == source_id {
                    continue;
                }

                edge_map
                    .entry((source_id, target_id))
                    .and_modify(|e| e.1 += 1.0)
                    .or_insert((edge_kind, 1.0));
            }
        }

        stats.hidden_images = hidden_img_keys.len();
        stats.hidden_urls = hidden_url_keys.len();
        stats.hidden_unresolved = hidden_unresolved_keys.len();

        // Build edge list and compute degrees
        let directed_keys: HashSet<(usize, usize)> = edge_map.keys().copied().collect();
        let mut edges: Vec<GraphEdge> = Vec::with_capacity(edge_map.len());
        let mut seen_undirected_pairs: HashSet<(usize, usize)> = HashSet::new();

        for (&(src, dst), &(kind, weight)) in &edge_map {
            let reverse_exists = directed_keys.contains(&(dst, src));
            nodes[src].out_degree += 1;
            nodes[dst].in_degree += 1;

            if reverse_exists {
                let pair = if src < dst { (src, dst) } else { (dst, src) };
                if !seen_undirected_pairs.insert(pair) {
                    continue;
                }
                let rev_weight = edge_map.get(&(dst, src)).map(|e| e.1).unwrap_or(0.0);
                edges.push(GraphEdge {
                    source: src,
                    target: dst,
                    kind,
                    weight: weight + rev_weight,
                    bidirectional: true,
                });
            } else {
                edges.push(GraphEdge {
                    source: src,
                    target: dst,
                    kind,
                    weight,
                    bidirectional: false,
                });
            }
        }

        for node in &mut nodes {
            node.degree = node.in_degree + node.out_degree;
        }

        // In research mode, filter external Citation nodes to common sources (>= effective_min_citations)
        // so single-paper leaf references don't drown out the shared literature network.
        if filter.research_mode {
            let max_cite_in = nodes
                .iter()
                .filter(|n| n.kind == NodeKind::Citation)
                .map(|n| n.in_degree)
                .max()
                .unwrap_or(0);

            let effective_min = if filter.min_shared_citations > 0 {
                filter.min_shared_citations
            } else if max_cite_in >= 2 && self.notes.len() >= 2 {
                2
            } else {
                1
            };
            stats.effective_min_citations = effective_min;

            if effective_min > 1 {
                let mut old_to_new: Vec<Option<usize>> = vec![None; nodes.len()];
                let mut kept_nodes = Vec::with_capacity(nodes.len());

                for node in nodes.into_iter() {
                    if node.kind == NodeKind::Citation && node.in_degree < effective_min {
                        stats.hidden_citations += 1;
                    } else {
                        let new_id = kept_nodes.len();
                        old_to_new[node.id] = Some(new_id);
                        let mut updated = node;
                        updated.id = new_id;
                        updated.in_degree = 0;
                        updated.out_degree = 0;
                        updated.degree = 0;
                        kept_nodes.push(updated);
                    }
                }

                let mut kept_edges = Vec::with_capacity(edges.len());
                for mut edge in edges {
                    if let (Some(ns), Some(nt)) = (old_to_new[edge.source], old_to_new[edge.target])
                    {
                        edge.source = ns;
                        edge.target = nt;
                        kept_nodes[ns].out_degree += 1;
                        kept_nodes[nt].in_degree += 1;
                        if edge.bidirectional {
                            kept_nodes[nt].out_degree += 1;
                            kept_nodes[ns].in_degree += 1;
                        }
                        kept_edges.push(edge);
                    }
                }

                for node in &mut kept_nodes {
                    node.degree = node.in_degree + node.out_degree;
                }

                nodes = kept_nodes;
                edges = kept_edges;
            }

            // Cap external parsed Citation sources per paper (default 10), strictly prioritizing
            // shared sources cited by more distinct papers so shared foundations always surface first!
            if filter.max_sources_per_paper > 0 {
                let cap = filter.max_sources_per_paper;
                let n_len = nodes.len();
                let mut distinct_citers: Vec<HashSet<usize>> = vec![HashSet::new(); n_len];
                for edge in &edges {
                    if edge.source < n_len && edge.target < n_len {
                        if nodes[edge.source].kind == NodeKind::Note
                            && nodes[edge.target].kind == NodeKind::Citation
                        {
                            distinct_citers[edge.target].insert(edge.source);
                        }
                        if edge.bidirectional
                            && nodes[edge.target].kind == NodeKind::Note
                            && nodes[edge.source].kind == NodeKind::Citation
                        {
                            distinct_citers[edge.source].insert(edge.target);
                        }
                    }
                }

                // Collect outgoing Citation edge indices per Note paper
                let mut paper_cite_edges: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n_len];
                for (e_idx, edge) in edges.iter().enumerate() {
                    if edge.source < n_len
                        && edge.target < n_len
                        && nodes[edge.source].kind == NodeKind::Note
                        && nodes[edge.target].kind == NodeKind::Citation
                    {
                        paper_cite_edges[edge.source].push((e_idx, edge.target));
                    }
                }

                let mut dropped_edge = vec![false; edges.len()];
                let mut any_dropped = false;
                for list in &mut paper_cite_edges {
                    if list.len() <= cap {
                        continue;
                    }
                    // Highest distinct-paper share count first, then edge weight, then deterministic key
                    list.sort_by(|&(ea, ta), &(eb, tb)| {
                        distinct_citers[tb]
                            .len()
                            .cmp(&distinct_citers[ta].len())
                            .then_with(|| {
                                edges[eb]
                                    .weight
                                    .partial_cmp(&edges[ea].weight)
                                    .unwrap_or(std::cmp::Ordering::Equal)
                            })
                            .then_with(|| nodes[ta].key.cmp(&nodes[tb].key))
                    });
                    for &(e_idx, _) in &list[cap..] {
                        dropped_edge[e_idx] = true;
                        any_dropped = true;
                    }
                }

                if any_dropped {
                    let mut surviving_cite_in = vec![0usize; n_len];
                    for (e_idx, edge) in edges.iter().enumerate() {
                        if !dropped_edge[e_idx] {
                            surviving_cite_in[edge.target] += 1;
                            if edge.bidirectional {
                                surviving_cite_in[edge.source] += 1;
                            }
                        }
                    }

                    let mut old_to_new: Vec<Option<usize>> = vec![None; n_len];
                    let mut kept_nodes = Vec::with_capacity(n_len);
                    for node in nodes.into_iter() {
                        if node.kind == NodeKind::Citation && surviving_cite_in[node.id] == 0 {
                            stats.hidden_citations += 1;
                        } else {
                            let new_id = kept_nodes.len();
                            old_to_new[node.id] = Some(new_id);
                            let mut updated = node;
                            updated.id = new_id;
                            updated.in_degree = 0;
                            updated.out_degree = 0;
                            updated.degree = 0;
                            kept_nodes.push(updated);
                        }
                    }

                    let mut kept_edges = Vec::with_capacity(edges.len());
                    for (e_idx, mut edge) in edges.into_iter().enumerate() {
                        if dropped_edge[e_idx] {
                            continue;
                        }
                        if let (Some(ns), Some(nt)) =
                            (old_to_new[edge.source], old_to_new[edge.target])
                        {
                            edge.source = ns;
                            edge.target = nt;
                            kept_nodes[ns].out_degree += 1;
                            kept_nodes[nt].in_degree += 1;
                            if edge.bidirectional {
                                kept_nodes[nt].out_degree += 1;
                                kept_nodes[ns].in_degree += 1;
                            }
                            kept_edges.push(edge);
                        }
                    }

                    for node in &mut kept_nodes {
                        node.degree = node.in_degree + node.out_degree;
                    }

                    nodes = kept_nodes;
                    edges = kept_edges;
                }
            }
        }

        // Filter orphans if requested (after image/url/unresolved/citation filters have been applied)
        if !filter.include_orphans {
            let mut old_to_new: Vec<Option<usize>> = vec![None; nodes.len()];
            let mut kept_nodes = Vec::with_capacity(nodes.len());

            for node in nodes.into_iter() {
                if node.degree == 0 {
                    stats.hidden_orphans += 1;
                } else {
                    let new_id = kept_nodes.len();
                    old_to_new[node.id] = Some(new_id);
                    let mut updated = node;
                    updated.id = new_id;
                    kept_nodes.push(updated);
                }
            }

            let mut kept_edges = Vec::with_capacity(edges.len());
            for mut edge in edges {
                if let (Some(ns), Some(nt)) = (old_to_new[edge.source], old_to_new[edge.target]) {
                    edge.source = ns;
                    edge.target = nt;
                    kept_edges.push(edge);
                }
            }

            nodes = kept_nodes;
            edges = kept_edges;
        }

        let max_degree = nodes.iter().map(|n| n.degree).max().unwrap_or(1).max(1);
        let max_in_degree = nodes.iter().map(|n| n.in_degree).max().unwrap_or(1).max(1);

        stats.visible_nodes = nodes.len();
        stats.visible_edges = edges.len();
        for node in &nodes {
            match node.kind {
                NodeKind::Note => stats.visible_notes += 1,
                NodeKind::UnresolvedNote => stats.visible_unresolved += 1,
                NodeKind::Image => stats.visible_images += 1,
                NodeKind::Url => stats.visible_urls += 1,
                NodeKind::Citation => stats.visible_citations += 1,
            }
        }

        let mut graph = KnowledgeGraph {
            nodes,
            edges,
            clusters: Vec::new(),
            stats,
            max_degree,
            max_in_degree,
        };

        clustering::assign_clusters(&mut graph);
        graph.stats.multi_node_clusters = graph
            .clusters
            .iter()
            .filter(|c| !c.is_orphan_cluster && c.member_ids.len() >= 2)
            .count();

        graph
    }
    fn resolve_attachment_path(&self, _source_idx: usize, _raw_target: &str) -> Option<PathBuf> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let clean = _raw_target
                .split(['?', '#'])
                .next()
                .unwrap_or(_raw_target)
                .trim();
            if clean.is_empty() || clean.starts_with("http://") || clean.starts_with("https://") {
                return None;
            }
            if let Some(parent) = self.notes[_source_idx].path.parent() {
                let candidate = parent.join(clean);
                if candidate.exists() {
                    return Some(candidate);
                }
            }
            let from_root = self.root.join(clean);
            if from_root.exists() {
                return Some(from_root);
            }
        }
        None
    }
}

fn get_or_insert_virtual_node(
    nodes: &mut Vec<GraphNode>,
    key_to_id: &mut HashMap<String, usize>,
    key: String,
    label: String,
    kind: NodeKind,
    file_path: Option<PathBuf>,
    target_url: Option<String>,
) -> usize {
    if let Some(&id) = key_to_id.get(&key) {
        return id;
    }
    let id = nodes.len();
    key_to_id.insert(key.clone(), id);
    nodes.push(GraphNode {
        id,
        key,
        label,
        rel_path: None,
        file_path,
        target_url,
        kind,
        aliases: Vec::new(),
        authors: Vec::new(),
        tags: Vec::new(),
        cluster_id: 0,
        in_degree: 0,
        out_degree: 0,
        degree: 0,
    });
    id
}

fn strip_md_extension(path: &str) -> &str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".md") {
        &path[..path.len() - 3]
    } else if lower.ends_with(".markdown") {
        &path[..path.len() - 9]
    } else {
        path
    }
}

fn normalize_rel_path(path: &Path) -> String {
    let mut stack: Vec<String> = Vec::new();
    for comp in path.components() {
        match comp {
            std::path::Component::Normal(s) => stack.push(s.to_string_lossy().to_string()),
            std::path::Component::ParentDir => {
                stack.pop();
            }
            std::path::Component::CurDir => {}
            _ => {}
        }
    }
    stack.join("/")
}

fn short_image_label(target: &str) -> String {
    let clean = target.split(['?', '#']).next().unwrap_or(target);
    let fname = clean
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(clean)
        .trim();
    truncate_label(fname, 28)
}

fn short_url_label(url: &str) -> String {
    let stripped = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url)
        .strip_prefix("www.")
        .unwrap_or_else(|| {
            url.strip_prefix("https://")
                .or_else(|| url.strip_prefix("http://"))
                .unwrap_or(url)
        });
    truncate_label(stripped, 30)
}

fn truncate_label(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn citation_target_url(canonical_lower: &str) -> Option<String> {
    if let Some(doi) = canonical_lower.strip_prefix("doi:") {
        return Some(format!("https://doi.org/{doi}"));
    }
    if let Some(arxiv) = canonical_lower.strip_prefix("arxiv:") {
        return Some(format!("https://arxiv.org/abs/{arxiv}"));
    }
    None
}

fn prettify_citation_key(raw: &str) -> String {
    if let Some(doi) = raw.strip_prefix("doi:") {
        return truncate_label(&format!("DOI:{doi}"), 34);
    }
    if let Some(arxiv) = raw.strip_prefix("arxiv:") {
        return format!("arXiv:{arxiv}");
    }
    truncate_label(raw, 36)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_markdown_content;

    #[test]
    fn filters_orphans_images_urls_and_unresolved_accurately() {
        let notes = vec![
            parse_markdown_content(
                "#ml [[NoteB]] ![[Pasted image 1.png]] https://arxiv.org/abs/1706.03762 [[MissingNote]]",
                PathBuf::from("NoteA.md"),
                "NoteA.md".into(),
                "NoteA".into(),
            ),
            parse_markdown_content(
                "#ml [[NoteA]]",
                PathBuf::from("NoteB.md"),
                "NoteB.md".into(),
                "NoteB".into(),
            ),
            parse_markdown_content(
                "#solo Only links to external URL https://example.com",
                PathBuf::from("OnlyUrl.md"),
                "OnlyUrl.md".into(),
                "OnlyUrl".into(),
            ),
            parse_markdown_content(
                "#alone Completely isolated note",
                PathBuf::from("Orphan.md"),
                "Orphan.md".into(),
                "Orphan".into(),
            ),
        ];

        let vault = RawVault::new(notes, PathBuf::from("."));

        // Default: pasted images are ignored, notes/urls/unresolved/orphans included
        let default_graph = vault.build_graph(&FilterConfig::default());
        assert_eq!(default_graph.stats.visible_notes, 4);
        assert_eq!(default_graph.stats.visible_images, 0);
        assert_eq!(default_graph.stats.hidden_images, 1);
        assert_eq!(default_graph.stats.visible_urls, 2);
        assert_eq!(default_graph.stats.visible_unresolved, 1);

        // Explicitly including images shows pasted image nodes
        let full = vault.build_graph(&FilterConfig {
            include_images: true,
            ..FilterConfig::default()
        });
        assert_eq!(full.stats.visible_images, 1);

        // Exclude images, URLs, unresolved, and orphans -> OnlyUrl becomes an orphan too!
        let strict = vault.build_graph(&FilterConfig {
            include_orphans: false,
            include_images: false,
            include_urls: false,
            include_unresolved: false,
            include_pdf_sources: true,
            research_mode: false,
            min_shared_citations: 0,
            max_sources_per_paper: 10,
        });
        assert_eq!(strict.stats.visible_notes, 2);
        assert_eq!(strict.stats.visible_images, 0);
        assert_eq!(strict.stats.visible_urls, 0);
        assert_eq!(strict.stats.visible_unresolved, 0);
        assert_eq!(strict.stats.hidden_orphans, 2);
        assert_eq!(strict.stats.hidden_images, 1);
        assert_eq!(strict.stats.hidden_urls, 2);
        assert_eq!(strict.stats.hidden_unresolved, 1);
    }

    #[test]
    fn excludes_pdf_source_notes_when_no_pdf_source_enabled() {
        let notes = vec![
            // Pure MD source note (should be KEPT even with --no-pdf-source)
            parse_markdown_content(
                "#source Notes on [[TopicA]] and screenshot ![[Pasted image 1.png]]",
                PathBuf::from("PaperNotes.md"),
                "PaperNotes.md".into(),
                "PaperNotes".into(),
            ),
            // PDF source wrapper note (#source + ![[paper.pdf]]) -> should be EXCLUDED
            parse_markdown_content(
                "#source ![[Attention.pdf]]",
                PathBuf::from("PaperPDF.md"),
                "PaperPDF.md".into(),
                "PaperPDF".into(),
            ),
            // Regular topic note linking to both the MD source and the PDF wrapper
            parse_markdown_content(
                "#ml Summarizes [[PaperNotes]] and [[PaperPDF]]",
                PathBuf::from("TopicA.md"),
                "TopicA.md".into(),
                "TopicA".into(),
            ),
        ];

        let vault = RawVault::new(notes, PathBuf::from("."));

        // Default: PDF source included
        let with_pdf = vault.build_graph(&FilterConfig::default());
        assert_eq!(with_pdf.stats.visible_notes, 3);
        assert_eq!(with_pdf.stats.hidden_pdf_sources, 0);

        // With --no-pdf-source: PaperPDF.md and Attention.pdf excluded, no ghost stub for PaperPDF
        let no_pdf = vault.build_graph(&FilterConfig {
            include_pdf_sources: false,
            ..FilterConfig::default()
        });
        assert_eq!(no_pdf.stats.visible_notes, 2);
        assert_eq!(no_pdf.stats.visible_unresolved, 0);
        assert_eq!(no_pdf.stats.hidden_pdf_sources, 1);
        assert!(no_pdf.nodes.iter().any(|n| n.label == "PaperNotes"));
        assert!(!no_pdf.nodes.iter().any(|n| n.label == "PaperPDF"));
        assert!(!no_pdf.nodes.iter().any(|n| n.label.contains("Attention")));
    }

    #[test]
    fn caps_sources_per_paper_at_10_strictly_prioritizing_shared_sources() {
        use crate::parser::{ParsedNote, RawLink, RawLinkKind};

        let make_link = |id: &str| RawLink {
            target: format!("doi:10.1000/{id}"),
            display: Some(format!("Source {id}")),
            kind: RawLinkKind::Citation,
        };

        // 2 sources shared by all 3 papers, 5 shared by P1+P2, plus 12 unique sources per paper
        let shared3 = ["s3_a", "s3_b"];
        let shared2 = ["s2_1", "s2_2", "s2_3", "s2_4", "s2_5"];

        let mut links_p1: Vec<RawLink> = shared3.iter().chain(shared2.iter()).map(|s| make_link(s)).collect();
        let mut links_p2: Vec<RawLink> = shared3.iter().chain(shared2.iter()).map(|s| make_link(s)).collect();
        let mut links_p3: Vec<RawLink> = shared3.iter().map(|s| make_link(s)).collect();

        for i in 0..12 {
            links_p1.push(make_link(&format!("u1_{i:02}")));
            links_p2.push(make_link(&format!("u2_{i:02}")));
            links_p3.push(make_link(&format!("u3_{i:02}")));
        }

        let mk_note = |name: &str, links: Vec<RawLink>| ParsedNote {
            path: PathBuf::new(),
            rel_path: format!("{name}.md"),
            title: name.into(),
            aliases: vec![],
            authors: vec![],
            tags: vec![],
            links,
            url: None,
        };

        let vault = RawVault::new(
            vec![
                mk_note("Paper1", links_p1),
                mk_note("Paper2", links_p2),
                mk_note("Paper3", links_p3),
            ],
            PathBuf::from("."),
        );

        let graph = vault.build_graph(&FilterConfig {
            research_mode: true,
            min_shared_citations: 1,
            max_sources_per_paper: 10,
            ..FilterConfig::default()
        });

        // Every paper has at most 10 outgoing citation edges
        for node in graph.nodes.iter().filter(|n| n.kind == NodeKind::Note) {
            assert_eq!(node.out_degree, 10, "paper {} should be capped at 10 sources", node.label);
        }

        let visible_keys: HashSet<&str> = graph.nodes.iter().map(|n| n.key.as_str()).collect();
        // All 2 three-way shared sources AND all 5 two-way shared sources MUST be prioritized & kept!
        for s in shared3.iter().chain(shared2.iter()) {
            let expected = format!("cite:doi:10.1000/{s}");
            assert!(
                visible_keys.contains(expected.as_str()),
                "shared source {expected} must be prioritized and kept"
            );
        }
        // Total visible citations = 2 (shared by 3) + 5 (shared by 2) + 3 (p1 unique) + 3 (p2 unique) + 8 (p3 unique) = 21
        assert_eq!(graph.stats.visible_citations, 21);
    }
}
