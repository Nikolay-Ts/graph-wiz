use crate::graph::{ClusterInfo, EdgeKind, GraphEdge, GraphNode, KnowledgeGraph, NodeKind};
use crate::research::RESEARCH_GENERIC_TAGS;
use crate::types::ColorMode;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Vibrant, dark-mode-optimized cluster palette (perceptually separated hues).
const PALETTE: &[[u8; 3]] = &[
    [88, 166, 255],  // Sky Blue
    [247, 129, 102], // Coral
    [63, 185, 80],   // Emerald
    [210, 153, 34],  // Amber Gold
    [188, 140, 255], // Lavender Violet
    [57, 211, 185],  // Turquoise
    [247, 120, 186], // Rose Pink
    [163, 217, 79],  // Lime
    [121, 192, 255], // Ice Blue
    [255, 166, 87],  // Tangerine
    [139, 148, 255], // Periwinkle
    [232, 117, 140], // Crimson Rose
];

pub const ORPHAN_COLOR: [u8; 3] = [132, 144, 162];
pub const IMAGE_COLOR: [u8; 3] = [228, 132, 212];
pub const URL_COLOR: [u8; 3] = [78, 205, 196];
pub const UNRESOLVED_COLOR: [u8; 3] = [156, 163, 175];
pub const CITATION_COLOR: [u8; 3] = [245, 194, 86];

pub fn palette_color(index: usize) -> [u8; 3] {
    if index < PALETTE.len() {
        return PALETTE[index];
    }
    // Golden-angle hue rotation for large numbers of clusters
    let hue = ((index as f32) * 137.508) % 360.0;
    hsl_to_rgb(hue, 0.72, 0.64)
}

/// Runs multi-level Louvain community detection with shared-source (bibliographic) coupling
/// so notes with many mutual connections or shared sources form visible bubbles of knowledge.
pub fn assign_clusters(graph: &mut KnowledgeGraph) {
    let n = graph.nodes.len();
    if n == 0 {
        graph.clusters.clear();
        return;
    }

    // Build weighted undirected adjacency list for Louvain
    let mut adj: Vec<HashMap<usize, f64>> = vec![HashMap::new(); n];
    let mut out_neighbors: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_neighbors: Vec<Vec<usize>> = vec![Vec::new(); n];

    for edge in &graph.edges {
        let u = edge.source;
        let v = edge.target;
        if u == v {
            continue;
        }
        let mut w = (edge.weight as f64) * 1.5;
        if edge.bidirectional {
            w += 1.5;
        }
        // Direct note-to-note links carry strong semantic affinity
        if matches!(edge.kind, EdgeKind::WikiLink | EdgeKind::NoteEmbed | EdgeKind::MarkdownLink) {
            w *= 1.15;
        }

        *adj[u].entry(v).or_insert(0.0) += w;
        *adj[v].entry(u).or_insert(0.0) += w;

        out_neighbors[u].push(v);
        in_neighbors[v].push(u);
        if edge.bidirectional {
            out_neighbors[v].push(u);
            in_neighbors[u].push(v);
        }
    }

    // Add modest bibliographic coupling (shared sources) and co-citation weight
    // so notes citing the same sources / reference documents cluster closer together.
    let mut shared_source_counts: HashMap<(usize, usize), f64> = HashMap::new();
    for (target, referrers) in in_neighbors.iter().enumerate() {
        // Skip ultra-broad hub sources to keep coupling meaningful and fast
        if referrers.len() < 2 || referrers.len() > 60 {
            continue;
        }
        let source_bonus = match graph.nodes[target].kind {
            NodeKind::Citation => {
                if graph.stats.research_mode {
                    1.15
                } else {
                    0.65
                }
            }
            NodeKind::Url | NodeKind::Image => 0.45,
            _ => {
                if graph.stats.research_mode {
                    0.60
                } else {
                    0.30
                }
            }
        };
        for i in 0..referrers.len() {
            for j in (i + 1)..referrers.len() {
                let a = referrers[i].min(referrers[j]);
                let b = referrers[i].max(referrers[j]);
                if a != b {
                    *shared_source_counts.entry((a, b)).or_insert(0.0) += source_bonus;
                }
            }
        }
    }

    for ((a, b), shared_w) in shared_source_counts {
        // Require either a shared external/cited source or multiple shared note references
        if shared_w >= 0.45 {
            let deg_a = (out_neighbors[a].len().max(1)) as f64;
            let deg_b = (out_neighbors[b].len().max(1)) as f64;
            let cap = if graph.stats.research_mode { 2.4 } else { 1.2 };
            let normalized = (shared_w / (deg_a * deg_b).sqrt()).min(cap);
            if normalized > 0.08 {
                *adj[a].entry(b).or_insert(0.0) += normalized;
                *adj[b].entry(a).or_insert(0.0) += normalized;
            }
        }
    }

    // Run multi-level Louvain community detection
    let raw_communities = louvain(&adj, 1.05);

    // Group nodes by raw community ID
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (node_id, &comm) in raw_communities.iter().enumerate() {
        groups.entry(comm).or_default().push(node_id);
    }

    // Separate degree-0 orphans into a single shared "Orphans" cluster,
    // and keep connected communities sorted largest -> smallest.
    let mut orphan_members: Vec<usize> = Vec::new();
    let mut ordered_groups: Vec<Vec<usize>> = Vec::new();

    for members in groups.into_values() {
        if members.len() == 1 && graph.nodes[members[0]].degree == 0 {
            orphan_members.push(members[0]);
        } else {
            ordered_groups.push(members);
        }
    }

    // Consolidate connected communities that share the same dominant tag
    // (especially multiple #source / #sources bubbles) so they cluster together
    // into one unified bubble instead of fragmenting into duplicate bubbles.
    let mut merged_by_tag: HashMap<String, Vec<usize>> = HashMap::new();
    let mut untagged_groups: Vec<Vec<usize>> = Vec::new();

    for members in ordered_groups {
        let (top_tag, _) =
            compute_most_common_tag(&graph.nodes, &members, graph.stats.research_mode);
        if let Some(tag) = top_tag {
            let canonical = canonical_cluster_tag(&tag);
            merged_by_tag.entry(canonical).or_default().extend(members);
        } else {
            untagged_groups.push(members);
        }
    }

    let mut consolidated_groups: Vec<Vec<usize>> = Vec::new();
    for mut members in merged_by_tag.into_values() {
        members.sort_unstable();
        members.dedup();
        consolidated_groups.push(members);
    }
    consolidated_groups.extend(untagged_groups);

    consolidated_groups.sort_by(|a, b| {
        b.len()
            .cmp(&a.len())
            .then_with(|| a.first().cmp(&b.first()))
    });

    let mut clusters =
        Vec::with_capacity(consolidated_groups.len() + usize::from(!orphan_members.is_empty()));
    let mut color_idx = 0usize;

    for (cid, members) in consolidated_groups.into_iter().enumerate() {
        let color = palette_color(color_idx);
        color_idx += 1;

        for &nid in &members {
            graph.nodes[nid].cluster_id = cid;
        }

        let (top_tag, top_tag_count) =
            compute_most_common_tag(&graph.nodes, &members, graph.stats.research_mode);

        let display_label = if let Some(ref tag) = top_tag {
            format!("#{tag}")
        } else {
            // Fall back to the highest-degree hub note's title in this cluster
            let hub = members
                .iter()
                .copied()
                .max_by(|&a, &b| {
                    let na = &graph.nodes[a];
                    let nb = &graph.nodes[b];
                    let a_note = matches!(na.kind, NodeKind::Note) as u8;
                    let b_note = matches!(nb.kind, NodeKind::Note) as u8;
                    a_note
                        .cmp(&b_note)
                        .then_with(|| na.degree.cmp(&nb.degree))
                        .then_with(|| nb.label.cmp(&na.label))
                })
                .map(|id| graph.nodes[id].label.clone())
                .unwrap_or_else(|| format!("Cluster {}", cid + 1));
            hub
        };

        clusters.push(ClusterInfo {
            id: cid,
            member_ids: members,
            top_tag,
            top_tag_count,
            display_label,
            color,
            is_orphan_cluster: false,
        });
    }

    if !orphan_members.is_empty() {
        orphan_members.sort_unstable();
        let cid = clusters.len();
        for &nid in &orphan_members {
            graph.nodes[nid].cluster_id = cid;
        }
        clusters.push(ClusterInfo {
            id: cid,
            member_ids: orphan_members,
            top_tag: None,
            top_tag_count: 0,
            display_label: "Orphans".to_string(),
            color: ORPHAN_COLOR,
            is_orphan_cluster: true,
        });
    }

    graph.clusters = clusters;
}

/// Finds the most common tag across all notes/papers in a cluster.
/// In `--research` mode, prioritizes concrete research topics, methods, and venues
/// over generic meta-tags like `#paper` or `#source` (falling back to them only if
/// no specific topic tag exists).
fn compute_most_common_tag(
    nodes: &[GraphNode],
    members: &[usize],
    research_mode: bool,
) -> (Option<String>, usize) {
    let mut doc_freq: HashMap<&str, usize> = HashMap::new();
    let mut total_freq: HashMap<&str, usize> = HashMap::new();

    for &nid in members {
        let node = &nodes[nid];
        if node.tags.is_empty() {
            continue;
        }
        let mut seen_in_doc = HashSet::new();
        for tag in &node.tags {
            *total_freq.entry(tag.as_str()).or_insert(0) += 1;
            if seen_in_doc.insert(tag.as_str()) {
                *doc_freq.entry(tag.as_str()).or_insert(0) += 1;
            }
        }
    }

    let pick_best = |skip_generic: bool| -> Option<(String, usize)> {
        doc_freq
            .iter()
            .filter(|(tag, _)| !skip_generic || !RESEARCH_GENERIC_TAGS.contains(*tag))
            .max_by(|(tag_a, df_a), (tag_b, df_b)| {
                df_a.cmp(df_b)
                    .then_with(|| {
                        let ta = total_freq.get(*tag_a).copied().unwrap_or(0);
                        let tb = total_freq.get(*tag_b).copied().unwrap_or(0);
                        ta.cmp(&tb)
                    })
                    .then_with(|| tag_b.cmp(tag_a))
            })
            .map(|(tag, count)| ((*tag).to_string(), *count))
    };

    if research_mode {
        if let Some((tag, count)) = pick_best(true) {
            return (Some(tag), count);
        }
    }
    pick_best(false)
        .map(|(t, c)| (Some(t), c))
        .unwrap_or((None, 0))
}

fn canonical_cluster_tag(tag: &str) -> String {
    let lower = tag.to_ascii_lowercase();
    if lower == "sources" || lower.starts_with("source/") || lower.starts_with("sources/") {
        "source".to_string()
    } else {
        lower
    }
}

/// Multi-level Louvain community detection on a weighted undirected graph.
fn louvain(initial_adj: &[HashMap<usize, f64>], resolution: f64) -> Vec<usize> {
    let n_orig = initial_adj.len();
    if n_orig == 0 {
        return Vec::new();
    }

    // Convert initial adjacency to sorted vec for deterministic iteration
    let mut current_adj: Vec<Vec<(usize, f64)>> = initial_adj
        .iter()
        .map(|m| {
            let mut v: Vec<(usize, f64)> = m.iter().map(|(&k, &w)| (k, w)).collect();
            v.sort_by_key(|&(k, _)| k);
            v
        })
        .collect();

    let mut self_loops: Vec<f64> = vec![0.0; n_orig];
    // Maps original node index -> current super-node index
    let mut node_to_super: Vec<usize> = (0..n_orig).collect();

    for _level in 0..16 {
        let n = current_adj.len();
        let mut degrees: Vec<f64> = vec![0.0; n];
        let mut two_m = 0.0f64;

        for i in 0..n {
            let mut d = self_loops[i];
            for &(_, w) in &current_adj[i] {
                d += w;
            }
            degrees[i] = d;
            two_m += d;
        }

        if two_m <= 1e-12 {
            break;
        }

        let mut comm: Vec<usize> = (0..n).collect();
        let mut sigma_tot: Vec<f64> = degrees.clone();
        let mut any_moved_this_level = false;

        // Phase 1: greedy local modularity optimization
        for _pass in 0..40 {
            let mut moved_in_pass = false;
            for i in 0..n {
                if current_adj[i].is_empty() {
                    continue;
                }

                let old_c = comm[i];
                let k_i = degrees[i];

                // Compute edge weights from node i to each neighboring community
                let mut neigh_comm_weights: BTreeMap<usize, f64> = BTreeMap::new();
                for &(nbr, w) in &current_adj[i] {
                    if nbr != i {
                        *neigh_comm_weights.entry(comm[nbr]).or_insert(0.0) += w;
                    }
                }

                let k_i_in_old = neigh_comm_weights.get(&old_c).copied().unwrap_or(0.0);
                // Temporarily remove node i from old_c
                sigma_tot[old_c] -= k_i;

                let mut best_c = old_c;
                let mut best_gain = 0.0f64;

                for (cand_c, k_i_in_new) in neigh_comm_weights {
                    if cand_c == old_c {
                        continue;
                    }
                    // Modularity gain scaled by 2*m^2:
                    // ΔQ * 2m^2 = two_m * (k_i_in_new - k_i_in_old) - resolution * k_i * (sigma_tot[cand_c] - sigma_tot[old_c])
                    let gain = two_m * (k_i_in_new - k_i_in_old)
                        - resolution * k_i * (sigma_tot[cand_c] - sigma_tot[old_c]);
                    if gain > best_gain + 1e-9 {
                        best_gain = gain;
                        best_c = cand_c;
                    }
                }

                comm[i] = best_c;
                sigma_tot[best_c] += k_i;

                if best_c != old_c {
                    moved_in_pass = true;
                    any_moved_this_level = true;
                }
            }

            if !moved_in_pass {
                break;
            }
        }

        if !any_moved_this_level {
            break;
        }

        // Phase 2: renumber communities compactly and aggregate super-graph
        let mut remap: HashMap<usize, usize> = HashMap::new();
        let mut next_id = 0usize;
        for &c in &comm {
            if !remap.contains_key(&c) {
                remap.insert(c, next_id);
                next_id += 1;
            }
        }

        if next_id == n {
            break;
        }

        for s in &mut node_to_super {
            *s = remap[&comm[*s]];
        }

        let mut new_adj_maps: Vec<HashMap<usize, f64>> = vec![HashMap::new(); next_id];
        let mut new_self_loops: Vec<f64> = vec![0.0; next_id];

        for i in 0..n {
            let ci = remap[&comm[i]];
            new_self_loops[ci] += self_loops[i];
            for &(nbr, w) in &current_adj[i] {
                let cn = remap[&comm[nbr]];
                if ci == cn {
                    // Each undirected internal edge is visited from both endpoints;
                    // self_loops stores total degree contribution (2 * internal_weight),
                    // so adding w from each endpoint gives exact degree conservation!
                    new_self_loops[ci] += w;
                } else {
                    *new_adj_maps[ci].entry(cn).or_insert(0.0) += w;
                }
            }
        }

        current_adj = new_adj_maps
            .into_iter()
            .map(|m| {
                let mut v: Vec<(usize, f64)> = m.into_iter().collect();
                v.sort_by_key(|&(k, _)| k);
                v
            })
            .collect();
        self_loops = new_self_loops;
    }

    node_to_super
}

/// Computes the display RGB color of a node based on coloring mode, cluster, and degree.
pub fn node_color(
    node: &GraphNode,
    clusters: &[ClusterInfo],
    max_degree: usize,
    mode: ColorMode,
) -> [u8; 3] {
    let t = (node.degree as f32 / (max_degree.max(1) as f32)).clamp(0.0, 1.0);

    match mode {
        ColorMode::Cluster => {
            if node.degree == 0 {
                return ORPHAN_COLOR;
            }
            let base = clusters
                .get(node.cluster_id)
                .map(|c| c.color)
                .unwrap_or(ORPHAN_COLOR);

            match node.kind {
                NodeKind::Note => {
                    // Modulate brightness by connection count so high-degree hubs shine brighter
                    let boost = 0.78 + 0.34 * t.sqrt();
                    scale_rgb(base, boost)
                }
                NodeKind::UnresolvedNote => blend_rgb(base, UNRESOLVED_COLOR, 0.45),
                NodeKind::Image => blend_rgb(base, IMAGE_COLOR, 0.50),
                NodeKind::Url => blend_rgb(base, URL_COLOR, 0.50),
                NodeKind::Citation => blend_rgb(base, CITATION_COLOR, 0.58),
            }
        }
        ColorMode::Degree => {
            if node.degree == 0 {
                return ORPHAN_COLOR;
            }
            degree_heatmap_color(t.sqrt())
        }
        ColorMode::Kind => match node.kind {
            NodeKind::Note => {
                let base = [92, 168, 255];
                scale_rgb(base, 0.75 + 0.35 * t.sqrt())
            }
            NodeKind::UnresolvedNote => UNRESOLVED_COLOR,
            NodeKind::Image => IMAGE_COLOR,
            NodeKind::Url => URL_COLOR,
            NodeKind::Citation => CITATION_COLOR,
        },
    }
}

/// Computes the RGB color of an edge based on the connection it represents.
pub fn edge_color(
    edge: &GraphEdge,
    src: &GraphNode,
    dst: &GraphNode,
    clusters: &[ClusterInfo],
    max_degree: usize,
    mode: ColorMode,
) -> [u8; 3] {
    match mode {
        ColorMode::Cluster => match edge.kind {
            EdgeKind::ImageEmbed => blend_rgb(
                clusters.get(src.cluster_id).map(|c| c.color).unwrap_or(IMAGE_COLOR),
                IMAGE_COLOR,
                0.55,
            ),
            EdgeKind::ExternalUrl => blend_rgb(
                clusters.get(src.cluster_id).map(|c| c.color).unwrap_or(URL_COLOR),
                URL_COLOR,
                0.55,
            ),
            EdgeKind::Citation => {
                let c_src = clusters
                    .get(src.cluster_id)
                    .map(|c| c.color)
                    .unwrap_or(CITATION_COLOR);
                if dst.kind == NodeKind::Citation {
                    blend_rgb(c_src, CITATION_COLOR, 0.42)
                } else {
                    let c_dst = clusters
                        .get(dst.cluster_id)
                        .map(|c| c.color)
                        .unwrap_or(CITATION_COLOR);
                    if src.cluster_id == dst.cluster_id {
                        c_src
                    } else {
                        blend_rgb(c_src, c_dst, 0.5)
                    }
                }
            }
            _ => {
                let c_src = clusters
                    .get(src.cluster_id)
                    .map(|c| c.color)
                    .unwrap_or(ORPHAN_COLOR);
                let c_dst = clusters
                    .get(dst.cluster_id)
                    .map(|c| c.color)
                    .unwrap_or(ORPHAN_COLOR);
                if src.cluster_id == dst.cluster_id {
                    if edge.bidirectional {
                        scale_rgb(c_src, 1.15)
                    } else {
                        c_src
                    }
                } else {
                    // Cross-cluster bridge link: blend the two connected cluster colors
                    blend_rgb(c_src, c_dst, 0.5)
                }
            }
        },
        ColorMode::Degree => {
            let avg_deg = (src.degree + dst.degree) as f32 * 0.5;
            let t = (avg_deg / (max_degree.max(1) as f32)).clamp(0.0, 1.0);
            degree_heatmap_color(t.sqrt())
        }
        ColorMode::Kind => match edge.kind {
            EdgeKind::WikiLink => [110, 175, 255],
            EdgeKind::NoteEmbed => [186, 146, 255],
            EdgeKind::MarkdownLink => [102, 210, 148],
            EdgeKind::ImageEmbed => IMAGE_COLOR,
            EdgeKind::ExternalUrl => URL_COLOR,
            EdgeKind::Citation => CITATION_COLOR,
        },
    }
}

/// Logarithmic node radius proportional to `in_degree`:
/// Clearly distinguishes nodes with more incoming citations/sources (e.g. in_degree 2 vs 0)
/// while gently compressing very high in-degrees (e.g. 50 vs 2 is ~2x radius, never huge).
pub fn node_radius(node: &GraphNode, max_in_degree: usize) -> f32 {
    let log_in = (1.0 + node.in_degree as f32).ln();
    let log_max = (1.0 + max_in_degree.max(1) as f32).ln().max(1.0);
    let norm = (log_in / log_max).clamp(0.0, 1.0);
    let growth = (log_in * 2.55).min(11.0) * 0.65 + (norm * 10.5) * 0.35;

    match node.kind {
        NodeKind::Note => 5.0 + growth,
        NodeKind::Citation => 5.0 + growth,
        NodeKind::UnresolvedNote => 4.4 + growth * 0.72,
        NodeKind::Image => 4.6 + growth * 0.60,
        NodeKind::Url => 4.6 + growth * 0.65,
    }
}

fn degree_heatmap_color(t: f32) -> [u8; 3] {
    // Indigo -> Cyan -> Emerald -> Gold -> Coral
    let stops: &[(f32, [u8; 3])] = &[
        (0.00, [99, 118, 224]),
        (0.30, [56, 198, 214]),
        (0.58, [74, 212, 118]),
        (0.82, [242, 188, 62]),
        (1.00, [250, 102, 92]),
    ];
    let t = t.clamp(0.0, 1.0);
    for w in stops.windows(2) {
        let (t0, c0) = w[0];
        let (t1, c1) = w[1];
        if t <= t1 {
            let f = if (t1 - t0).abs() < 1e-6 {
                0.0
            } else {
                (t - t0) / (t1 - t0)
            };
            return blend_rgb(c0, c1, f);
        }
    }
    stops.last().unwrap().1
}

pub fn blend_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        ((a[0] as f32) * (1.0 - t) + (b[0] as f32) * t).round().clamp(0.0, 255.0) as u8,
        ((a[1] as f32) * (1.0 - t) + (b[1] as f32) * t).round().clamp(0.0, 255.0) as u8,
        ((a[2] as f32) * (1.0 - t) + (b[2] as f32) * t).round().clamp(0.0, 255.0) as u8,
    ]
}

pub fn scale_rgb(c: [u8; 3], factor: f32) -> [u8; 3] {
    [
        ((c[0] as f32) * factor).round().clamp(0.0, 255.0) as u8,
        ((c[1] as f32) * factor).round().clamp(0.0, 255.0) as u8,
        ((c[2] as f32) * factor).round().clamp(0.0, 255.0) as u8,
    ]
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [u8; 3] {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r1, g1, b1) = match h as u32 {
        0..=59 => (c, x, 0.0),
        60..=119 => (x, c, 0.0),
        120..=179 => (0.0, c, x),
        180..=239 => (0.0, x, c),
        240..=299 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [
        ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

#[cfg(test)]
mod tests {
    use crate::graph::{FilterConfig, RawVault};
    use crate::parser::parse_markdown_content;
    use std::path::PathBuf;

    #[test]
    fn clusters_two_dense_communities_and_picks_top_tag() {
        let notes = vec![
            parse_markdown_content("#rust #systems [[RustB]] [[RustC]]", PathBuf::from("RustA.md"), "RustA.md".into(), "RustA".into()),
            parse_markdown_content("#rust [[RustA]] [[RustC]]", PathBuf::from("RustB.md"), "RustB.md".into(), "RustB".into()),
            parse_markdown_content("#rust #cargo [[RustA]] [[RustB]] [[CookA]]", PathBuf::from("RustC.md"), "RustC.md".into(), "RustC".into()),
            parse_markdown_content("#cooking #pasta [[CookB]] [[CookC]]", PathBuf::from("CookA.md"), "CookA.md".into(), "CookA".into()),
            parse_markdown_content("#cooking [[CookA]] [[CookC]]", PathBuf::from("CookB.md"), "CookB.md".into(), "CookB".into()),
            parse_markdown_content("#cooking #sauce [[CookA]] [[CookB]]", PathBuf::from("CookC.md"), "CookC.md".into(), "CookC".into()),
        ];

        let vault = RawVault::new(notes, PathBuf::from("."));
        let graph = vault.build_graph(&FilterConfig::default());

        assert_eq!(graph.clusters.len(), 2);
        let rust_cluster = graph.nodes[0].cluster_id;
        assert_eq!(graph.nodes[1].cluster_id, rust_cluster);
        assert_eq!(graph.nodes[2].cluster_id, rust_cluster);

        let cook_cluster = graph.nodes[3].cluster_id;
        assert_ne!(rust_cluster, cook_cluster);
        assert_eq!(graph.nodes[4].cluster_id, cook_cluster);
        assert_eq!(graph.nodes[5].cluster_id, cook_cluster);

        assert_eq!(graph.clusters[rust_cluster].top_tag.as_deref(), Some("rust"));
        assert_eq!(graph.clusters[cook_cluster].top_tag.as_deref(), Some("cooking"));
    }

    #[test]
    fn groups_all_orphans_into_single_orphans_cluster() {
        let notes = vec![
            parse_markdown_content("#rust [[B]]", PathBuf::from("A.md"), "A.md".into(), "A".into()),
            parse_markdown_content("#rust [[A]]", PathBuf::from("B.md"), "B.md".into(), "B".into()),
            parse_markdown_content("#misc Solo one", PathBuf::from("O1.md"), "O1.md".into(), "O1".into()),
            parse_markdown_content("#misc Solo two", PathBuf::from("O2.md"), "O2.md".into(), "O2".into()),
            parse_markdown_content("Solo three", PathBuf::from("O3.md"), "O3.md".into(), "O3".into()),
        ];

        let vault = RawVault::new(notes, PathBuf::from("."));
        let graph = vault.build_graph(&FilterConfig::default());

        let orphan_clusters: Vec<_> = graph.clusters.iter().filter(|c| c.is_orphan_cluster).collect();
        assert_eq!(orphan_clusters.len(), 1);
        assert_eq!(orphan_clusters[0].display_label, "Orphans");
        assert_eq!(orphan_clusters[0].member_ids.len(), 3);
        assert_eq!(graph.stats.multi_node_clusters, 1);
    }

    #[test]
    fn consolidates_multiple_source_subclusters_into_single_source_bubble() {
        let notes = vec![
            parse_markdown_content("#source [[S1Ref]]", PathBuf::from("S1.md"), "S1.md".into(), "S1".into()),
            parse_markdown_content("#source [[S1]]", PathBuf::from("S1Ref.md"), "S1Ref.md".into(), "S1Ref".into()),
            parse_markdown_content("#source [[S2Ref]]", PathBuf::from("S2.md"), "S2.md".into(), "S2".into()),
            parse_markdown_content("#source [[S2]]", PathBuf::from("S2Ref.md"), "S2Ref.md".into(), "S2Ref".into()),
            parse_markdown_content("#rust [[R2]]", PathBuf::from("R1.md"), "R1.md".into(), "R1".into()),
            parse_markdown_content("#rust [[R1]]", PathBuf::from("R2.md"), "R2.md".into(), "R2".into()),
        ];

        let vault = RawVault::new(notes, PathBuf::from("."));
        let graph = vault.build_graph(&FilterConfig::default());

        let source_clusters: Vec<_> = graph
            .clusters
            .iter()
            .filter(|c| c.top_tag.as_deref() == Some("source"))
            .collect();
        assert_eq!(source_clusters.len(), 1);
        assert_eq!(source_clusters[0].member_ids.len(), 4);
    }

    #[test]
    fn logarithmic_in_degree_sizing_stays_proportional() {
        let make_node = |in_deg: usize| crate::graph::GraphNode {
            id: 0,
            key: "k".into(),
            label: "n".into(),
            rel_path: None,
            file_path: None,
            target_url: None,
            kind: crate::graph::NodeKind::Note,
            aliases: Vec::new(),
            authors: Vec::new(),
            tags: Vec::new(),
            cluster_id: 0,
            in_degree: in_deg,
            out_degree: 0,
            degree: in_deg,
        };

        let r0 = super::node_radius(&make_node(0), 50);
        let r2 = super::node_radius(&make_node(2), 50);
        let r10 = super::node_radius(&make_node(10), 50);
        let r50 = super::node_radius(&make_node(50), 50);

        assert!(r2 > r0 + 2.0, "in_degree 2 ({r2}) should visibly exceed 0 ({r0})");
        assert!(r10 > r2, "in_degree 10 ({r10}) should exceed 2 ({r2})");
        assert!(r50 > r10, "in_degree 50 ({r50}) should exceed 10 ({r10})");
        assert!(
            r50 < r2 * 2.2,
            "in_degree 50 ({r50}) must not be massive compared to in_degree 2 ({r2})"
        );
    }
}
