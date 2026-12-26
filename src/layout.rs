use crate::clustering::node_radius;
use crate::graph::KnowledgeGraph;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy)]
pub struct LayoutParams {
    pub spread: f32,
    pub cluster_strength: f32,
    /// Controls how loose/elastic links feel (1.0 = balanced, 1.5..3.0 = loose, fluid movement)
    pub looseness: f32,
    pub damping: f32,
    pub center_gravity: f32,
}

impl Default for LayoutParams {
    fn default() -> Self {
        Self {
            spread: 1.0,
            cluster_strength: 1.0,
            looseness: 1.35,
            damping: 0.77,
            center_gravity: 0.010,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ForceLayout {
    pub positions: Vec<[f32; 2]>,
    pub velocities: Vec<[f32; 2]>,
    pub pinned: Vec<bool>,
    pub energy: f32,
    pub steps_run: usize,
}

impl ForceLayout {
    pub fn new(graph: &KnowledgeGraph, params: &LayoutParams) -> Self {
        let n = graph.nodes.len();
        let mut positions = vec![[0.0f32; 2]; n];
        let velocities = vec![[0.0f32; 2]; n];
        let pinned = vec![false; n];

        seed_positions(graph, &mut positions, params);

        Self {
            positions,
            velocities,
            pinned,
            energy: if n == 0 { 0.0 } else { 1.0 },
            steps_run: 0,
        }
    }

    /// Rebuilds layout vectors when filters change, preserving positions of existing nodes
    /// by matching node keys so toggling filters feels smooth and continuous.
    pub fn sync_with_graph(
        &mut self,
        graph: &KnowledgeGraph,
        previous_keys: &[String],
        params: &LayoutParams,
    ) {
        let old_pos: HashMap<&str, [f32; 2]> = previous_keys
            .iter()
            .zip(self.positions.iter())
            .map(|(k, &p)| (k.as_str(), p))
            .collect();

        let n = graph.nodes.len();
        let mut new_positions = vec![[0.0f32; 2]; n];
        seed_positions(graph, &mut new_positions, params);

        let mut known = vec![false; n];
        for (i, node) in graph.nodes.iter().enumerate() {
            if let Some(&pos) = old_pos.get(node.key.as_str()) {
                new_positions[i] = pos;
                known[i] = true;
            }
        }

        // For newly appeared nodes, spawn them near their known connected neighbors if any
        for (i, &is_known) in known.iter().enumerate() {
            if is_known {
                continue;
            }
            let mut sum = [0.0f32, 0.0f32];
            let mut count = 0usize;
            for edge in &graph.edges {
                let nbr = if edge.source == i {
                    Some(edge.target)
                } else if edge.target == i {
                    Some(edge.source)
                } else {
                    None
                };
                if let Some(j) = nbr {
                    if known[j] {
                        sum[0] += new_positions[j][0];
                        sum[1] += new_positions[j][1];
                        count += 1;
                    }
                }
            }
            if count > 0 {
                let angle = (i as f32) * 2.3999632;
                let offset = 28.0 * params.spread.clamp(0.4, 2.5);
                new_positions[i] = [
                    sum[0] / count as f32 + angle.cos() * offset,
                    sum[1] / count as f32 + angle.sin() * offset,
                ];
            }
        }

        self.positions = new_positions;
        self.velocities = vec![[0.0f32; 2]; n];
        self.pinned = vec![false; n];
        self.energy = if n == 0 { 0.0 } else { 1.0 };
    }

    pub fn reheat(&mut self) {
        self.energy = 1.0;
        // Tiny deterministic jitter to escape flat local minima if any
        for (i, v) in self.velocities.iter_mut().enumerate() {
            let a = (i as f32) * 2.3999632;
            v[0] += a.cos() * 2.0;
            v[1] += a.sin() * 2.0;
        }
    }

    pub fn run_iterations(&mut self, graph: &KnowledgeGraph, params: &LayoutParams, iterations: usize) {
        for _ in 0..iterations {
            self.step(graph, params, 1.0);
        }
        // Recenter final layout around (0, 0)
        self.recenter();
    }

    pub fn recenter(&mut self) {
        if self.positions.is_empty() {
            return;
        }
        let mut sx = 0.0f32;
        let mut sy = 0.0f32;
        for p in &self.positions {
            sx += p[0];
            sy += p[1];
        }
        let inv = 1.0 / self.positions.len() as f32;
        let cx = sx * inv;
        let cy = sy * inv;
        for p in &mut self.positions {
            p[0] -= cx;
            p[1] -= cy;
        }
    }

    /// Applies a subtle elastic tug to direct neighbors when a node is actively dragged
    /// so related nodes visibly follow right away alongside the spring physics.
    pub fn apply_drag_follow(&mut self, graph: &KnowledgeGraph, dragged_id: usize, delta: [f32; 2]) {
        if dragged_id >= self.positions.len() {
            return;
        }
        let d_len = (delta[0] * delta[0] + delta[1] * delta[1]).sqrt();
        if d_len < 1e-4 {
            return;
        }
        for edge in &graph.edges {
            let nbr = if edge.source == dragged_id {
                Some(edge.target)
            } else if edge.target == dragged_id {
                Some(edge.source)
            } else {
                None
            };
            if let Some(j) = nbr {
                if j < self.velocities.len() && !self.pinned[j] {
                    let strength = if edge.bidirectional { 0.24 } else { 0.16 };
                    self.velocities[j][0] += delta[0] * strength;
                    self.velocities[j][1] += delta[1] * strength;
                }
            }
        }
    }

    /// Applies gentle, multi-harmonic procedural drift and subtle cluster-cell breathing
    /// so nodes sway and pulse smoothly like living organisms without jitter or tearing clusters apart.
    pub fn apply_organic_motion(
        &mut self,
        graph: &KnowledgeGraph,
        time_secs: f32,
        activity: f32,
        spread: f32,
    ) {
        let n = graph.nodes.len().min(self.velocities.len());
        if n == 0 || activity <= 0.001 {
            return;
        }
        let amp = 0.22 * activity.clamp(0.0, 3.0) * spread.clamp(0.4, 2.5).sqrt();
        for i in 0..n {
            if self.pinned[i] {
                continue;
            }
            // Deterministic per-node organic phases using golden-ratio hashes
            let seed = (i as f32 + 1.0) * 1.6180339;
            let cid_phase = (graph.nodes[i].cluster_id as f32 + 1.0) * 1.37;

            let f1 = 0.55 + 0.35 * ((seed * 3.1).sin() * 0.5 + 0.5);
            let f2 = 1.15 + 0.45 * ((seed * 7.3).cos() * 0.5 + 0.5);
            let p1 = seed * 6.283185;
            let p2 = seed * 11.4159 + cid_phase;

            // Layered smooth wave (gentle cellular drift + subtle shared cluster rhythm)
            let dx = (time_secs * f1 + p1).sin() * 0.65
                + (time_secs * f2 + p2).cos() * 0.35
                + (time_secs * 0.42 + cid_phase).sin() * 0.22;
            let dy = (time_secs * f1 * 0.91 + p1 + 1.57).cos() * 0.65
                + (time_secs * f2 * 1.07 + p2 + 0.8).sin() * 0.35
                + (time_secs * 0.38 + cid_phase + 1.1).cos() * 0.22;

            self.velocities[i][0] += dx * amp;
            self.velocities[i][1] += dy * amp;
        }
    }

    pub fn step(&mut self, graph: &KnowledgeGraph, params: &LayoutParams, dt: f32) {
        let n = graph.nodes.len();
        if n == 0 {
            self.energy = 0.0;
            return;
        }
        if self.positions.len() != n {
            *self = Self::new(graph, params);
        }

        let spread = params.spread.clamp(0.15, 6.0);
        let cs = params.cluster_strength.clamp(0.0, 3.0);
        let loose = params.looseness.clamp(0.3, 3.5);
        let dt = if dt.is_finite() { dt.clamp(0.1, 1.0) } else { 0.5 };

        let mut forces = vec![[0.0f32; 2]; n];

        let radii: Vec<f32> = graph
            .nodes
            .iter()
            .map(|node| node_radius(node, graph.max_in_degree))
            .collect();

        // Degree-weighted inertial mass eliminates high-degree hub jitter & Euler oscillation
        let masses: Vec<f32> = graph
            .nodes
            .iter()
            .map(|node| 1.0 + 0.30 * (node.degree as f32))
            .collect();

        // Precompute cluster size & generous spread multiplier for larger clusters
        let cluster_sizes: Vec<usize> = graph
            .clusters
            .iter()
            .map(|c| c.member_ids.len())
            .collect();
        let cluster_spread_mult = |cid: usize| -> f32 {
            let sz = cluster_sizes.get(cid).copied().unwrap_or(1) as f32;
            1.0 + 0.20 * (sz.sqrt() - 1.5).max(0.0)
        };

        // 1. Pairwise node-node repulsion (smooth & bounded to prevent jitter in large clusters)
        let repulsion_k = 13500.0 * spread.powf(1.65) * (0.75 + 0.25 * loose);
        for i in 0..n {
            let pi = self.positions[i];
            let ri = radii[i];
            let ci = graph.nodes[i].cluster_id;
            let ci_mult = cluster_spread_mult(ci);
            for j in (i + 1)..n {
                let pj = self.positions[j];
                let mut dx = pi[0] - pj[0];
                let mut dy = pi[1] - pj[1];
                let mut dist_sq = dx * dx + dy * dy;

                if dist_sq < 0.04 {
                    let angle = ((i * 31 + j * 17) as f32) * 0.618034;
                    dx = angle.cos() * 0.5;
                    dy = angle.sin() * 0.5;
                    dist_sq = 0.25;
                }

                let dist = dist_sq.sqrt();
                let same_cluster = ci == graph.nodes[j].cluster_id;
                let size_boost = if same_cluster {
                    ci_mult
                } else {
                    0.5 * (ci_mult + cluster_spread_mult(graph.nodes[j].cluster_id))
                };

                let min_dist = (ri + radii[j]) * (3.2 + 1.15 * spread) * size_boost.min(2.2);
                let soft_dist_sq = dist_sq + 420.0 * spread * size_boost;

                let cross_mult = if !same_cluster {
                    1.0 + 0.40 * cs
                } else {
                    size_boost.powf(0.85)
                };

                let mut f = ((repulsion_k * cross_mult) / soft_dist_sq).min(28.0);
                if dist < min_dist {
                    // Smooth bounded collision push (never overshoots / jitters)
                    let overlap_ratio = (min_dist - dist) / min_dist.max(1.0);
                    f += overlap_ratio * 16.0;
                }

                let fx = (dx / dist) * f;
                let fy = (dy / dist) * f;

                forces[i][0] += fx;
                forces[i][1] += fy;
                forces[j][0] -= fx;
                forces[j][1] -= fy;
            }
        }

        // 2. Edge spring attraction (Hooke's law, softened by `looseness` for fluid movement)
        let base_edge_len = 132.0 * spread * (0.72 + 0.28 * loose);
        for edge in &graph.edges {
            let u = edge.source;
            let v = edge.target;
            let dx = self.positions[v][0] - self.positions[u][0];
            let dy = self.positions[v][1] - self.positions[u][1];
            let dist = (dx * dx + dy * dy).sqrt().max(0.01);

            let cu = graph.nodes[u].cluster_id;
            let cv = graph.nodes[v].cluster_id;
            let same_cluster = cu == cv;
            let size_boost = if same_cluster {
                cluster_spread_mult(cu)
            } else {
                0.5 * (cluster_spread_mult(cu) + cluster_spread_mult(cv))
            };

            let weight_factor = (1.0 + (edge.weight - 1.0).max(0.0) * 0.16).min(1.65);
            let bidir_bonus = if edge.bidirectional { 1.12 } else { 1.0 };
            let dragging_bonus = if self.pinned[u] || self.pinned[v] { 2.4 } else { 1.0 };

            let (ideal_len, stiffness, pull_only) = if same_cluster {
                let len = base_edge_len * size_boost * (1.0 / (1.0 + 0.06 * cs));
                let k = (0.026 / loose) * (1.0 + 0.24 * cs) * weight_factor * bidir_bonus * dragging_bonus;
                (len, k, false)
            } else {
                let su = (cluster_sizes.get(cu).copied().unwrap_or(1) as f32).sqrt();
                let sv = (cluster_sizes.get(cv).copied().unwrap_or(1) as f32).sqrt();
                let len = base_edge_len * (2.2 + 0.45 * cs + 0.35 * (su + sv));
                let k = (0.010 / loose) / (1.0 + 0.25 * cs) * dragging_bonus;
                (len, k, true)
            };

            let raw_disp = dist - ideal_len;
            if pull_only && raw_disp <= 0.0 {
                continue;
            }
            let disp = raw_disp.clamp(-420.0, 420.0);
            let f = (disp * stiffness).clamp(-24.0, 24.0);
            let fx = (dx / dist) * f;
            let fy = (dy / dist) * f;

            forces[u][0] += fx;
            forces[u][1] += fy;
            forces[v][0] -= fx;
            forces[v][1] -= fy;
        }

        // 3. Cluster cohesion & inter-cluster bubble separation (including shared Orphans group)
        if !graph.clusters.is_empty() {
            struct ClusterGeom {
                cluster_idx: usize,
                centroid: [f32; 2],
                radius: f32,
                is_orphan: bool,
            }

            let mut active_clusters: Vec<ClusterGeom> = Vec::new();
            for (c_idx, cluster) in graph.clusters.iter().enumerate() {
                if !cluster.is_orphan_cluster && (cluster.member_ids.len() < 2 || cs <= 0.001) {
                    continue;
                }
                if cluster.member_ids.is_empty() {
                    continue;
                }

                let mut cx = 0.0f32;
                let mut cy = 0.0f32;
                let mut wsum = 0.0f32;
                for &nid in &cluster.member_ids {
                    let w = 1.0 + (graph.nodes[nid].degree as f32).sqrt() * 0.35;
                    cx += self.positions[nid][0] * w;
                    cy += self.positions[nid][1] * w;
                    wsum += w;
                }
                cx /= wsum.max(1.0);
                cy /= wsum.max(1.0);

                let m_sqrt = (cluster.member_ids.len() as f32).sqrt();
                // Compute cluster radius via RMS dispersion (robust to single outliers)
                let mut dist_sq_sum = 0.0f32;
                let mut max_r = if cluster.is_orphan_cluster { 40.0f32 } else { 52.0f32 };

                for &nid in &cluster.member_ids {
                    let dx = cx - self.positions[nid][0];
                    let dy = cy - self.positions[nid][1];
                    let dist = (dx * dx + dy * dy).sqrt();
                    dist_sq_sum += dist * dist;
                    max_r = max_r.max(dist + radii[nid]);

                    if cluster.is_orphan_cluster {
                        // Gentle cohesion keeps orphans neatly gathered without jitter
                        let pull = 0.032 / (1.0 + 0.18 * m_sqrt) / spread.sqrt().max(0.6);
                        forces[nid][0] += (dx * pull).clamp(-10.0, 10.0);
                        forces[nid][1] += (dy * pull).clamp(-10.0, 10.0);
                    } else {
                        // Scale centroid pull inversely with sqrt(cluster size) so large clusters
                        // stay well-spread and never collapse into a jittering ball
                        let hub_factor =
                            1.0 + 0.28 * (graph.nodes[nid].in_degree as f32 / graph.max_in_degree as f32);
                        let pull = (0.0085 * cs * hub_factor) / (loose.sqrt() * (1.0 + 0.30 * m_sqrt));
                        forces[nid][0] += (dx * pull).clamp(-8.0, 8.0);
                        forces[nid][1] += (dy * pull).clamp(-8.0, 8.0);
                    }
                }

                let rms_r = (dist_sq_sum / cluster.member_ids.len().max(1) as f32).sqrt() * 1.35 + 32.0;
                let effective_r = max_r.min(rms_r * 1.15);

                active_clusters.push(ClusterGeom {
                    cluster_idx: c_idx,
                    centroid: [cx, cy],
                    radius: effective_r,
                    is_orphan: cluster.is_orphan_cluster,
                });
            }

            // Soft, bounded inter-cluster bubble repulsion so large bubbles separate smoothly
            for a in 0..active_clusters.len() {
                for b in (a + 1)..active_clusters.len() {
                    let ca = &active_clusters[a];
                    let cb = &active_clusters[b];
                    let eff_cs = if ca.is_orphan || cb.is_orphan {
                        cs.max(0.85)
                    } else {
                        cs
                    };
                    let bubble_gap = 108.0 * spread * (0.80 + 0.35 * eff_cs);

                    let mut dx = ca.centroid[0] - cb.centroid[0];
                    let mut dy = ca.centroid[1] - cb.centroid[1];
                    let mut dist = (dx * dx + dy * dy).sqrt();
                    if dist < 0.1 {
                        let angle = ((a * 13 + b * 29) as f32) * 1.1;
                        dx = angle.cos();
                        dy = angle.sin();
                        dist = 1.0;
                    }
                    let target_dist = ca.radius + cb.radius + bubble_gap;
                    if dist < target_dist {
                        let overlap = ((target_dist - dist) * 0.026 * eff_cs).min(10.0);
                        // Mass-weighted separation: larger clusters hold their central ground
                        // while smaller clusters (and orphans) smoothly yield outward.
                        let sz_a = graph.clusters[ca.cluster_idx].member_ids.len().max(1) as f32;
                        let sz_b = graph.clusters[cb.cluster_idx].member_ids.len().max(1) as f32;
                        let wa = (1.0 / sz_a.sqrt()) * if ca.is_orphan { 1.6 } else { 1.0 };
                        let wb = (1.0 / sz_b.sqrt()) * if cb.is_orphan { 1.6 } else { 1.0 };
                        let w_sum = (wa + wb).max(1e-4);
                        let share_a = 2.0 * (wa / w_sum);
                        let share_b = 2.0 * (wb / w_sum);

                        let ux = dx / dist;
                        let uy = dy / dist;
                        let fx_a = ux * overlap * share_a;
                        let fy_a = uy * overlap * share_a;
                        let fx_b = ux * overlap * share_b;
                        let fy_b = uy * overlap * share_b;

                        for &nid in &graph.clusters[ca.cluster_idx].member_ids {
                            forces[nid][0] += fx_a;
                            forces[nid][1] += fy_a;
                        }
                        for &nid in &graph.clusters[cb.cluster_idx].member_ids {
                            forces[nid][0] -= fx_b;
                            forces[nid][1] -= fy_b;
                        }
                    }
                }
            }
        }

        // 4. Size-ordered radial gravity: anchors the largest cluster(s) at the center
        //    and places smaller clusters (and orphans) on progressively outer shells.
        let base_g = params.center_gravity / spread.sqrt().max(0.5);
        let non_orphan_clusters = graph
            .clusters
            .iter()
            .filter(|c| !c.is_orphan_cluster && !c.member_ids.is_empty())
            .count();
        let max_cluster_sz = graph
            .clusters
            .iter()
            .filter(|c| !c.is_orphan_cluster)
            .map(|c| c.member_ids.len())
            .max()
            .unwrap_or(1)
            .max(1) as f32;

        if graph.clusters.is_empty() {
            for i in 0..n {
                let px = self.positions[i][0];
                let py = self.positions[i][1];
                forces[i][0] -= (px * base_g).clamp(-10.0, 10.0);
                forces[i][1] -= (py * base_g).clamp(-10.0, 10.0);
            }
        } else {
            let core_radius_est = (120.0 + max_cluster_sz.sqrt() * 68.0) * spread;
            let outer_shell_radius = core_radius_est + (180.0 + (n as f32).sqrt() * 34.0) * spread;

            for cluster in &graph.clusters {
                if cluster.member_ids.is_empty() {
                    continue;
                }
                let mut cx = 0.0f32;
                let mut cy = 0.0f32;
                for &nid in &cluster.member_ids {
                    cx += self.positions[nid][0];
                    cy += self.positions[nid][1];
                }
                let inv_m = 1.0 / cluster.member_ids.len() as f32;
                cx *= inv_m;
                cy *= inv_m;

                let target_r = if cluster.is_orphan_cluster {
                    if non_orphan_clusters == 0 {
                        0.0
                    } else {
                        outer_shell_radius * 1.12
                    }
                } else if non_orphan_clusters <= 1 {
                    0.0
                } else {
                    let sz = cluster.member_ids.len() as f32;
                    let rel_size = (sz.sqrt() / max_cluster_sz.sqrt()).clamp(0.0, 1.0);
                    (1.0 - rel_size) * outer_shell_radius
                };

                let (rfx, rfy) = if target_r <= 1.0 {
                    // Largest cluster(s): pull strongly toward the center (0, 0)
                    let g = base_g * 1.85;
                    ((-cx * g).clamp(-10.0, 10.0), (-cy * g).clamp(-10.0, 10.0))
                } else {
                    let dist = (cx * cx + cy * cy).sqrt();
                    let (ux, uy) = if dist > 1.0 {
                        (cx / dist, cy / dist)
                    } else {
                        let a = (cluster.id as f32 + 1.0) * 2.3999632;
                        (a.cos(), a.sin())
                    };
                    let err = target_r - dist;
                    let g = base_g * 1.35;
                    let mag = (err * g).clamp(-10.0, 10.0);
                    (ux * mag, uy * mag)
                };

                for &nid in &cluster.member_ids {
                    forces[nid][0] += rfx;
                    forces[nid][1] += rfy;
                    // Gentle per-node centering inside the central cluster prevents stragglers
                    if target_r <= 1.0 {
                        let g_local = base_g * 0.25;
                        forces[nid][0] -= (self.positions[nid][0] * g_local).clamp(-4.0, 4.0);
                        forces[nid][1] -= (self.positions[nid][1] * g_local).clamp(-4.0, 4.0);
                    }
                }
            }
        }

        // 5. Integrate velocities & positions with mass, force clamp, and micro-jitter deadband
        let max_speed = 26.0 * spread.clamp(0.5, 3.0);
        let max_accel = 32.0;
        let mut total_disp = 0.0f32;

        for i in 0..n {
            if self.pinned[i] {
                self.velocities[i] = [0.0, 0.0];
                continue;
            }

            let inv_mass = 1.0 / masses[i];
            let mut ax = forces[i][0] * inv_mass;
            let mut ay = forces[i][1] * inv_mass;
            let amag = (ax * ax + ay * ay).sqrt();
            if amag > max_accel {
                let s = max_accel / amag;
                ax *= s;
                ay *= s;
            }

            let mut vx = (self.velocities[i][0] + ax * dt) * params.damping;
            let mut vy = (self.velocities[i][1] + ay * dt) * params.damping;

            let speed = (vx * vx + vy * vy).sqrt();
            if speed < 0.04 && amag < 0.08 {
                vx = 0.0;
                vy = 0.0;
            } else if speed > max_speed {
                let scale = max_speed / speed;
                vx *= scale;
                vy *= scale;
            }

            self.velocities[i] = [vx, vy];
            self.positions[i][0] += vx * dt;
            self.positions[i][1] += vy * dt;
            total_disp += speed;
        }

        self.energy = total_disp / (n as f32);
        self.steps_run += 1;
    }

    pub fn bounds(&self, margin: f32) -> ([f32; 2], [f32; 2]) {
        if self.positions.is_empty() {
            return ([-100.0, -100.0], [100.0, 100.0]);
        }
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for p in &self.positions {
            min_x = min_x.min(p[0]);
            min_y = min_y.min(p[1]);
            max_x = max_x.max(p[0]);
            max_y = max_y.max(p[1]);
        }
        ([min_x - margin, min_y - margin], [max_x + margin, max_y + margin])
    }
}

/// Deterministic size-ordered concentric seeding: places the largest cluster at the
/// center `(0, 0)`, arranges progressively smaller clusters outward along a golden-angle
/// spiral, and puts the Orphans cluster on the outermost edge.
fn seed_positions(graph: &KnowledgeGraph, positions: &mut [[f32; 2]], params: &LayoutParams) {
    let spread = params.spread.clamp(0.2, 5.0);
    let n = graph.nodes.len();
    let mut ranked_clusters: Vec<usize> = graph
        .clusters
        .iter()
        .enumerate()
        .filter(|(_, c)| !c.is_orphan_cluster && !c.member_ids.is_empty())
        .map(|(i, _)| i)
        .collect();

    // Largest clusters first so they claim the center; smallest clusters go to the outer edges
    ranked_clusters.sort_by(|&a, &b| {
        graph.clusters[b]
            .member_ids
            .len()
            .cmp(&graph.clusters[a].member_ids.len())
            .then_with(|| a.cmp(&b))
    });

    let max_cluster_sz = ranked_clusters
        .first()
        .map(|&cid| graph.clusters[cid].member_ids.len())
        .unwrap_or(1)
        .max(1) as f32;
    let core_radius_est = (120.0 + max_cluster_sz.sqrt() * 68.0) * spread;
    let outer_shell_radius = core_radius_est + (180.0 + (n as f32).sqrt() * 34.0) * spread;

    let mut max_connected_r = 0.0f32;

    for (rank, &cid) in ranked_clusters.iter().enumerate() {
        let cluster = &graph.clusters[cid];
        let sz = cluster.member_ids.len().max(1) as f32;
        let (cx, cy) = if rank == 0 {
            (0.0f32, 0.0f32)
        } else {
            let rel_size = (sz.sqrt() / max_cluster_sz.sqrt()).clamp(0.0, 1.0);
            let ring_r = (core_radius_est * 0.85)
                + (1.0 - rel_size) * (outer_shell_radius - core_radius_est * 0.65)
                + ((rank as f32).sqrt() - 1.0) * 58.0 * spread;
            let angle = (rank as f32) * 2.3999632 - std::f32::consts::FRAC_PI_2;
            (angle.cos() * ring_r, angle.sin() * ring_r)
        };

        // Place highest-degree members near center of their cluster spiral
        let mut sorted_members = cluster.member_ids.clone();
        sorted_members.sort_by(|&a, &b| graph.nodes[b].degree.cmp(&graph.nodes[a].degree));

        let size_boost = 1.0 + 0.16 * (sz.sqrt() - 1.5).max(0.0);
        for (local_i, &nid) in sorted_members.iter().enumerate() {
            let r = (local_i as f32).sqrt() * 82.0 * size_boost * spread;
            let theta = (local_i as f32) * 2.3999632;
            let px = cx + theta.cos() * r;
            let py = cy + theta.sin() * r;
            positions[nid] = [px, py];
            max_connected_r = max_connected_r.max((px * px + py * py).sqrt());
        }
    }

    // Place all orphans together in one tidy cluster on the outermost rim
    if let Some(orphan_cluster) = graph.clusters.iter().find(|c| c.is_orphan_cluster) {
        let orphan_cx = if ranked_clusters.is_empty() {
            0.0
        } else {
            (max_connected_r + 220.0 * spread).max(outer_shell_radius * 1.12)
        };
        let orphan_cy = 0.0;
        for (idx, &nid) in orphan_cluster.member_ids.iter().enumerate() {
            let r = (idx as f32).sqrt() * 38.0 * spread;
            let theta = (idx as f32) * 2.3999632;
            positions[nid] = [orphan_cx + theta.cos() * r, orphan_cy + theta.sin() * r];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{FilterConfig, RawVault};
    use crate::parser::parse_markdown_content;
    use std::path::PathBuf;

    #[test]
    fn large_dense_clusters_settle_smoothly_without_jitter() {
        let mut notes = Vec::new();
        // 45-node dense cluster A + 25-node cluster B with cross-cluster bridges
        for i in 0..45 {
            let links = format!(
                "#big [[A{}]] [[A{}]] [[A0]]{}",
                (i + 1) % 45,
                (i + 7) % 45,
                if i % 15 == 0 { " [[B0]]" } else { "" }
            );
            notes.push(parse_markdown_content(
                &links,
                PathBuf::from(format!("A{i}.md")),
                format!("A{i}.md"),
                format!("A{i}"),
            ));
        }
        for i in 0..25 {
            let links = format!("#med [[B{}]] [[B{}]] [[B0]]", (i + 1) % 25, (i + 5) % 25);
            notes.push(parse_markdown_content(
                &links,
                PathBuf::from(format!("B{i}.md")),
                format!("B{i}.md"),
                format!("B{i}"),
            ));
        }

        let vault = RawVault::new(notes, PathBuf::from("."));
        let graph = vault.build_graph(&FilterConfig::default());
        let params = LayoutParams::default();
        let mut layout = ForceLayout::new(&graph, &params);
        let mut e_at_250 = 0.0f32;
        for step_i in 0..800 {
            layout.step(&graph, &params, 0.72);
            if step_i == 250 {
                e_at_250 = layout.energy;
            }
        }

        assert!(layout.positions.iter().all(|p| p[0].is_finite() && p[1].is_finite()));
        assert!(
            layout.energy <= e_at_250 && layout.energy < 0.45,
            "Expected large cluster layout to settle smoothly without jitter (e@250={e_at_250}, final={})",
            layout.energy
        );

        // Verify average nearest-neighbor distance is generously spaced
        let mut sum_nn = 0.0f32;
        for i in 0..layout.positions.len() {
            let mut best = f32::INFINITY;
            for j in 0..layout.positions.len() {
                if i == j {
                    continue;
                }
                let dx = layout.positions[i][0] - layout.positions[j][0];
                let dy = layout.positions[i][1] - layout.positions[j][1];
                best = best.min((dx * dx + dy * dy).sqrt());
            }
            sum_nn += best;
        }
        let avg_nn = sum_nn / layout.positions.len() as f32;
        assert!(
            avg_nn > 38.0,
            "Expected large cluster nodes to be well-spaced, got avg nearest-neighbor dist={avg_nn}"
        );
    }

    #[test]
    fn larger_clusters_stay_centered_and_smaller_clusters_move_outward() {
        let mut notes = Vec::new();
        // Large cluster: 30 nodes
        for i in 0..30 {
            let links = format!("#core [[Big{}]] [[Big{}]] [[Big0]]", (i + 1) % 30, (i + 5) % 30);
            notes.push(parse_markdown_content(
                &links,
                PathBuf::from(format!("Big{i}.md")),
                format!("Big{i}.md"),
                format!("Big{i}"),
            ));
        }
        // Medium cluster: 12 nodes
        for i in 0..12 {
            let links = format!("#mid [[Mid{}]] [[Mid0]]", (i + 1) % 12);
            notes.push(parse_markdown_content(
                &links,
                PathBuf::from(format!("Mid{i}.md")),
                format!("Mid{i}.md"),
                format!("Mid{i}"),
            ));
        }
        // Three small clusters: 4 nodes each
        for g in 0..3 {
            for i in 0..4 {
                let links = format!("#small{g} [[Sm{g}_{}]] [[Sm{g}_0]]", (i + 1) % 4);
                notes.push(parse_markdown_content(
                    &links,
                    PathBuf::from(format!("Sm{g}_{i}.md")),
                    format!("Sm{g}_{i}.md"),
                    format!("Sm{g}_{i}"),
                ));
            }
        }
        // 5 orphans
        for i in 0..5 {
            notes.push(parse_markdown_content(
                "Standalone note",
                PathBuf::from(format!("Orphan{i}.md")),
                format!("Orphan{i}.md"),
                format!("Orphan{i}"),
            ));
        }

        let vault = RawVault::new(notes, PathBuf::from("."));
        let graph = vault.build_graph(&FilterConfig::default());
        let params = LayoutParams::default();
        let mut layout = ForceLayout::new(&graph, &params);
        layout.run_iterations(&graph, &params, 500);

        let centroid_dist = |members: &[usize]| -> f32 {
            let mut sx = 0.0f32;
            let mut sy = 0.0f32;
            for &id in members {
                sx += layout.positions[id][0];
                sy += layout.positions[id][1];
            }
            let cx = sx / members.len().max(1) as f32;
            let cy = sy / members.len().max(1) as f32;
            (cx * cx + cy * cy).sqrt()
        };

        let largest = graph
            .clusters
            .iter()
            .filter(|c| !c.is_orphan_cluster)
            .max_by_key(|c| c.member_ids.len())
            .expect("largest cluster");
        let small_clusters: Vec<_> = graph
            .clusters
            .iter()
            .filter(|c| !c.is_orphan_cluster && c.member_ids.len() <= 5)
            .collect();
        let orphan_cluster = graph
            .clusters
            .iter()
            .find(|c| c.is_orphan_cluster)
            .expect("orphan cluster");

        let largest_r = centroid_dist(&largest.member_ids);
        let avg_small_r = small_clusters
            .iter()
            .map(|c| centroid_dist(&c.member_ids))
            .sum::<f32>()
            / small_clusters.len().max(1) as f32;
        let orphan_r = centroid_dist(&orphan_cluster.member_ids);

        assert!(
            largest_r < avg_small_r * 0.5,
            "Expected largest cluster near center (r={largest_r:.1}) vs small clusters outward (avg r={avg_small_r:.1})"
        );
        assert!(
            largest_r < orphan_r * 0.5,
            "Expected largest cluster near center (r={largest_r:.1}) vs orphans outward (r={orphan_r:.1})"
        );
    }
}
