use crate::citation_fetcher::{CitationFetchJob, FetchUpdate};
use obsidian_graph_viz::bubbles::compute_cluster_bubbles;
use obsidian_graph_viz::clustering::{edge_color, node_color, node_radius};
use obsidian_graph_viz::csv_export::export_csv;
use obsidian_graph_viz::graph::{EdgeKind, FilterConfig, KnowledgeGraph, NodeKind, RawVault};
use obsidian_graph_viz::layout::{ForceLayout, LayoutParams};
use obsidian_graph_viz::parser::{ParsedNote, RawLink};
use obsidian_graph_viz::svg_export::{ExportOptions, export_svg};
use obsidian_graph_viz::types::ColorMode;
use crate::wayland_pinch::WaylandPinchListener;
use anyhow::{Result, anyhow};
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Vec2};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct LiveConfig {
    pub filter: FilterConfig,
    pub layout_params: LayoutParams,
    pub show_cluster_bubbles: bool,
    pub show_labels: bool,
    pub color_mode: ColorMode,
    pub export_path: PathBuf,
    pub export_width: f32,
    pub export_height: f32,
    pub initial_remote_refs: Vec<String>,
}

pub fn run_live_window(vault: RawVault, config: LiveConfig) -> Result<()> {
    let title = if config.filter.research_mode {
        "Research Paper Citation Graph — Live Explorer"
    } else {
        "Obsidian Knowledge Graph — Live Demo"
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(title)
            .with_inner_size([1380.0, 860.0])
            .with_min_inner_size([860.0, 560.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Obsidian Knowledge Graph",
        options,
        Box::new(move |cc| {
            configure_dark_theme(&cc.egui_ctx);
            let wayland_pinch = WaylandPinchListener::try_new(cc);
            Ok(Box::new(GraphApp::new(vault, config, wayland_pinch)))
        }),
    )
    .map_err(|e| anyhow!("Failed to open live GUI window: {e}"))
}

fn configure_dark_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = Color32::from_rgb(13, 17, 23);
    visuals.panel_fill = Color32::from_rgb(18, 23, 31);
    visuals.extreme_bg_color = Color32::from_rgb(10, 13, 18);
    visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(24, 30, 41);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(30, 38, 52);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(44, 56, 76);
    visuals.widgets.active.bg_fill = Color32::from_rgb(56, 118, 210);
    ctx.set_visuals(visuals);
}

struct GraphApp {
    base_vault: RawVault,
    vault: RawVault,
    graph: KnowledgeGraph,
    layout: ForceLayout,

    filter: FilterConfig,
    params: LayoutParams,
    show_cluster_bubbles: bool,
    show_labels: bool,
    show_arrows: bool,
    color_mode: ColorMode,

    running: bool,
    organic_motion: bool,
    organic_activity: f32,
    organic_time: f32,
    cam_offset: Vec2,
    cam_zoom: f32,
    needs_fit: bool,
    wayland_pinch: Option<WaylandPinchListener>,

    dragging_node: Option<usize>,
    last_drag_world: Option<[f32; 2]>,
    hovered_node: Option<usize>,
    selected_node: Option<usize>,
    highlighted_cluster: Option<usize>,
    search_query: String,
    researcher_filter: String,
    researcher_direct_only: bool,

    citation_depth: usize,
    applied_depth: usize,
    depth_cache: HashMap<usize, (Vec<ParsedNote>, Vec<(usize, Vec<RawLink>)>)>,
    fetch_job: Option<CitationFetchJob>,
    remote_paper_input: String,
    error_toasts: Vec<String>,

    export_path: PathBuf,
    export_width: f32,
    export_height: f32,
    status_message: Option<String>,
}

impl GraphApp {
    fn new(vault: RawVault, config: LiveConfig, wayland_pinch: Option<WaylandPinchListener>) -> Self {
        let base_vault = vault.clone();
        let graph = vault.build_graph(&config.filter);
        let mut layout = ForceLayout::new(&graph, &config.layout_params);
        // Warm start with a short burst so the initial window opens cleanly structured
        layout.run_iterations(&graph, &config.layout_params, 140);
        layout.energy = 0.6;

        let initial_job = if !config.initial_remote_refs.is_empty() {
            Some(CitationFetchJob::start_remote_papers(
                config.initial_remote_refs,
            ))
        } else {
            None
        };

        Self {
            base_vault,
            vault,
            graph,
            layout,
            filter: config.filter,
            params: config.layout_params,
            show_cluster_bubbles: config.show_cluster_bubbles,
            show_labels: config.show_labels,
            show_arrows: true,
            color_mode: config.color_mode,
            running: true,
            organic_motion: false,
            organic_activity: 1.0,
            organic_time: 0.0,
            cam_offset: Vec2::ZERO,
            cam_zoom: 1.0,
            needs_fit: true,
            wayland_pinch,
            dragging_node: None,
            last_drag_world: None,
            hovered_node: None,
            selected_node: None,
            highlighted_cluster: None,
            search_query: String::new(),
            researcher_filter: String::new(),
            researcher_direct_only: true,
            citation_depth: 1,
            applied_depth: 1,
            depth_cache: HashMap::new(),
            fetch_job: initial_job,
            remote_paper_input: String::new(),
            error_toasts: Vec::new(),
            export_path: config.export_path,
            export_width: config.export_width,
            export_height: config.export_height,
            status_message: None,
        }
    }

    fn trigger_add_remote_paper(&mut self, raw: String) {
        let trimmed = raw.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        if let Some(job) = self.fetch_job.take() {
            job.cancel();
        }
        self.fetch_job = Some(CitationFetchJob::start_remote_papers(vec![trimmed]));
    }

    fn apply_depth_data(&mut self, depth: usize) {
        self.applied_depth = depth;
        if depth <= 1 {
            self.vault = self.base_vault.clone();
            self.rebuild_graph();
            self.status_message = Some("Reset to citation depth 1 (local sources)".to_string());
            return;
        }
        if let Some((fetched_notes, extra_links)) = self.depth_cache.get(&depth) {
            let mut merged = self.base_vault.notes.clone();
            for (base_idx, links) in extra_links {
                if let Some(note) = merged.get_mut(*base_idx) {
                    note.links.extend(links.iter().cloned());
                }
            }
            merged.extend(fetched_notes.iter().cloned());
            let added = fetched_notes.len();
            self.vault = RawVault::new(merged, self.base_vault.root.clone());
            self.rebuild_graph();
            self.needs_fit = true;
            self.status_message = Some(format!(
                "Loaded citation depth {depth} (+{added} web-fetched sources)"
            ));
        }
    }

    fn trigger_citation_depth(&mut self, target_depth: usize) {
        if let Some(job) = self.fetch_job.take() {
            job.cancel();
        }
        if target_depth <= 1 {
            self.apply_depth_data(1);
            return;
        }
        if self.depth_cache.contains_key(&target_depth) {
            self.apply_depth_data(target_depth);
            return;
        }
        self.fetch_job = Some(CitationFetchJob::start(
            self.base_vault.notes.clone(),
            target_depth,
        ));
    }

    fn poll_fetch_job(&mut self) {
        let mut updates: Vec<FetchUpdate> = Vec::new();
        if let Some(job) = &mut self.fetch_job {
            while let Ok(update) = job.rx.try_recv() {
                updates.push(update);
            }
        }
        if updates.is_empty() {
            return;
        }

        let mut graph_dirty = false;
        let mut clear_job = false;

        for upd in updates {
            match upd {
                FetchUpdate::Progress(msg) => {
                    if let Some(job) = &mut self.fetch_job {
                        job.status_text = msg;
                    }
                }
                FetchUpdate::PaperLoaded {
                    note,
                    extra_links,
                    is_remote_base,
                } => {
                    if is_remote_base {
                        let mut merged = self.base_vault.notes.clone();
                        merged.push(note.clone());
                        self.base_vault = RawVault::new(merged, self.base_vault.root.clone());
                        self.depth_cache.clear();
                        self.vault = self.base_vault.clone();
                    } else {
                        let entry = self
                            .depth_cache
                            .entry(self.citation_depth)
                            .or_insert_with(|| (Vec::new(), Vec::new()));
                        entry.0.push(note);
                        entry.1.extend(extra_links);
                        // Rebuild working vault immediately so each paper blooms into the graph one by one!
                        let mut merged = self.base_vault.notes.clone();
                        for (base_idx, links) in &entry.1 {
                            if let Some(bn) = merged.get_mut(*base_idx) {
                                bn.links.extend(links.iter().cloned());
                            }
                        }
                        merged.extend(entry.0.iter().cloned());
                        self.vault = RawVault::new(merged, self.base_vault.root.clone());
                    }
                    graph_dirty = true;
                }
                FetchUpdate::NotFound(err) => {
                    self.error_toasts.push(err);
                }
                FetchUpdate::Done { depth, total_added } => {
                    clear_job = true;
                    if let Some(d) = depth {
                        self.applied_depth = d;
                        self.status_message = Some(format!(
                            "Citation depth {d} complete (+{total_added} papers streamed)"
                        ));
                    } else if total_added > 0 {
                        self.status_message = Some(format!(
                            "Loaded {total_added} remote paper{}",
                            if total_added == 1 { "" } else { "s" }
                        ));
                    }
                }
                FetchUpdate::Error(err) => {
                    clear_job = true;
                    self.citation_depth = self.applied_depth;
                    self.error_toasts.push(err);
                }
            }
        }

        if graph_dirty {
            self.rebuild_graph();
        }
        if clear_job {
            self.fetch_job = None;
        }
    }

    fn rebuild_graph(&mut self) {
        let old_keys: Vec<String> = self.graph.nodes.iter().map(|n| n.key.clone()).collect();
        let selected_key = self
            .selected_node
            .and_then(|id| self.graph.nodes.get(id))
            .map(|n| n.key.clone());

        self.graph = self.vault.build_graph(&self.filter);
        self.layout.sync_with_graph(&self.graph, &old_keys, &self.params);
        self.dragging_node = None;
        self.last_drag_world = None;
        self.hovered_node = None;
        self.highlighted_cluster = None;
        self.selected_node = selected_key.and_then(|key| {
            self.graph
                .nodes
                .iter()
                .position(|n| n.key == key)
        });
    }

    fn fit_to_rect(&mut self, rect: Rect) {
        if self.layout.positions.is_empty() {
            self.cam_offset = Vec2::ZERO;
            self.cam_zoom = 1.0;
            return;
        }
        let (min_b, max_b) = self.layout.bounds(72.0);
        let world_w = (max_b[0] - min_b[0]).max(120.0);
        let world_h = (max_b[1] - min_b[1]).max(120.0);
        let zoom_x = (rect.width() * 0.88) / world_w;
        let zoom_y = (rect.height() * 0.88) / world_h;
        self.cam_zoom = zoom_x.min(zoom_y).clamp(0.12, 3.2);

        let world_cx = (min_b[0] + max_b[0]) * 0.5;
        let world_cy = (min_b[1] + max_b[1]) * 0.5;
        self.cam_offset = Vec2::new(-world_cx * self.cam_zoom, -world_cy * self.cam_zoom);
    }

    fn world_to_screen(&self, rect: Rect, pos: [f32; 2]) -> Pos2 {
        let center = rect.center();
        Pos2::new(
            center.x + pos[0] * self.cam_zoom + self.cam_offset.x,
            center.y + pos[1] * self.cam_zoom + self.cam_offset.y,
        )
    }

    fn screen_to_world(&self, rect: Rect, pos: Pos2) -> [f32; 2] {
        let center = rect.center();
        [
            (pos.x - center.x - self.cam_offset.x) / self.cam_zoom,
            (pos.y - center.y - self.cam_offset.y) / self.cam_zoom,
        ]
    }

    fn zoom_around_point(&mut self, rect: Rect, anchor: Pos2, factor: f32) {
        let factor = factor.clamp(0.65, 1.55);
        let world_before = self.screen_to_world(rect, anchor);
        self.cam_zoom = (self.cam_zoom * factor).clamp(0.06, 6.0);
        let screen_after = self.world_to_screen(rect, world_before);
        self.cam_offset += anchor - screen_after;
    }

    fn open_node_in_default_preview(&mut self, node_id: usize) {
        let Some(node) = self.graph.nodes.get(node_id) else {
            return;
        };

        let target: Option<String> = if let Some(path) = &node.file_path {
            Some(path.to_string_lossy().into_owned())
        } else {
            node.target_url.clone()
        };

        let Some(target_str) = target else {
            self.status_message = Some(format!(
                "Cannot open \"{}\": file not found on disk",
                node.label
            ));
            return;
        };

        match open_with_system_default(&target_str) {
            Ok(()) => {
                self.status_message = Some(format!("Opened \"{}\"", node.label));
            }
            Err(err) => {
                self.status_message = Some(format!("Failed to open \"{}\": {err}", node.label));
            }
        }
    }

    fn render_sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("controls_panel")
            .resizable(true)
            .default_width(310.0)
            .min_width(260.0)
            .max_width(400.0)
            .frame(
                egui::Frame::NONE
                    .fill(Color32::from_rgb(18, 23, 31))
                    .inner_margin(egui::Margin::symmetric(12, 10))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(36, 44, 58))),
            )
            .show(ctx, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                let panel_w = ui.available_width();
                ui.set_max_width(panel_w);

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_max_width(panel_w - 6.0);
                        ui.add_space(2.0);
                        ui.heading(if self.filter.research_mode {
                            "Research Citation Graph"
                        } else {
                            "Obsidian Graph Viz"
                        });
                        let stats_line = if self.filter.research_mode {
                            format!(
                                "{} papers  •  {} common sources  •  {} citations",
                                self.graph.stats.visible_notes,
                                self.graph.stats.visible_citations,
                                self.graph.stats.visible_edges
                            )
                        } else {
                            format!(
                                "{} files scanned  •  {} nodes  •  {} edges",
                                self.graph.stats.scanned_files,
                                self.graph.stats.visible_nodes,
                                self.graph.stats.visible_edges
                            )
                        };
                        ui.label(
                            egui::RichText::new(stats_line)
                                .small()
                                .color(Color32::from_rgb(148, 163, 184)),
                        );

                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label("Search:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.search_query)
                                    .hint_text("title or #tag...")
                                    .desired_width(f32::INFINITY),
                            );
                        });

                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label("Focus:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.researcher_filter)
                                    .hint_text("researcher or paper (direct links)...")
                                    .desired_width((panel_w - 108.0).max(110.0)),
                            );
                            if !self.researcher_filter.is_empty() && ui.small_button("✕").clicked() {
                                self.researcher_filter.clear();
                            }
                        });
                        if !self.researcher_filter.trim().is_empty() {
                            ui.checkbox(
                                &mut self.researcher_direct_only,
                                "Highlight direct links only",
                            );
                        }

                        ui.separator();

                        // Section: Add Remote Paper (URL or DOI) + Citation Depth
                        if self.filter.research_mode {
                            ui.strong("Add Paper (URL or DOI)");
                            ui.add_space(4.0);
                            let mut submit_remote = false;
                            ui.horizontal(|ui| {
                                let resp = ui.add(
                                    egui::TextEdit::singleline(&mut self.remote_paper_input)
                                        .hint_text("10.1145/... or https://arxiv.org/...")
                                        .desired_width((panel_w - 64.0).max(120.0)),
                                );
                                if resp.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                {
                                    submit_remote = true;
                                }
                                if ui.button("Add").clicked() {
                                    submit_remote = true;
                                }
                            });
                            if submit_remote && !self.remote_paper_input.trim().is_empty() {
                                let input = std::mem::take(&mut self.remote_paper_input);
                                self.trigger_add_remote_paper(input);
                            }
                            ui.separator();
                        }

                        // Section: Citation Depth (Web Expansion)
                        ui.strong("Citation Depth (Web Lookup)");
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            let slider_resp = ui.add(
                                egui::Slider::new(&mut self.citation_depth, 1..=4)
                                    .text("Depth"),
                            );
                            if slider_resp.drag_stopped()
                                || (slider_resp.changed() && !slider_resp.dragged())
                            {
                                let d = self.citation_depth;
                                self.trigger_citation_depth(d);
                            }
                            if self.fetch_job.is_some() {
                                if ui.button("Cancel").clicked() {
                                    if let Some(job) = self.fetch_job.take() {
                                        job.cancel();
                                    }
                                    self.citation_depth = self.applied_depth;
                                    self.status_message = Some("Cancelled citation lookup".to_string());
                                }
                            } else if self.citation_depth != self.applied_depth
                                && ui.button("Fetch").clicked()
                            {
                                let d = self.citation_depth;
                                self.trigger_citation_depth(d);
                            }
                        });
                        ui.label(
                            egui::RichText::new(
                                "Depth 1 = local files; 2–4 fetches sources of sources via OpenAlex",
                            )
                            .small()
                            .color(Color32::from_rgb(120, 134, 152)),
                        );

                        ui.separator();

                        // Section: Filters
                        ui.strong("Filters");
                        ui.add_space(4.0);
                        let mut filter_changed = false;
                        filter_changed |= ui
                            .checkbox(&mut self.filter.include_orphans, "Include orphan notes")
                            .changed();
                        filter_changed |= ui
                            .checkbox(&mut self.filter.include_images, "Include pasted images")
                            .changed();
                        filter_changed |= ui
                            .checkbox(&mut self.filter.include_urls, "Include external URLs")
                            .changed();
                        filter_changed |= ui
                            .checkbox(&mut self.filter.include_unresolved, "Include unresolved links")
                            .changed();
                        filter_changed |= ui
                            .checkbox(&mut self.filter.include_pdf_sources, "Include PDF sources")
                            .changed();

                        if self.filter.research_mode {
                            ui.add_space(4.0);
                            let mut min_c = if self.filter.min_shared_citations == 0 {
                                self.graph.stats.effective_min_citations.max(1)
                            } else {
                                self.filter.min_shared_citations
                            };
                            if ui
                                .add(
                                    egui::Slider::new(&mut min_c, 1..=5)
                                        .text("Min citations / source"),
                                )
                                .changed()
                            {
                                self.filter.min_shared_citations = min_c;
                                filter_changed = true;
                            }
                        }

                        if filter_changed {
                            self.rebuild_graph();
                        }

                        if self.graph.stats.hidden_orphans > 0
                            || self.graph.stats.hidden_images > 0
                            || self.graph.stats.hidden_urls > 0
                            || self.graph.stats.hidden_unresolved > 0
                            || self.graph.stats.hidden_pdf_sources > 0
                            || self.graph.stats.hidden_citations > 0
                        {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Hidden: {} orphans, {} imgs, {} URLs, {} unresolved, {} PDF srcs, {} unshared refs",
                                    self.graph.stats.hidden_orphans,
                                    self.graph.stats.hidden_images,
                                    self.graph.stats.hidden_urls,
                                    self.graph.stats.hidden_unresolved,
                                    self.graph.stats.hidden_pdf_sources,
                                    self.graph.stats.hidden_citations
                                ))
                                .small()
                                .color(Color32::from_rgb(130, 142, 160)),
                            );
                        }

                        ui.separator();

                        // Section: Visuals & Knowledge Bubbles
                        ui.strong("Knowledge Bubbles & Display");
                        ui.add_space(4.0);
                        ui.checkbox(
                            &mut self.show_cluster_bubbles,
                            "Cluster background bubbles (#top-tag)",
                        );
                        ui.checkbox(&mut self.show_labels, "Show node labels");
                        ui.checkbox(&mut self.show_arrows, "Show directional arrows");
                        if ui
                            .checkbox(&mut self.organic_motion, "Organic motion (live organisms)")
                            .changed()
                            && self.organic_motion
                        {
                            self.running = true;
                            self.layout.energy = self.layout.energy.max(0.5);
                        }
                        if self.organic_motion {
                            ui.add(
                                egui::Slider::new(&mut self.organic_activity, 0.2..=2.5)
                                    .text("Activity")
                                    .fixed_decimals(2),
                            );
                        }

                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label("Color by:");
                            egui::ComboBox::from_id_salt("color_mode_combo")
                                .selected_text(match self.color_mode {
                                    ColorMode::Cluster => "Cluster & Connections",
                                    ColorMode::Degree => "Connection Count (Degree)",
                                    ColorMode::Kind => "Document / Link Kind",
                                })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut self.color_mode,
                                        ColorMode::Cluster,
                                        "Cluster & Connections",
                                    );
                                    ui.selectable_value(
                                        &mut self.color_mode,
                                        ColorMode::Degree,
                                        "Connection Count (Degree)",
                                    );
                                    ui.selectable_value(
                                        &mut self.color_mode,
                                        ColorMode::Kind,
                                        "Document / Link Kind",
                                    );
                                });
                        });

                        ui.separator();

                        // Section: Physics & Spread
                        ui.strong("Layout & Movement");
                        ui.add_space(4.0);
                        let spread_changed = ui
                            .add(
                                egui::Slider::new(&mut self.params.spread, 0.25..=3.5)
                                    .text("Spread")
                                    .fixed_decimals(2),
                            )
                            .changed();
                        let loose_changed = ui
                            .add(
                                egui::Slider::new(&mut self.params.looseness, 0.4..=3.0)
                                    .text("Looseness")
                                    .fixed_decimals(2),
                            )
                            .changed();
                        let cluster_changed = ui
                            .add(
                                egui::Slider::new(&mut self.params.cluster_strength, 0.0..=2.5)
                                    .text("Cluster pull")
                                    .fixed_decimals(2),
                            )
                            .changed();
                        let gravity_changed = ui
                            .add(
                                egui::Slider::new(&mut self.params.center_gravity, 0.002..=0.06)
                                    .text("Center pull")
                                    .fixed_decimals(3),
                            )
                            .changed();

                        if spread_changed || loose_changed || cluster_changed || gravity_changed {
                            self.layout.energy = self.layout.energy.max(0.8);
                        }

                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            let play_label = if self.running { "Pause" } else { "Resume" };
                            if ui.button(play_label).clicked() {
                                self.running = !self.running;
                                if self.running {
                                    self.layout.energy = self.layout.energy.max(0.5);
                                }
                            }
                            if ui.button("Re-heat").clicked() {
                                self.layout.reheat();
                                self.running = true;
                            }
                            if ui.button("Fit View").clicked() {
                                self.needs_fit = true;
                            }
                            if ui.button("Zoom +").clicked() {
                                self.cam_zoom = (self.cam_zoom * 1.22).clamp(0.06, 6.0);
                            }
                            if ui.button("Zoom -").clicked() {
                                self.cam_zoom = (self.cam_zoom / 1.22).clamp(0.06, 6.0);
                            }
                            if ui.button("Export SVG").clicked() {
                                let opts = ExportOptions {
                                    width: self.export_width,
                                    height: self.export_height,
                                    show_cluster_bubbles: self.show_cluster_bubbles,
                                    show_labels: false,
                                    color_mode: self.color_mode,
                                    spread: self.params.spread,
                                };
                                match export_svg(
                                    &self.export_path,
                                    &self.graph,
                                    &self.layout.positions,
                                    &opts,
                                ) {
                                    Ok(()) => {
                                        self.status_message = Some(format!(
                                            "Exported SVG to {}",
                                            self.export_path.display()
                                        ));
                                    }
                                    Err(err) => {
                                        self.status_message = Some(format!("Export failed: {err}"));
                                    }
                                }
                            }
                            if ui.button("Export CSV").clicked() {
                                let csv_path = self.export_path.with_extension("csv");
                                match export_csv(&csv_path, &self.graph) {
                                    Ok(()) => {
                                        self.status_message = Some(format!(
                                            "Exported CSV to {}",
                                            csv_path.display()
                                        ));
                                    }
                                    Err(err) => {
                                        self.status_message = Some(format!("CSV export failed: {err}"));
                                    }
                                }
                            }
                        });

                        if let Some(msg) = &self.status_message {
                            ui.add_space(4.0);
                            ui.label(
                                egui::RichText::new(msg)
                                    .small()
                                    .color(Color32::from_rgb(106, 212, 134)),
                            );
                        }

                        ui.separator();

                        // Section: Detected Clusters (+ Orphans group if visible)
                        let sidebar_clusters: Vec<_> = self
                            .graph
                            .clusters
                            .iter()
                            .filter(|c| c.is_orphan_cluster || c.member_ids.len() >= 2)
                            .collect();
                        ui.strong(format!(
                            "Knowledge Clusters ({})",
                            self.graph.stats.multi_node_clusters
                        ));
                        ui.add_space(4.0);

                        if sidebar_clusters.is_empty() {
                            ui.label(
                                egui::RichText::new("No multi-node clusters detected.")
                                    .small()
                                    .italics()
                                    .color(Color32::from_rgb(135, 145, 160)),
                            );
                        } else {
                            let mut clicked_cluster: Option<usize> = None;
                            for c in sidebar_clusters {
                                let is_sel = self.highlighted_cluster == Some(c.id);
                                let [r, g, b] = c.color;
                                ui.horizontal(|ui| {
                                    let (swatch_rect, _) =
                                        ui.allocate_exact_size(Vec2::splat(11.0), Sense::hover());
                                    ui.painter().circle_filled(
                                        swatch_rect.center(),
                                        5.0,
                                        Color32::from_rgb(r, g, b),
                                    );
                                    let short_lbl = truncate_sidebar_text(&c.display_label, 26);
                                    let tag_desc = if c.is_orphan_cluster {
                                        format!("{short_lbl} ({} notes)", c.member_ids.len())
                                    } else {
                                        format!("{short_lbl} ({} nodes)", c.member_ids.len())
                                    };
                                    if ui.selectable_label(is_sel, tag_desc).clicked() {
                                        clicked_cluster = Some(c.id);
                                    }
                                });
                            }
                            if let Some(cid) = clicked_cluster {
                                if self.highlighted_cluster == Some(cid) {
                                    self.highlighted_cluster = None;
                                } else {
                                    self.highlighted_cluster = Some(cid);
                                }
                            }
                        }

                        // Section: Selected / Hovered Node Inspector
                        if let Some(nid) = self.hovered_node.or(self.selected_node) {
                            if let Some(node) = self.graph.nodes.get(nid) {
                                ui.separator();
                                ui.strong("Node Inspector");
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(&node.label)
                                        .strong()
                                        .color(Color32::from_rgb(230, 237, 243)),
                                );
                                let kind_str = match node.kind {
                                    NodeKind::Note => {
                                        if self.filter.research_mode {
                                            "Research Paper"
                                        } else {
                                            "Markdown Note"
                                        }
                                    }
                                    NodeKind::UnresolvedNote => "Unresolved Wikilink",
                                    NodeKind::Image => "Pasted Image / Attachment",
                                    NodeKind::Url => "External URL",
                                    NodeKind::Citation => "Common Cited Source",
                                };
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{kind_str}  •  {} in / {} out ({} total)",
                                        node.in_degree, node.out_degree, node.degree
                                    ))
                                    .small()
                                    .color(Color32::from_rgb(156, 168, 185)),
                                );
                                if !node.authors.is_empty() {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "Authors: {}",
                                            node.authors.join(", ")
                                        ))
                                        .small()
                                        .color(Color32::from_rgb(203, 213, 225)),
                                    );
                                }
                                if let Some(rel) = &node.rel_path {
                                    ui.label(
                                        egui::RichText::new(rel)
                                            .small()
                                            .monospace()
                                            .color(Color32::from_rgb(125, 138, 155)),
                                    );
                                }
                                if let Some(cluster) = self.graph.clusters.get(node.cluster_id) {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "Cluster: {}",
                                            if cluster.is_orphan_cluster {
                                                "Orphans".to_string()
                                            } else {
                                                truncate_sidebar_text(&cluster.display_label, 30)
                                            }
                                        ))
                                        .small()
                                        .color(Color32::from_rgb(
                                            cluster.color[0],
                                            cluster.color[1],
                                            cluster.color[2],
                                        )),
                                    );
                                }
                                if !node.tags.is_empty() {
                                    let mut uniq = node.tags.clone();
                                    uniq.sort();
                                    uniq.dedup();
                                    let tag_line = uniq
                                        .iter()
                                        .map(|t| format!("#{t}"))
                                        .collect::<Vec<_>>()
                                        .join("  ");
                                    ui.label(
                                        egui::RichText::new(tag_line)
                                            .small()
                                            .color(Color32::from_rgb(124, 184, 255)),
                                    );
                                }
                                if node.file_path.is_some() || node.target_url.is_some() {
                                    ui.add_space(4.0);
                                    if ui.button("Open in default preview").clicked() {
                                        self.open_node_in_default_preview(nid);
                                    }
                                }
                            }
                        }

                        ui.add_space(10.0);
                        ui.label(
                            egui::RichText::new(
                                "Controls: Double-click node to open • Pinch to zoom • Two-finger swipe / drag canvas to pan • Drag node to pull neighbors",
                            )
                            .small()
                            .color(Color32::from_rgb(108, 120, 136)),
                        );
                    });
            });
    }

    fn render_canvas(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::from_rgb(13, 17, 23)))
            .show(ctx, |ui| {
                let rect = ui.available_rect_before_wrap();
                if self.needs_fit {
                    self.fit_to_rect(rect);
                    self.needs_fit = false;
                }

                let response = ui.allocate_rect(rect, Sense::click_and_drag());
                let painter = ui.painter_at(rect);

                // Subtle background dot grid
                draw_background_grid(&painter, rect, self.cam_offset, self.cam_zoom);

                // Handle macOS-style image zoom & pan:
                // - Trackpad pinch-to-zoom (Wayland zwp_pointer_gestures_v1 + macOS Event::Zoom + Ctrl+scroll) zooms around cursor
                // - Two-finger trackpad scroll (Point units) smoothly pans in X/Y like a zoomed image on macOS
                // - Mouse scroll wheel (Line/Page units) zooms around cursor
                let pointer_pos = ctx.input(|i| i.pointer.hover_pos().or(i.pointer.interact_pos()));
                let pointer_in_canvas = pointer_pos.map(|p| rect.contains(p)).unwrap_or(false);

                let wayland_pinch_delta = self.wayland_pinch.as_mut().map(|p| p.poll());

                if response.hovered() || pointer_in_canvas {
                    let anchor = pointer_pos.unwrap_or_else(|| rect.center());

                    // 1. Native Linux Wayland trackpad two-finger pinch-to-zoom (+ subtle pan)
                    if let Some(pd) = wayland_pinch_delta {
                        if (pd.zoom_factor - 1.0).abs() > 1e-4 {
                            self.zoom_around_point(rect, anchor, pd.zoom_factor);
                        }
                        if pd.pan_delta[0].abs() > 0.05 || pd.pan_delta[1].abs() > 0.05 {
                            self.cam_offset += Vec2::new(pd.pan_delta[0], pd.pan_delta[1]);
                        }
                        if pd.active {
                            ctx.request_repaint();
                        }
                    }

                    // 2. macOS/iOS native pinch (Event::Zoom) and Ctrl/Cmd+scroll via egui's zoom_delta()
                    let pinch_zoom = ctx.input(|i| i.zoom_delta());
                    if (pinch_zoom - 1.0).abs() > 1e-4 {
                        self.zoom_around_point(rect, anchor, pinch_zoom);
                    }

                    // 3. MouseWheel: two-finger touchpad swipe (Point) pans smoothly like macOS Preview;
                    // discrete mouse wheel (Line/Page) zooms smoothly around cursor
                    let (pan_delta, wheel_zoom_lines) = ctx.input(|i| {
                        let mut pan = Vec2::ZERO;
                        let mut zoom_lines = 0.0f32;
                        for ev in &i.events {
                            if let egui::Event::MouseWheel {
                                unit,
                                delta,
                                modifiers,
                            } = ev
                            {
                                if !modifiers.ctrl && !modifiers.command {
                                    match unit {
                                        egui::MouseWheelUnit::Point => {
                                            pan += *delta;
                                        }
                                        egui::MouseWheelUnit::Line => {
                                            zoom_lines += delta.y * 30.0;
                                        }
                                        egui::MouseWheelUnit::Page => {
                                            zoom_lines += delta.y * 120.0;
                                        }
                                    }
                                }
                            }
                        }
                        (pan, zoom_lines)
                    });

                    if pan_delta.length_sq() > 0.01 {
                        self.cam_offset += pan_delta;
                    }
                    if wheel_zoom_lines.abs() > 0.05 {
                        let factor = 1.0035_f32.powf(wheel_zoom_lines);
                        self.zoom_around_point(rect, anchor, factor);
                    }
                }

                // Keyboard +/- zoom (when not typing in search box)
                if !ctx.wants_keyboard_input() {
                    let key_zoom_in = ctx.input(|i| {
                        i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals)
                    });
                    let key_zoom_out = ctx.input(|i| i.key_pressed(egui::Key::Minus));
                    if key_zoom_in {
                        self.zoom_around_point(rect, rect.center(), 1.2);
                    } else if key_zoom_out {
                        self.zoom_around_point(rect, rect.center(), 1.0 / 1.2);
                    } else if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                        self.selected_node = None;
                    }
                }

                // Hit-test hovered node
                if self.dragging_node.is_none() {
                    self.hovered_node = pointer_pos.and_then(|pos| {
                        if !rect.contains(pos) {
                            return None;
                        }
                        self.hit_test_node(rect, pos)
                    });
                }

                // Visual cursor feedback for grabbing/dragging nodes
                if self.dragging_node.is_some() {
                    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                } else if self.hovered_node.is_some() {
                    ctx.set_cursor_icon(egui::CursorIcon::Grab);
                }

                // Grab node IMMEDIATELY on primary press at exact click origin so small nodes never slip
                let primary_pressed = ctx.input(|i| i.pointer.primary_pressed());
                let primary_down = ctx.input(|i| i.pointer.primary_down());
                let press_origin = ctx.input(|i| i.pointer.press_origin());

                if primary_pressed && response.hovered() {
                    if let Some(origin) = press_origin.or(pointer_pos) {
                        if let Some(hit) = self.hit_test_node(rect, origin) {
                            self.dragging_node = Some(hit);
                            self.selected_node = Some(hit);
                            if hit < self.layout.pinned.len() {
                                self.layout.pinned[hit] = true;
                            }
                            self.last_drag_world = self.layout.positions.get(hit).copied();
                            self.layout.energy = 1.0;
                        }
                    }
                }

                // While dragging a node, move it directly & tug connected neighbors live
                if let Some(nid) = self.dragging_node {
                    if primary_down {
                        if let Some(pos) = ctx.input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos())) {
                            let world = self.screen_to_world(rect, pos);
                            if nid < self.layout.positions.len() {
                                let prev = self.last_drag_world.unwrap_or(self.layout.positions[nid]);
                                let delta = [world[0] - prev[0], world[1] - prev[1]];
                                self.layout.positions[nid] = world;
                                self.layout.velocities[nid] = [0.0, 0.0];
                                self.layout.apply_drag_follow(&self.graph, nid, delta);
                                self.last_drag_world = Some(world);
                                self.layout.energy = 1.0;
                            }
                        }
                    } else {
                        if nid < self.layout.pinned.len() {
                            self.layout.pinned[nid] = false;
                        }
                        self.dragging_node = None;
                        self.last_drag_world = None;
                    }
                } else if response.dragged_by(egui::PointerButton::Primary)
                    || response.dragged_by(egui::PointerButton::Middle)
                {
                    self.cam_offset += response.drag_delta();
                }

                if response.double_clicked_by(egui::PointerButton::Primary) {
                    if let Some(pos) = response.interact_pointer_pos().or(pointer_pos) {
                        if let Some(hit) = self.hit_test_node(rect, pos) {
                            if let Some(drag_id) = self.dragging_node.take() {
                                if drag_id < self.layout.pinned.len() {
                                    self.layout.pinned[drag_id] = false;
                                }
                            }
                            self.last_drag_world = None;
                            self.selected_node = Some(hit);
                            self.open_node_in_default_preview(hit);
                        }
                    }
                } else if response.clicked() && self.dragging_node.is_none() {
                    self.selected_node = self.hovered_node;
                }

                // Compute 2-hop ego network when a node is clicked/selected (Hop 0 + Hop 1 + Hop 2)
                let sel_node = self.selected_node;
                let mut sel_hop1: HashSet<usize> = HashSet::new();
                let mut sel_hop2: HashSet<usize> = HashSet::new();
                if let Some(snid) = sel_node {
                    for edge in &self.graph.edges {
                        if edge.source == snid {
                            sel_hop1.insert(edge.target);
                        } else if edge.target == snid {
                            sel_hop1.insert(edge.source);
                        }
                    }
                    for edge in &self.graph.edges {
                        if sel_hop1.contains(&edge.source)
                            && edge.target != snid
                            && !sel_hop1.contains(&edge.target)
                        {
                            sel_hop2.insert(edge.target);
                        }
                        if sel_hop1.contains(&edge.target)
                            && edge.source != snid
                            && !sel_hop1.contains(&edge.source)
                        {
                            sel_hop2.insert(edge.source);
                        }
                    }
                }
                let has_selected_focus = sel_node.is_some();

                // Hover 1-hop spotlight (only when no node is actively click-focused)
                let focus_node = if has_selected_focus { None } else { self.hovered_node };
                let mut spotlight_nodes: HashSet<usize> = HashSet::new();
                if let Some(fnid) = focus_node {
                    spotlight_nodes.insert(fnid);
                    for edge in &self.graph.edges {
                        if edge.source == fnid {
                            spotlight_nodes.insert(edge.target);
                        } else if edge.target == fnid {
                            spotlight_nodes.insert(edge.source);
                        }
                    }
                }

                let query = self.search_query.trim().to_ascii_lowercase();
                let mut search_matches: HashSet<usize> = HashSet::new();
                if !query.is_empty() {
                    let clean_q = query.trim_start_matches('#');
                    for node in &self.graph.nodes {
                        let label_hit = node.label.to_ascii_lowercase().contains(&query);
                        let author_hit = node
                            .authors
                            .iter()
                            .any(|a| a.to_ascii_lowercase().contains(&query));
                        let tag_hit = node
                            .tags
                            .iter()
                            .any(|t| t.to_ascii_lowercase().contains(clean_q));
                        if label_hit || author_hit || tag_hit {
                            search_matches.insert(node.id);
                        }
                    }
                }

                // Researcher / Paper focus filter: highlights matching papers/researchers
                // plus ONLY nodes and edges with direct links to/from them!
                let focus_query = self.researcher_filter.trim().to_ascii_lowercase();
                let mut researcher_matches: HashSet<usize> = HashSet::new();
                let mut researcher_direct_set: HashSet<usize> = HashSet::new();
                if !focus_query.is_empty() {
                    for node in &self.graph.nodes {
                        let label_hit = node.label.to_ascii_lowercase().contains(&focus_query);
                        let author_hit = node
                            .authors
                            .iter()
                            .any(|a| a.to_ascii_lowercase().contains(&focus_query));
                        if label_hit || author_hit {
                            researcher_matches.insert(node.id);
                            researcher_direct_set.insert(node.id);
                        }
                    }
                    if self.researcher_direct_only {
                        for edge in &self.graph.edges {
                            if researcher_matches.contains(&edge.source) {
                                researcher_direct_set.insert(edge.target);
                            }
                            if researcher_matches.contains(&edge.target) {
                                researcher_direct_set.insert(edge.source);
                            }
                        }
                    }
                }
                let researcher_filter_active = !focus_query.is_empty();

                // Layer 1: Cluster Background Bubbles (+ grouped Orphans bubble when visible)
                let bubbles = compute_cluster_bubbles(
                    &self.graph,
                    &self.layout.positions,
                    self.params.spread,
                    self.show_cluster_bubbles,
                );
                for bubble in &bubbles {
                        let [r, g, b] = bubble.color;
                        let is_cluster_focused = self.highlighted_cluster == Some(bubble.cluster_id);
                        let dimmed = self.highlighted_cluster.is_some() && !is_cluster_focused;

                        let fill_alpha = if is_cluster_focused {
                            48
                        } else if dimmed {
                            12
                        } else {
                            28
                        };
                        let stroke_alpha = if is_cluster_focused {
                            215
                        } else if dimmed {
                            45
                        } else {
                            125
                        };

                        let screen_poly: Vec<Pos2> = bubble
                            .polygon
                            .iter()
                            .map(|&p| self.world_to_screen(rect, p))
                            .collect();

                        if screen_poly.len() >= 3 {
                            painter.add(Shape::convex_polygon(
                                screen_poly,
                                Color32::from_rgba_unmultiplied(r, g, b, fill_alpha),
                                Stroke::new(
                                    if is_cluster_focused { 2.2_f32 } else { 1.4_f32 },
                                    Color32::from_rgba_unmultiplied(r, g, b, stroke_alpha),
                                ),
                            ));
                        }

                        // Cluster tag pill at top crown of bubble
                        let lp = self.world_to_screen(rect, bubble.label_pos);
                        let badge_text = format!("{} ({})", bubble.label, bubble.node_count);
                        let font = FontId::proportional((12.0 * self.cam_zoom.clamp(0.85, 1.35)).clamp(10.0, 16.0));
                        let galley = painter.layout_no_wrap(
                            badge_text,
                            font,
                            Color32::from_rgba_unmultiplied(r, g, b, if dimmed { 110 } else { 245 }),
                        );
                        let pill_size = galley.size() + Vec2::new(16.0, 7.0);
                        let pill_rect = Rect::from_center_size(
                            Pos2::new(lp.x, lp.y - pill_size.y * 0.35),
                            pill_size,
                        );
                        painter.rect_filled(
                            pill_rect,
                            CornerRadius::same(11),
                            Color32::from_rgba_unmultiplied(13, 17, 24, if dimmed { 130 } else { 230 }),
                        );
                        painter.rect_stroke(
                            pill_rect,
                            CornerRadius::same(11),
                            Stroke::new(
                                1.2_f32,
                                Color32::from_rgba_unmultiplied(r, g, b, if dimmed { 70 } else { 185 }),
                            ),
                            StrokeKind::Middle,
                        );
                        painter.galley(
                            pill_rect.center() - galley.size() * 0.5,
                            galley,
                            Color32::WHITE,
                        );
                }

                // Layer 2: Edges
                for edge in &self.graph.edges {
                    let src = &self.graph.nodes[edge.source];
                    let dst = &self.graph.nodes[edge.target];
                    let p0 = self.world_to_screen(rect, self.layout.positions[edge.source]);
                    let p1 = self.world_to_screen(rect, self.layout.positions[edge.target]);

                    let [r, g, b] = edge_color(
                        edge,
                        src,
                        dst,
                        &self.graph.clusters,
                        self.graph.max_degree,
                        self.color_mode,
                    );

                    let is_sel_hop1_edge = sel_node
                        .map(|snid| edge.source == snid || edge.target == snid)
                        .unwrap_or(false);
                    let is_sel_hop2_edge = has_selected_focus
                        && !is_sel_hop1_edge
                        && ((sel_hop1.contains(&edge.source)
                            && (sel_hop1.contains(&edge.target) || sel_hop2.contains(&edge.target)))
                            || (sel_hop1.contains(&edge.target)
                                && (sel_hop1.contains(&edge.source) || sel_hop2.contains(&edge.source))));
                    let is_hot = focus_node
                        .map(|fnid| edge.source == fnid || edge.target == fnid)
                        .unwrap_or(false);
                    let is_researcher_direct_edge = !has_selected_focus
                        && researcher_filter_active
                        && (researcher_matches.contains(&edge.source)
                            || researcher_matches.contains(&edge.target));
                    let in_highlighted_cluster = self
                        .highlighted_cluster
                        .map(|cid| src.cluster_id == cid && dst.cluster_id == cid)
                        .unwrap_or(false);

                    let alpha = if has_selected_focus {
                        if is_sel_hop1_edge {
                            235u8
                        } else if is_sel_hop2_edge {
                            135u8
                        } else {
                            14u8
                        }
                    } else if is_hot || is_researcher_direct_edge {
                        225u8
                    } else if focus_node.is_some() || researcher_filter_active {
                        20u8
                    } else if self.highlighted_cluster.is_some() {
                        if in_highlighted_cluster { 170u8 } else { 28u8 }
                    } else if src.cluster_id == dst.cluster_id {
                        115u8
                    } else {
                        78u8
                    };

                    let width = ((1.0 + (edge.weight - 1.0).max(0.0) * 0.35 + if edge.bidirectional { 0.5 } else { 0.0 })
                        * self.cam_zoom.clamp(0.7, 1.5))
                        .min(3.5)
                        * if is_sel_hop1_edge || is_hot || is_researcher_direct_edge { 1.45 } else { 1.0 };

                    let col = Color32::from_rgba_unmultiplied(r, g, b, alpha);
                    if matches!(edge.kind, EdgeKind::ImageEmbed | EdgeKind::ExternalUrl) {
                        draw_dashed_line(&painter, p0, p1, Stroke::new(width, col), 5.0, 4.0);
                    } else {
                        painter.line_segment([p0, p1], Stroke::new(width, col));
                    }

                    if self.show_arrows && !edge.bidirectional {
                        let d = p1 - p0;
                        let len = d.length();
                        let dst_rad =
                            node_radius(dst, self.graph.max_in_degree) * self.cam_zoom.clamp(0.55, 2.2);
                        if len > dst_rad + 14.0 {
                            let dir = d / len;
                            let perp = Vec2::new(-dir.y, dir.x);
                            let tip = p1 - dir * (dst_rad + 3.0);
                            let arrow_len = (7.0 * self.cam_zoom.clamp(0.65, 1.4)).clamp(4.5, 11.0);
                            let arrow_w = arrow_len * 0.48;
                            let base = tip - dir * arrow_len;
                            painter.add(Shape::convex_polygon(
                                vec![tip, base + perp * arrow_w, base - perp * arrow_w],
                                Color32::from_rgba_unmultiplied(r, g, b, alpha.saturating_add(30)),
                                Stroke::NONE,
                            ));
                        }
                    }
                }

                // Layer 3: Nodes
                for (i, node) in self.graph.nodes.iter().enumerate() {
                    let center = self.world_to_screen(rect, self.layout.positions[i]);
                    let rad = node_radius(node, self.graph.max_in_degree) * self.cam_zoom.clamp(0.55, 2.2);
                    let [r, g, b] = node_color(
                        node,
                        &self.graph.clusters,
                        self.graph.max_degree,
                        self.color_mode,
                    );

                    let is_hovered = self.hovered_node == Some(i);
                    let is_selected = self.selected_node == Some(i);
                    let is_hop1 = has_selected_focus && sel_hop1.contains(&i);
                    let is_hop2 = has_selected_focus && sel_hop2.contains(&i);
                    let is_search_hit = search_matches.contains(&i);
                    let is_researcher_hit = researcher_matches.contains(&i);
                    let is_researcher_direct = researcher_direct_set.contains(&i);

                    let (dimmed, alpha) = if has_selected_focus {
                        if is_selected || is_hop1 {
                            (false, 255u8)
                        } else if is_hop2 {
                            (false, 200u8)
                        } else {
                            (true, 32u8)
                        }
                    } else if focus_node.is_some() {
                        let d = !spotlight_nodes.contains(&i);
                        (d, if d { 42u8 } else { 255u8 })
                    } else if researcher_filter_active {
                        let d = if self.researcher_direct_only {
                            !is_researcher_direct
                        } else {
                            !is_researcher_hit
                        };
                        (d, if d { 42u8 } else { 255u8 })
                    } else if let Some(cid) = self.highlighted_cluster {
                        let d = node.cluster_id != cid;
                        (d, if d { 42u8 } else { 255u8 })
                    } else if !query.is_empty() {
                        let d = !is_search_hit;
                        (d, if d { 42u8 } else { 255u8 })
                    } else {
                        (false, 255u8)
                    };

                    let fill = Color32::from_rgba_unmultiplied(r, g, b, alpha);

                    // Highlight glow ring for selected, hop-1, hubs, hovered, search hits, or researcher focus
                    if is_selected {
                        painter.circle_stroke(center, rad + 5.5, Stroke::new(2.2_f32, Color32::WHITE));
                        painter.circle_stroke(
                            center,
                            rad + 9.5,
                            Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(r, g, b, 120)),
                        );
                    } else if is_hovered || is_search_hit || is_researcher_hit {
                        let ring_col = if is_search_hit || is_researcher_hit {
                            Color32::from_rgb(255, 212, 82)
                        } else {
                            Color32::from_rgba_unmultiplied(255, 255, 255, 220)
                        };
                        painter.circle_stroke(center, rad + 4.5, Stroke::new(2.0_f32, ring_col));
                    } else if is_hop1 {
                        painter.circle_stroke(
                            center,
                            rad + 3.2,
                            Stroke::new(1.4_f32, Color32::from_rgba_unmultiplied(r, g, b, 165)),
                        );
                    } else if !dimmed && !has_selected_focus && node.in_degree >= 2 && node.in_degree * 2 >= self.graph.max_in_degree {
                        painter.circle_stroke(
                            center,
                            rad + 3.0,
                            Stroke::new(1.3_f32, Color32::from_rgba_unmultiplied(r, g, b, 95)),
                        );
                    }

                    let border = Stroke::new(1.3_f32, Color32::from_rgba_unmultiplied(13, 17, 23, alpha));
                    match node.kind {
                        NodeKind::Note => {
                            painter.circle_filled(center, rad, fill);
                            painter.circle_stroke(center, rad, border);
                        }
                        NodeKind::UnresolvedNote => {
                            painter.circle_filled(
                                center,
                                rad,
                                Color32::from_rgba_unmultiplied(20, 25, 35, alpha),
                            );
                            painter.circle_stroke(center, rad, Stroke::new(1.6_f32, fill));
                        }
                        NodeKind::Image => {
                            let half = Vec2::splat(rad * 0.95);
                            let nrect = Rect::from_center_size(center, half * 2.0);
                            painter.rect_filled(nrect, CornerRadius::same(3), fill);
                            painter.rect_stroke(nrect, CornerRadius::same(3), border, StrokeKind::Middle);
                        }
                        NodeKind::Url => {
                            let d = rad * 1.22;
                            let diamond = vec![
                                Pos2::new(center.x, center.y - d),
                                Pos2::new(center.x + d, center.y),
                                Pos2::new(center.x, center.y + d),
                                Pos2::new(center.x - d, center.y),
                            ];
                            painter.add(Shape::convex_polygon(diamond, fill, border));
                        }
                        NodeKind::Citation => {
                            let hex = hexagon_pos2(center, rad * 1.15);
                            painter.add(Shape::convex_polygon(hex, fill, border));
                        }
                    }

                    // Layer 4: Node Labels (when a node is click-focused, show ONLY focused + 1-hop + 2-hop labels)
                    let show_this_label = if has_selected_focus {
                        is_selected || is_hop1 || is_hop2 || is_hovered
                    } else {
                        let force_label = is_hovered
                            || is_search_hit
                            || is_researcher_hit
                            || (researcher_filter_active && is_researcher_direct)
                            || (focus_node.is_some() && spotlight_nodes.contains(&i));
                        force_label
                            || (self.show_labels
                                && !dimmed
                                && (self.cam_zoom >= 0.45
                                    || node.in_degree * 2 >= self.graph.max_in_degree))
                    };

                    if show_this_label {
                        let font_size = if is_hovered || is_selected {
                            13.0
                        } else {
                            (10.5 * self.cam_zoom.clamp(0.85, 1.35)).clamp(9.5, 14.0)
                        };
                        let text_col = if is_search_hit {
                            Color32::from_rgb(255, 224, 115)
                        } else {
                            match node.kind {
                                NodeKind::Note => Color32::from_rgb(230, 237, 243),
                                NodeKind::UnresolvedNote => Color32::from_rgb(166, 174, 186),
                                NodeKind::Image => Color32::from_rgb(242, 185, 232),
                                NodeKind::Url => Color32::from_rgb(154, 228, 222),
                                NodeKind::Citation => Color32::from_rgb(248, 214, 134),
                            }
                        };
                        let label_pos = Pos2::new(center.x, center.y + rad + 8.0);
                        // Subtle dark backdrop pill for crisp legibility
                        let galley = painter.layout_no_wrap(
                            node.label.clone(),
                            FontId::proportional(font_size),
                            text_col,
                        );
                        let bg_rect = Rect::from_center_size(
                            Pos2::new(label_pos.x, label_pos.y + galley.size().y * 0.4),
                            galley.size() + Vec2::new(6.0, 2.0),
                        );
                        painter.rect_filled(
                            bg_rect,
                            CornerRadius::same(3),
                            Color32::from_rgba_unmultiplied(13, 17, 23, 175),
                        );
                        painter.text(
                            Pos2::new(label_pos.x, label_pos.y + galley.size().y * 0.4),
                            Align2::CENTER_CENTER,
                            &node.label,
                            FontId::proportional(font_size),
                            text_col,
                        );
                    }
                }

                // Floating hover tooltip
                if let Some(hid) = self.hovered_node {
                    if let Some(node) = self.graph.nodes.get(hid) {
                        if let Some(pos) = pointer_pos {
                            draw_hover_tooltip(&painter, rect, pos, node, &self.graph);
                        }
                    }
                }

                // Centered animated spinning loader while fetching citation depth over the web
                if let Some(job) = &self.fetch_job {
                    let t = ctx.input(|i| i.time) as f32;
                    draw_center_spinner_overlay(&painter, rect, t, &job.status_text);
                }

                // Bottom-left mini legend overlay on canvas
                draw_canvas_legend(&painter, rect, self.filter.research_mode);
            });
    }

    fn hit_test_node(&self, rect: Rect, pointer: Pos2) -> Option<usize> {
        let mut best: Option<(usize, f32)> = None;
        for (i, node) in self.graph.nodes.iter().enumerate() {
            let screen = self.world_to_screen(rect, self.layout.positions[i]);
            let rad = (node_radius(node, self.graph.max_in_degree) * self.cam_zoom.clamp(0.55, 2.2))
                .max(11.0)
                + 6.0;
            let dist = screen.distance(pointer);
            if dist <= rad {
                if best.map(|(_, bd)| dist < bd).unwrap_or(true) {
                    best = Some((i, dist));
                }
            }
        }
        best.map(|(id, _)| id)
    }
}

impl eframe::App for GraphApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_fetch_job();

        let mut animate = self.fetch_job.is_some();

        if self.organic_motion {
            let dt = ctx.input(|i| i.stable_dt).clamp(0.001, 0.05);
            self.organic_time += dt;
            self.layout.apply_organic_motion(
                &self.graph,
                self.organic_time,
                self.organic_activity,
                self.params.spread,
            );
            self.layout.step(&self.graph, &self.params, 0.45);
            animate = true;
        }

        if self.dragging_node.is_some() {
            // Run responsive substeps while dragging a node so connected neighbors follow smoothly
            self.layout.step(&self.graph, &self.params, 0.55);
            self.layout.step(&self.graph, &self.params, 0.55);
            animate = true;
        } else if !self.organic_motion && self.running && self.layout.energy > 0.02 {
            self.layout.step(&self.graph, &self.params, 0.55);
            animate = true;
        }

        if animate {
            ctx.request_repaint();
        } else if self.wayland_pinch.is_some() {
            // Keep polling our Wayland pinch queue responsively even when physics has settled
            ctx.request_repaint_after(Duration::from_millis(16));
        }

        self.render_sidebar(ctx);
        self.render_canvas(ctx);
        self.render_error_toasts(ctx);
    }
}

impl GraphApp {
    fn render_error_toasts(&mut self, ctx: &egui::Context) {
        if self.error_toasts.is_empty() {
            return;
        }

        let mut dismiss_idx: Option<usize> = None;
        let mut dismiss_all = false;

        egui::Area::new(egui::Id::new("error_toasts_area"))
            .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-16.0, -16.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Max), |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;

                    if self.error_toasts.len() > 1 {
                        if ui
                            .small_button(
                                egui::RichText::new("Dismiss all")
                                    .color(Color32::from_rgb(248, 165, 165)),
                            )
                            .clicked()
                        {
                            dismiss_all = true;
                        }
                    }

                    for (idx, msg) in self.error_toasts.iter().enumerate() {
                        egui::Frame::NONE
                            .fill(Color32::from_rgba_unmultiplied(38, 18, 22, 242))
                            .stroke(Stroke::new(
                                1.2_f32,
                                Color32::from_rgba_unmultiplied(235, 95, 105, 200),
                            ))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.set_max_width(340.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new("!")
                                            .strong()
                                            .color(Color32::from_rgb(248, 113, 113)),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(msg)
                                                .small()
                                                .color(Color32::from_rgb(252, 220, 222)),
                                        )
                                        .wrap(),
                                    );
                                    if ui
                                        .small_button(
                                            egui::RichText::new("✕")
                                                .color(Color32::from_rgb(248, 165, 165)),
                                        )
                                        .on_hover_text("Dismiss")
                                        .clicked()
                                    {
                                        dismiss_idx = Some(idx);
                                    }
                                });
                            });
                    }
                });
            });

        if dismiss_all {
            self.error_toasts.clear();
        } else if let Some(idx) = dismiss_idx {
            if idx < self.error_toasts.len() {
                self.error_toasts.remove(idx);
            }
        }
    }
}

fn draw_background_grid(painter: &egui::Painter, rect: Rect, offset: Vec2, zoom: f32) {
    let step = (44.0 * zoom).clamp(18.0, 96.0);
    let ox = (rect.center().x + offset.x).rem_euclid(step);
    let oy = (rect.center().y + offset.y).rem_euclid(step);
    let dot_col = Color32::from_rgba_unmultiplied(255, 255, 255, 14);

    let mut x = rect.left() + ox;
    while x <= rect.right() {
        let mut y = rect.top() + oy;
        while y <= rect.bottom() {
            painter.circle_filled(Pos2::new(x, y), 1.1, dot_col);
            y += step;
        }
        x += step;
    }
}

fn draw_dashed_line(
    painter: &egui::Painter,
    p0: Pos2,
    p1: Pos2,
    stroke: Stroke,
    dash: f32,
    gap: f32,
) {
    let delta = p1 - p0;
    let total = delta.length();
    if total < 1.0 {
        return;
    }
    let dir = delta / total;
    let mut t = 0.0f32;
    let stride = dash + gap;
    while t < total {
        let a = p0 + dir * t;
        let b = p0 + dir * (t + dash).min(total);
        painter.line_segment([a, b], stroke);
        t += stride;
    }
}

fn draw_hover_tooltip(
    painter: &egui::Painter,
    canvas_rect: Rect,
    pointer: Pos2,
    node: &crate::graph::GraphNode,
    graph: &KnowledgeGraph,
) {
    let cluster_text = graph
        .clusters
        .get(node.cluster_id)
        .map(|c| {
            if c.is_orphan_cluster {
                "Orphan".to_string()
            } else {
                c.display_label.clone()
            }
        })
        .unwrap_or_default();

    let mut lines = vec![
        node.label.clone(),
        format!(
            "{} in / {} out ({} total)  •  {}",
            node.in_degree, node.out_degree, node.degree, cluster_text
        ),
    ];
    if !node.authors.is_empty() {
        let auth_preview: Vec<&str> = node.authors.iter().take(4).map(|s| s.as_str()).collect();
        lines.push(format!("Authors: {}", auth_preview.join(", ")));
    }
    if !node.tags.is_empty() {
        let mut uniq = node.tags.clone();
        uniq.sort();
        uniq.dedup();
        let tags_str = uniq
            .iter()
            .take(5)
            .map(|t| format!("#{t}"))
            .collect::<Vec<_>>()
            .join(" ");
        lines.push(tags_str);
    }

    let text = lines.join("\n");
    let galley = painter.layout_no_wrap(text, FontId::proportional(11.5), Color32::from_rgb(230, 237, 243));
    let box_size = galley.size() + Vec2::new(16.0, 12.0);
    let mut top_left = pointer + Vec2::new(16.0, 14.0);
    if top_left.x + box_size.x > canvas_rect.right() - 10.0 {
        top_left.x = pointer.x - box_size.x - 12.0;
    }
    if top_left.y + box_size.y > canvas_rect.bottom() - 10.0 {
        top_left.y = pointer.y - box_size.y - 12.0;
    }
    let tip_rect = Rect::from_min_size(top_left, box_size);
    painter.rect_filled(
        tip_rect,
        CornerRadius::same(6),
        Color32::from_rgba_unmultiplied(18, 24, 34, 240),
    );
    painter.rect_stroke(
        tip_rect,
        CornerRadius::same(6),
        Stroke::new(1.0_f32, Color32::from_rgb(65, 82, 108)),
        StrokeKind::Middle,
    );
    painter.galley(top_left + Vec2::new(8.0, 6.0), galley, Color32::WHITE);
}

fn hexagon_pos2(center: Pos2, r: f32) -> Vec<Pos2> {
    (0..6)
        .map(|i| {
            let angle = (i as f32) * std::f32::consts::FRAC_PI_3 - std::f32::consts::FRAC_PI_6;
            Pos2::new(center.x + angle.cos() * r, center.y + angle.sin() * r)
        })
        .collect()
}

fn draw_canvas_legend(painter: &egui::Painter, rect: Rect, research_mode: bool) {
    let width = if research_mode { 355.0 } else { 288.0 };
    let legend_rect = Rect::from_min_size(
        Pos2::new(rect.left() + 14.0, rect.bottom() - 36.0),
        Vec2::new(width, 24.0),
    );
    painter.rect_filled(
        legend_rect,
        CornerRadius::same(6),
        Color32::from_rgba_unmultiplied(15, 20, 28, 205),
    );
    painter.rect_stroke(
        legend_rect,
        CornerRadius::same(6),
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(64, 78, 98, 120)),
        StrokeKind::Middle,
    );

    let y = legend_rect.center().y;
    let font = FontId::proportional(11.0);
    let txt_col = Color32::from_rgb(168, 180, 196);

    // Note / Paper
    let x0 = legend_rect.left() + 14.0;
    painter.circle_filled(Pos2::new(x0, y), 4.5, Color32::from_rgb(88, 166, 255));
    painter.text(
        Pos2::new(x0 + 9.0, y),
        Align2::LEFT_CENTER,
        if research_mode { "Paper" } else { "Note" },
        font.clone(),
        txt_col,
    );

    if research_mode {
        let x1 = x0 + 60.0;
        painter.add(Shape::convex_polygon(
            hexagon_pos2(Pos2::new(x1, y), 5.0),
            Color32::from_rgb(245, 194, 86),
            Stroke::NONE,
        ));
        painter.text(
            Pos2::new(x1 + 9.0, y),
            Align2::LEFT_CENTER,
            "Common Source",
            font.clone(),
            txt_col,
        );

        let x2 = x1 + 114.0;
        painter.circle_stroke(
            Pos2::new(x2, y),
            4.5,
            Stroke::new(1.4_f32, Color32::from_rgb(156, 163, 175)),
        );
        painter.text(
            Pos2::new(x2 + 9.0, y),
            Align2::LEFT_CENTER,
            "Unresolved",
            font.clone(),
            txt_col,
        );

        let x3 = x2 + 82.0;
        let d = 5.0;
        painter.add(Shape::convex_polygon(
            vec![
                Pos2::new(x3, y - d),
                Pos2::new(x3 + d, y),
                Pos2::new(x3, y + d),
                Pos2::new(x3 - d, y),
            ],
            Color32::from_rgb(78, 205, 196),
            Stroke::NONE,
        ));
        painter.text(Pos2::new(x3 + 9.0, y), Align2::LEFT_CENTER, "URL", font, txt_col);
        return;
    }

    // Unresolved
    let x1 = x0 + 54.0;
    painter.circle_stroke(Pos2::new(x1, y), 4.5, Stroke::new(1.4_f32, Color32::from_rgb(156, 163, 175)));
    painter.text(Pos2::new(x1 + 9.0, y), Align2::LEFT_CENTER, "Unresolved", font.clone(), txt_col);

    // Image
    let x2 = x1 + 84.0;
    painter.rect_filled(
        Rect::from_center_size(Pos2::new(x2, y), Vec2::splat(8.5)),
        CornerRadius::same(2),
        Color32::from_rgb(228, 132, 212),
    );
    painter.text(Pos2::new(x2 + 9.0, y), Align2::LEFT_CENTER, "Image", font.clone(), txt_col);

    // URL
    let x3 = x2 + 56.0;
    let d = 5.0;
    painter.add(Shape::convex_polygon(
        vec![
            Pos2::new(x3, y - d),
            Pos2::new(x3 + d, y),
            Pos2::new(x3, y + d),
            Pos2::new(x3 - d, y),
        ],
        Color32::from_rgb(78, 205, 196),
        Stroke::NONE,
    ));
    painter.text(Pos2::new(x3 + 9.0, y), Align2::LEFT_CENTER, "URL", font, txt_col);
}

fn truncate_sidebar_text(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn draw_center_spinner_overlay(painter: &egui::Painter, rect: Rect, time_secs: f32, status: &str) {
    let center = rect.center();
    let galley = painter.layout_no_wrap(
        status.to_string(),
        FontId::proportional(13.0),
        Color32::from_rgb(230, 237, 243),
    );
    let card_w = (galley.size().x + 48.0).clamp(240.0, (rect.width() - 40.0).max(240.0));
    let card_h = 104.0;
    let card_rect = Rect::from_center_size(center, Vec2::new(card_w, card_h));

    painter.rect_filled(
        card_rect,
        CornerRadius::same(12),
        Color32::from_rgba_unmultiplied(15, 20, 29, 238),
    );
    painter.rect_stroke(
        card_rect,
        CornerRadius::same(12),
        Stroke::new(1.3_f32, Color32::from_rgba_unmultiplied(88, 166, 255, 165)),
        StrokeKind::Middle,
    );

    // Smooth turning spinner ring of glowing segments centered in the card
    let spin_center = Pos2::new(center.x, center.y - 16.0);
    let ring_r = 18.0f32;
    let segments = 12usize;
    let base_angle = time_secs * 4.2;

    for s in 0..segments {
        let frac = s as f32 / segments as f32;
        let angle = base_angle - frac * std::f32::consts::TAU;
        let dot_pos = Pos2::new(
            spin_center.x + angle.cos() * ring_r,
            spin_center.y + angle.sin() * ring_r,
        );
        let alpha = ((1.0 - frac).powf(1.6) * 245.0).clamp(24.0, 255.0) as u8;
        let dot_r = 1.6 + (1.0 - frac) * 2.2;
        painter.circle_filled(
            dot_pos,
            dot_r,
            Color32::from_rgba_unmultiplied(88, 166, 255, alpha),
        );
    }

    painter.galley(
        Pos2::new(center.x - galley.size().x * 0.5, center.y + 18.0),
        galley,
        Color32::WHITE,
    );
}

fn open_with_system_default(target: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(target);
        c
    };

    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", "", target]);
        c
    };

    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(target);
        c
    };

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}
