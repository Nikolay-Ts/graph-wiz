use crate::bubbles::{ClusterBubble, compute_cluster_bubbles};
use crate::clustering::{edge_color, node_color, node_radius};
use crate::graph::{EdgeKind, KnowledgeGraph, NodeKind};
use crate::types::ColorMode;
#[cfg(not(target_arch = "wasm32"))]
use anyhow::{Context, Result};
#[cfg(not(target_arch = "wasm32"))]
use serde::Serialize;
use std::fmt::Write as _;
#[cfg(not(target_arch = "wasm32"))]
use std::fs;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

#[derive(Debug, Clone, Copy)]
pub struct ExportOptions {
    pub width: f32,
    pub height: f32,
    pub show_cluster_bubbles: bool,
    pub show_labels: bool,
    pub color_mode: ColorMode,
    pub spread: f32,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Serialize)]
struct JsonExport<'a> {
    stats: &'a crate::graph::GraphStats,
    clusters: &'a [crate::graph::ClusterInfo],
    nodes: Vec<JsonNode<'a>>,
    edges: &'a [crate::graph::GraphEdge],
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Serialize)]
struct JsonNode<'a> {
    #[serde(flatten)]
    node: &'a crate::graph::GraphNode,
    x: f32,
    y: f32,
}

#[cfg(not(target_arch = "wasm32"))]
pub fn export_json(path: &Path, graph: &KnowledgeGraph, positions: &[[f32; 2]]) -> Result<()> {
    let nodes = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, node)| {
            let p = positions.get(i).copied().unwrap_or([0.0, 0.0]);
            JsonNode {
                node,
                x: p[0],
                y: p[1],
            }
        })
        .collect();

    let payload = JsonExport {
        stats: &graph.stats,
        clusters: &graph.clusters,
        nodes,
        edges: &graph.edges,
    };

    let json = serde_json::to_string_pretty(&payload)?;
    fs::write(path, json).with_context(|| format!("Failed to write JSON to {}", path.display()))?;
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub fn export_svg(
    path: &Path,
    graph: &KnowledgeGraph,
    positions: &[[f32; 2]],
    opts: &ExportOptions,
) -> Result<()> {
    let svg = render_svg_string(graph, positions, opts);
    fs::write(path, svg).with_context(|| format!("Failed to write SVG to {}", path.display()))?;
    Ok(())
}

pub fn render_svg_string(
    graph: &KnowledgeGraph,
    positions: &[[f32; 2]],
    opts: &ExportOptions,
) -> String {
    let w = opts.width.max(400.0);
    let h = opts.height.max(300.0);

    let bubbles: Vec<ClusterBubble> = compute_cluster_bubbles(
        graph,
        positions,
        opts.spread,
        opts.show_cluster_bubbles,
    );

    // Compute bounding box across all nodes and bubbles
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;

    for (i, p) in positions.iter().enumerate() {
        let r = graph
            .nodes
            .get(i)
            .map(|n| node_radius(n, graph.max_in_degree))
            .unwrap_or(8.0);
        min_x = min_x.min(p[0] - r - 24.0);
        min_y = min_y.min(p[1] - r - 24.0);
        max_x = max_x.max(p[0] + r + 24.0);
        max_y = max_y.max(p[1] + r + 24.0);
    }

    for b in &bubbles {
        for p in &b.polygon {
            min_x = min_x.min(p[0] - 12.0);
            min_y = min_y.min(p[1] - 32.0);
            max_x = max_x.max(p[0] + 12.0);
            max_y = max_y.max(p[1] + 12.0);
        }
    }

    if !min_x.is_finite() {
        min_x = -200.0;
        min_y = -200.0;
        max_x = 200.0;
        max_y = 200.0;
    }

    let world_w = (max_x - min_x).max(80.0);
    let world_h = (max_y - min_y).max(80.0);
    let pad_x = 76.0f32;
    let pad_top = 72.0f32;
    let pad_bottom = 86.0f32;
    let avail_w = (w - pad_x * 2.0).max(100.0);
    let avail_h = (h - pad_top - pad_bottom).max(100.0);
    let scale = (avail_w / world_w).min(avail_h / world_h).clamp(0.15, 3.0);

    let world_cx = (min_x + max_x) * 0.5;
    let world_cy = (min_y + max_y) * 0.5;
    let screen_cx = w * 0.5;
    let screen_cy = pad_top + avail_h * 0.5;

    let to_screen = |p: [f32; 2]| -> [f32; 2] {
        [
            screen_cx + (p[0] - world_cx) * scale,
            screen_cy + (p[1] - world_cy) * scale,
        ]
    };

    let mut out = String::with_capacity(64 * 1024);
    let _ = writeln!(
        out,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w:.0} {h:.0}" width="{w:.0}" height="{h:.0}">"#
    );

    // Defs: gradients, dot grid pattern, hub glow filter
    let _ = writeln!(
        out,
        r##"  <defs>
    <radialGradient id="bg-grad" cx="50%" cy="45%" r="70%">
      <stop offset="0%" stop-color="#161b26"/>
      <stop offset="100%" stop-color="#0d1117"/>
    </radialGradient>
    <pattern id="dot-grid" width="28" height="28" patternUnits="userSpaceOnUse">
      <circle cx="14" cy="14" r="1" fill="#ffffff" fill-opacity="0.045"/>
    </pattern>
    <filter id="hub-glow" x="-40%" y="-40%" width="180%" height="180%">
      <feGaussianBlur stdDeviation="3.5" result="blur"/>
      <feMerge>
        <feMergeNode in="blur"/>
        <feMergeNode in="SourceGraphic"/>
      </feMerge>
    </filter>
  </defs>"##
    );

    // Background
    let _ = writeln!(out, r#"  <rect width="{w:.0}" height="{h:.0}" fill="url(#bg-grad)"/>"#);
    let _ = writeln!(out, r#"  <rect width="{w:.0}" height="{h:.0}" fill="url(#dot-grid)"/>"#);

    // Layer 1: Cluster Background Bubbles
    if !bubbles.is_empty() {
        let _ = writeln!(out, r#"  <g id="cluster-bubbles">"#);
        for b in &bubbles {
            let [r, g, bl] = b.color;
            let pts: Vec<[f32; 2]> = b.polygon.iter().map(|&p| to_screen(p)).collect();
            let path_d = smooth_closed_svg_path(&pts);
            let _ = writeln!(
                out,
                r#"    <path d="{path_d}" fill="rgb({r},{g},{bl})" fill-opacity="0.11" stroke="rgb({r},{g},{bl})" stroke-opacity="0.45" stroke-width="1.6" stroke-dasharray="6 4"/>"#
            );

            // Tag pill badge at the crown of the bubble
            let lp = to_screen(b.label_pos);
            let badge_text = format!("{} ({})", b.label, b.node_count);
            let approx_w = (badge_text.chars().count() as f32 * 7.2 + 20.0).max(58.0);
            let pill_h = 22.0f32;
            let px = lp[0] - approx_w * 0.5;
            let py = lp[1] - pill_h * 0.65;
            let escaped = xml_escape(&badge_text);

            let _ = writeln!(
                out,
                r##"    <rect x="{px:.1}" y="{py:.1}" width="{approx_w:.1}" height="{pill_h:.1}" rx="11" fill="#0f141e" fill-opacity="0.90" stroke="rgb({r},{g},{bl})" stroke-opacity="0.72" stroke-width="1.2"/>"##
            );
            let _ = writeln!(
                out,
                r#"    <text x="{:.1}" y="{:.1}" text-anchor="middle" dominant-baseline="central" font-family="Inter, -apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif" font-size="11.5" font-weight="600" fill="rgb({r},{g},{bl})">{escaped}</text>"#,
                lp[0],
                py + pill_h * 0.5 + 0.5
            );
        }
        let _ = writeln!(out, r#"  </g>"#);
    }

    // Layer 2: Edges
    let _ = writeln!(out, r#"  <g id="edges" stroke-linecap="round">"#);
    for edge in &graph.edges {
        let src = &graph.nodes[edge.source];
        let dst = &graph.nodes[edge.target];
        let p0 = to_screen(positions[edge.source]);
        let p1 = to_screen(positions[edge.target]);
        let [r, g, b] = edge_color(edge, src, dst, &graph.clusters, graph.max_degree, opts.color_mode);

        let same_cluster = src.cluster_id == dst.cluster_id;
        let stroke_w = (1.0 + (edge.weight - 1.0).max(0.0) * 0.35 + if edge.bidirectional { 0.5 } else { 0.0 })
            .min(3.2);
        let opacity: f32 = if same_cluster { 0.44 } else { 0.30 };
        let dash = match edge.kind {
            EdgeKind::ImageEmbed => r#" stroke-dasharray="4 3""#,
            EdgeKind::ExternalUrl => r#" stroke-dasharray="2 3""#,
            _ => "",
        };

        let dx = p1[0] - p0[0];
        let dy = p1[1] - p0[1];
        let dist = (dx * dx + dy * dy).sqrt().max(1.0);

        // Gentle organic curvature
        let curve_offset = if same_cluster { dist * 0.05 } else { dist * 0.09 };
        let mx = (p0[0] + p1[0]) * 0.5 - (dy / dist) * curve_offset;
        let my = (p0[1] + p1[1]) * 0.5 + (dx / dist) * curve_offset;

        let _ = writeln!(
            out,
            r#"    <path d="M {:.1} {:.1} Q {:.1} {:.1} {:.1} {:.1}" fill="none" stroke="rgb({r},{g},{b})" stroke-opacity="{opacity:.2}" stroke-width="{stroke_w:.2}"{dash}/>"#,
            p0[0], p0[1], mx, my, p1[0], p1[1]
        );

        // Small directional arrowhead for unidirectional links
        if !edge.bidirectional && dist > 18.0 {
            let dst_r = node_radius(dst, graph.max_in_degree) * scale.clamp(0.45, 1.05) + 3.5;
            let tx = p1[0] - mx;
            let ty = p1[1] - my;
            let tlen = (tx * tx + ty * ty).sqrt().max(1.0);
            let ux = tx / tlen;
            let uy = ty / tlen;
            let tip_x = p1[0] - ux * dst_r;
            let tip_y = p1[1] - uy * dst_r;
            let arrow_len = 6.5f32;
            let arrow_w = 3.2f32;
            let bx = tip_x - ux * arrow_len;
            let by = tip_y - uy * arrow_len;
            let lx = bx - uy * arrow_w;
            let ly = by + ux * arrow_w;
            let rx = bx + uy * arrow_w;
            let ry = by - ux * arrow_w;
            let _ = writeln!(
                out,
                r#"    <polygon points="{tip_x:.1},{tip_y:.1} {lx:.1},{ly:.1} {rx:.1},{ry:.1}" fill="rgb({r},{g},{b})" fill-opacity="{:.2}"/>"#,
                (opacity + 0.18).min(0.85)
            );
        }
    }
    let _ = writeln!(out, r#"  </g>"#);

    // Layer 3: Nodes
    let _ = writeln!(out, r#"  <g id="nodes">"#);
    for (i, node) in graph.nodes.iter().enumerate() {
        let p = to_screen(positions[i]);
        let rad = node_radius(node, graph.max_in_degree) * scale.clamp(0.45, 1.05);
        let [r, g, b] = node_color(node, &graph.clusters, graph.max_degree, opts.color_mode);
        let is_hub = node.in_degree >= 2 && node.in_degree * 2 >= graph.max_in_degree;
        let filter_attr = if is_hub { r#" filter="url(#hub-glow)""# } else { "" };

        match node.kind {
            NodeKind::Note => {
                if graph.stats.research_mode {
                    // Original uploaded/seed paper: distinct crisp outer halo ring
                    let _ = writeln!(
                        out,
                        r##"    <circle cx="{:.1}" cy="{:.1}" r="{:.1}" fill="none" stroke="#e6f2ff" stroke-opacity="0.72" stroke-width="1.6"/>"##,
                        p[0], p[1], rad + 3.2
                    );
                } else if is_hub {
                    let _ = writeln!(
                        out,
                        r#"    <circle cx="{:.1}" cy="{:.1}" r="{:.1}" fill="none" stroke="rgb({r},{g},{b})" stroke-opacity="0.35" stroke-width="1.5"/>"#,
                        p[0], p[1], rad + 3.5
                    );
                }
                let _ = writeln!(
                    out,
                    r##"    <circle cx="{:.1}" cy="{:.1}" r="{:.1}" fill="rgb({r},{g},{b})" stroke="#0d1117" stroke-width="1.5"{filter_attr}/>"##,
                    p[0], p[1], rad
                );
            }
            NodeKind::UnresolvedNote => {
                let _ = writeln!(
                    out,
                    r##"    <circle cx="{:.1}" cy="{:.1}" r="{:.1}" fill="#141923" stroke="rgb({r},{g},{b})" stroke-width="1.6" stroke-dasharray="3 2"/>"##,
                    p[0], p[1], rad
                );
            }
            NodeKind::Image => {
                let sz = rad * 1.85;
                let _ = writeln!(
                    out,
                    r##"    <rect x="{:.1}" y="{:.1}" width="{sz:.1}" height="{sz:.1}" rx="3.5" fill="rgb({r},{g},{b})" stroke="#0d1117" stroke-width="1.4"/>"##,
                    p[0] - sz * 0.5,
                    p[1] - sz * 0.5
                );
            }
            NodeKind::Url => {
                let d = rad * 1.25;
                let _ = writeln!(
                    out,
                    r##"    <polygon points="{:.1},{:.1} {:.1},{:.1} {:.1},{:.1} {:.1},{:.1}" fill="rgb({r},{g},{b})" stroke="#0d1117" stroke-width="1.4"/>"##,
                    p[0], p[1] - d,
                    p[0] + d, p[1],
                    p[0], p[1] + d,
                    p[0] - d, p[1]
                );
            }
            NodeKind::Citation => {
                let pts = hexagon_svg_points(p[0], p[1], rad * 1.15);
                if node.in_degree >= 2 {
                    let _ = writeln!(
                        out,
                        r##"    <polygon points="{pts}" fill="rgb({r},{g},{b})" stroke="#0d1117" stroke-width="1.4"{filter_attr}/>"##
                    );
                } else {
                    let _ = writeln!(
                        out,
                        r##"    <polygon points="{pts}" fill="#171d29" stroke="rgb({r},{g},{b})" stroke-width="1.6" stroke-dasharray="3 2"/>"##
                    );
                }
            }
        }
    }
    let _ = writeln!(out, r#"  </g>"#);

    // Layer 4: Node Labels
    if opts.show_labels {
        let _ = writeln!(
            out,
            r#"  <g id="labels" font-family="Inter, -apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif" text-anchor="middle">"#
        );
        for (i, node) in graph.nodes.iter().enumerate() {
            let p = to_screen(positions[i]);
            let rad = node_radius(node, graph.max_in_degree) * scale.clamp(0.45, 1.05);
            let is_hub = node.in_degree >= 2 && node.in_degree * 2 >= graph.max_in_degree;
            let font_size = if is_hub { 11.5 } else { 10.0 };
            let weight = if is_hub { "600" } else { "400" };
            let fill = match node.kind {
                NodeKind::Note => "#e6edf3",
                NodeKind::UnresolvedNote => "#9ca3af",
                NodeKind::Image => "#f0b6e6",
                NodeKind::Url => "#94e2dc",
                NodeKind::Citation => "#f5d487",
            };
            let escaped = xml_escape(&node.label);
            let ly = p[1] + rad + 12.5;
            let _ = writeln!(
                out,
                r##"    <text x="{:.1}" y="{ly:.1}" font-size="{font_size:.1}" font-weight="{weight}" fill="{fill}" stroke="#0d1117" stroke-width="3.2" paint-order="stroke">{escaped}</text>"##,
                p[0]
            );
        }
        let _ = writeln!(out, r#"  </g>"#);
    }

    // Layer 5: Subtle HUD Footer / Legend (only showing node types present in graph)
    let summary = if graph.stats.research_mode {
        format!(
            "Research Citation Graph  •  {} papers  •  {} common sources  •  {} citations  •  {} clusters",
            graph.stats.visible_notes,
            graph.stats.visible_citations,
            graph.stats.visible_edges,
            graph.stats.multi_node_clusters
        )
    } else {
        format!(
            "Obsidian Knowledge Graph  •  {} notes  •  {} edges  •  {} clusters",
            graph.stats.visible_notes, graph.stats.visible_edges, graph.stats.multi_node_clusters
        )
    };
    let mut legend_items = String::new();
    let mut lx = 6.0f32;
    let primary_label = if graph.stats.research_mode { "Paper" } else { "Note" };
    let _ = write!(
        legend_items,
        r##"      <circle cx="{lx:.1}" cy="-4" r="4.5" fill="#58a6ff"/><text x="{:.1}" y="0">{primary_label}</text>"##,
        lx + 10.0
    );
    lx += if graph.stats.research_mode { 66.0 } else { 58.0 };
    if graph.stats.visible_citations > 0 {
        let hex_pts = hexagon_svg_points(lx, -4.0, 5.2);
        let _ = write!(
            legend_items,
            r##"      <polygon points="{hex_pts}" fill="#f5c256"/><text x="{:.1}" y="0">Common Source</text>"##,
            lx + 10.0
        );
        lx += 116.0;
    }
    if graph.stats.visible_unresolved > 0 {
        let _ = write!(
            legend_items,
            r##"      <circle cx="{lx:.1}" cy="-4" r="4.5" fill="#141923" stroke="#9ca3af" stroke-dasharray="2 1.5"/><text x="{:.1}" y="0">Unresolved</text>"##,
            lx + 10.0
        );
        lx += 88.0;
    }
    if graph.stats.visible_images > 0 {
        let _ = write!(
            legend_items,
            r##"      <rect x="{:.1}" y="-8.5" width="9" height="9" rx="2" fill="#e484d4"/><text x="{:.1}" y="0">Image</text>"##,
            lx - 4.5,
            lx + 10.0
        );
        lx += 64.0;
    }
    if graph.stats.visible_urls > 0 {
        let _ = write!(
            legend_items,
            r##"      <polygon points="{:.1},-9 {:.1},-4 {:.1},1 {:.1},-4" fill="#4ecdc4"/><text x="{:.1}" y="0">URL</text>"##,
            lx,
            lx + 5.0,
            lx,
            lx - 5.0,
            lx + 11.0
        );
    }

    let _ = writeln!(
        out,
        r##"  <g id="hud" font-family="Inter, -apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif">
    <text x="24" y="34" font-size="14" font-weight="600" fill="#c9d1d9">{}</text>
    <g transform="translate(24, {:.1})" font-size="11" fill="#8b949e">
{legend_items}
    </g>
  </g>"##,
        xml_escape(&summary),
        h - 22.0
    );

    let _ = writeln!(out, "</svg>");
    out
}

/// Converts a convex polygon into a smooth closed quadratic-midpoint SVG path.
fn smooth_closed_svg_path(pts: &[[f32; 2]]) -> String {
    let n = pts.len();
    if n < 3 {
        return String::new();
    }
    let mut d = String::with_capacity(n * 24);
    let mid = |a: [f32; 2], b: [f32; 2]| [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
    let start = mid(pts[n - 1], pts[0]);
    let _ = write!(d, "M {:.1} {:.1}", start[0], start[1]);
    for i in 0..n {
        let curr = pts[i];
        let next = pts[(i + 1) % n];
        let m = mid(curr, next);
        let _ = write!(d, " Q {:.1} {:.1} {:.1} {:.1}", curr[0], curr[1], m[0], m[1]);
    }
    d.push_str(" Z");
    d
}

fn hexagon_svg_points(cx: f32, cy: f32, r: f32) -> String {
    let mut parts = Vec::with_capacity(6);
    for i in 0..6 {
        let angle = (i as f32) * std::f32::consts::FRAC_PI_3 - std::f32::consts::FRAC_PI_6;
        parts.push(format!("{:.1},{:.1}", cx + angle.cos() * r, cy + angle.sin() * r));
    }
    parts.join(" ")
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let cp = ch as u32;
        // Strip illegal XML 1.0 control characters (keep TAB, LF, CR and valid Unicode scalars)
        let valid_xml = ch == '\t'
            || ch == '\n'
            || ch == '\r'
            || (0x20..=0xD7FF).contains(&cp)
            || (0xE000..=0xFFFD).contains(&cp)
            || (0x10000..=0x10FFFF).contains(&cp);
        if !valid_xml {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}
