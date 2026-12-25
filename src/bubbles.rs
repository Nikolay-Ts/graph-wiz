use crate::clustering::node_radius;
use crate::graph::KnowledgeGraph;
use std::f32::consts::TAU;

#[derive(Debug, Clone)]
pub struct ClusterBubble {
    pub cluster_id: usize,
    pub label: String,
    #[allow(dead_code)]
    pub top_tag: Option<String>,
    pub node_count: usize,
    pub color: [u8; 3],
    /// Smooth rounded convex hull polygon in world coordinates (CCW order)
    pub polygon: Vec<[f32; 2]>,
    /// Anchor position at the top crown of the bubble for the tag pill label
    pub label_pos: [f32; 2],
    #[allow(dead_code)]
    pub centroid: [f32; 2],
}

/// Computes smooth, padded convex background bubbles for clusters.
/// Only produces bubbles when `show_bubbles` is true (including both connected
/// knowledge clusters labeled with their most common `#tag` and the grouped
/// `"Orphans"` bubble when orphans are visible).
pub fn compute_cluster_bubbles(
    graph: &KnowledgeGraph,
    positions: &[[f32; 2]],
    spread: f32,
    show_bubbles: bool,
) -> Vec<ClusterBubble> {
    if !show_bubbles || graph.nodes.is_empty() || positions.len() != graph.nodes.len() {
        return Vec::new();
    }

    let pad = 32.0 + 12.0 * spread.clamp(0.35, 2.5);
    const SAMPLES_PER_NODE: usize = 16;

    let mut bubbles = Vec::new();

    for cluster in &graph.clusters {
        if cluster.member_ids.is_empty() {
            continue;
        }
        if !cluster.is_orphan_cluster && cluster.member_ids.len() < 2 {
            continue;
        }

        let mut sample_points = Vec::with_capacity(cluster.member_ids.len() * SAMPLES_PER_NODE);
        let mut cx = 0.0f32;
        let mut cy = 0.0f32;
        let cluster_pad = if cluster.is_orphan_cluster {
            pad * 0.82
        } else {
            pad
        };

        for &nid in &cluster.member_ids {
            let p = positions[nid];
            cx += p[0];
            cy += p[1];
            let r = node_radius(&graph.nodes[nid], graph.max_in_degree) + cluster_pad;
            for s in 0..SAMPLES_PER_NODE {
                let angle = (s as f32 / SAMPLES_PER_NODE as f32) * TAU;
                sample_points.push([p[0] + angle.cos() * r, p[1] + angle.sin() * r]);
            }
        }

        let inv = 1.0 / cluster.member_ids.len() as f32;
        let centroid = [cx * inv, cy * inv];

        let polygon = convex_hull(&mut sample_points);
        if polygon.len() < 3 {
            continue;
        }

        // Compute clean top-crown anchor for the cluster's #tag badge
        let mut min_y = f32::INFINITY;
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        for p in &polygon {
            min_y = min_y.min(p[1]);
            min_x = min_x.min(p[0]);
            max_x = max_x.max(p[0]);
        }

        // Average x of points near the top crest so the badge visually centers on the top edge
        let top_band = min_y + 14.0;
        let mut top_x_sum = 0.0f32;
        let mut top_count = 0usize;
        for p in &polygon {
            if p[1] <= top_band {
                top_x_sum += p[0];
                top_count += 1;
            }
        }
        let label_x = if top_count > 0 {
            top_x_sum / top_count as f32
        } else {
            (min_x + max_x) * 0.5
        };

        bubbles.push(ClusterBubble {
            cluster_id: cluster.id,
            label: cluster.display_label.clone(),
            top_tag: cluster.top_tag.clone(),
            node_count: cluster.member_ids.len(),
            color: cluster.color,
            polygon,
            label_pos: [label_x, min_y],
            centroid,
        });
    }

    bubbles
}

/// Andrew's monotone chain 2D convex hull algorithm (returns vertices in CCW order).
fn convex_hull(points: &mut [[f32; 2]]) -> Vec<[f32; 2]> {
    if points.len() <= 2 {
        return points.to_vec();
    }

    points.sort_by(|a, b| {
        a[0].total_cmp(&b[0])
            .then_with(|| a[1].total_cmp(&b[1]))
    });

    let mut lower: Vec<[f32; 2]> = Vec::with_capacity(points.len());
    for &p in points.iter() {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0.0 {
            lower.pop();
        }
        lower.push(p);
    }

    let mut upper: Vec<[f32; 2]> = Vec::with_capacity(points.len());
    for &p in points.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0.0 {
            upper.pop();
        }
        upper.push(p);
    }

    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

#[inline]
fn cross(o: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}
