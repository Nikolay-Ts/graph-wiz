mod citation_fetcher;
mod cli;
mod gui;
mod progress;
mod wayland_pinch;

use anyhow::Result;
use clap::Parser;
use cli::Cli;
use obsidian_graph_viz::{bib_export, csv_export, graph, layout, parser, research, state_io, svg_export};
use graph::{FilterConfig, RawVault};
use layout::{ForceLayout, LayoutParams};
use parser::ParsedNote;
use progress::TerminalProgress;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use svg_export::ExportOptions;

fn short_name(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| path.display().to_string())
}

/// Parses input files concurrently using a fixed-size stdlib worker thread pool,
/// streaming completions back to the main thread for live progress updates while
/// preserving exact deterministic input ordering.
fn parse_files_in_pool<F>(
    files: &[PathBuf],
    root: &Path,
    progress: &mut TerminalProgress,
    parse_one: F,
) -> Vec<ParsedNote>
where
    F: Fn(&Path, &Path) -> Result<Vec<ParsedNote>> + Sync,
{
    let total = files.len();
    if total == 0 {
        return Vec::new();
    }

    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 16)
        .min(total);

    if worker_count <= 1 || total <= 2 {
        let mut out = Vec::with_capacity(total);
        for (idx, file) in files.iter().enumerate() {
            let frac = 0.04 + 0.26 * ((idx + 1) as f32 / total as f32);
            progress.update(
                "parse",
                &format!("Parsing ({}/{total}): {}", idx + 1, short_name(file)),
                frac,
            );
            match parse_one(file, root) {
                Ok(mut entries) => out.append(&mut entries),
                Err(err) => progress.warn(&format!("{err:#}")),
            }
        }
        return out;
    }

    // Schedule largest / PDF files first (Longest-Processing-Time-First) so big PDFs
    // start immediately at t=0 across workers instead of stalling at the end of the queue.
    let weights: Vec<u64> = files
        .iter()
        .map(|p| {
            let bytes = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            let is_pdf = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("pdf"))
                .unwrap_or(false);
            let base = bytes.max(4096);
            if is_pdf { base.saturating_mul(8) } else { base }
        })
        .collect();
    let total_weight: u64 = weights.iter().sum::<u64>().max(1);

    let mut work_order: Vec<usize> = (0..total).collect();
    work_order.sort_by(|&a, &b| weights[b].cmp(&weights[a]).then_with(|| a.cmp(&b)));

    let next_pos = AtomicUsize::new(0);
    let (tx, rx) = mpsc::channel::<(usize, String, Result<Vec<ParsedNote>>)>();
    let mut ordered_results: Vec<Option<Vec<ParsedNote>>> = vec![None; total];

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let tx = tx.clone();
            let next_pos = &next_pos;
            let work_order = &work_order;
            let parse_one = &parse_one;
            scope.spawn(move || {
                loop {
                    let pos = next_pos.fetch_add(1, Ordering::Relaxed);
                    if pos >= total {
                        break;
                    }
                    let idx = work_order[pos];
                    let file = &files[idx];
                    let name = short_name(file);
                    let res = parse_one(file, root);
                    if tx.send((idx, name, res)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);

        let mut completed = 0usize;
        let mut completed_weight = 0u64;
        for (idx, name, res) in rx {
            completed += 1;
            completed_weight += weights[idx];
            let frac = 0.04 + 0.26 * (completed_weight as f32 / total_weight as f32);
            progress.update(
                "parse",
                &format!("Parsing [{worker_count}t] ({completed}/{total}): {name}"),
                frac,
            );
            match res {
                Ok(entries) => ordered_results[idx] = Some(entries),
                Err(err) => progress.warn(&format!("{err:#}")),
            }
        }
    });

    let mut parsed = Vec::with_capacity(total);
    for slot in ordered_results.into_iter().flatten() {
        parsed.extend(slot);
    }
    parsed
}

fn main() -> Result<()> {
    let mut args = Cli::parse();

    // Disambiguate `--bib <INPUT_DIR_OR_FILE>` where clap greedily consumed an input path
    // (e.g. `graph-viz --bib /path/to/pdfs/` or `graph-viz --bib notes.md`) as the optional
    // BIB_PATH value instead of defaulting to `references.bib`.
    if let Some(ref bib_val) = args.bib {
        let is_non_bib_existing_file = bib_val.is_file()
            && !bib_val
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("bib"))
                .unwrap_or(false);
        let looks_like_remote = research::is_remote_paper_ref(&bib_val.to_string_lossy());
        if bib_val.is_dir() || is_non_bib_existing_file || looks_like_remote {
            let stolen_input = args.bib.replace(PathBuf::from("references.bib")).unwrap();
            args.inputs.insert(0, stolen_input);
        }
    }

    let mut progress = TerminalProgress::new();
    progress.update("scan", "Scanning input files", 0.02);

    let wants_bib = args.bib.is_some()
        || args.export_state.is_some()
        || args
            .output
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("bib"))
            .unwrap_or(false);

    let has_pdf_or_bib_input = args.inputs.iter().chain(args.dirs.iter()).any(|p| {
        if p.is_file() {
            p.extension()
                .and_then(|e| e.to_str())
                .map(|e| matches!(e.to_ascii_lowercase().as_str(), "pdf" | "bib"))
                .unwrap_or(false)
        } else {
            false
        }
    });

    let mut effective_research = args.research || has_pdf_or_bib_input;

    let (mut parsed_notes, remote_refs, root) = if effective_research {
        let (files, remote_refs, root) =
            research::collect_research_inputs(&args.inputs, &args.dirs, &args.paper_urls)?;
        let papers = parse_files_in_pool(&files, &root, &mut progress, research::parse_research_file);
        (papers, remote_refs, root)
    } else {
        match parser::collect_markdown_files(&args.inputs, &args.dirs) {
            Ok((files, root)) => {
                let notes = parse_files_in_pool(&files, &root, &mut progress, |file, root| {
                    let note = if wants_bib {
                        research::parse_research_markdown(file, root)?
                    } else {
                        parser::parse_markdown_document(file, root)?
                    };
                    Ok(vec![note])
                });
                (notes, Vec::new(), root)
            }
            Err(md_err) => {
                // If no Markdown files were found (e.g. a folder full of PDFs passed to `--bib`),
                // automatically fall back to research/PDF ingestion!
                if let Ok((files, remote_refs, root)) =
                    research::collect_research_inputs(&args.inputs, &args.dirs, &args.paper_urls)
                {
                    effective_research = true;
                    let papers = parse_files_in_pool(
                        &files,
                        &root,
                        &mut progress,
                        research::parse_research_file,
                    );
                    (papers, remote_refs, root)
                } else {
                    return Err(md_err);
                }
            }
        }
    };

    let filter = FilterConfig {
        include_orphans: !args.no_orphans,
        include_images: args.include_images && !args.no_images,
        include_urls: !args.no_urls,
        include_unresolved: !args.no_unresolved,
        include_pdf_sources: !args.no_pdf_source,
        research_mode: effective_research,
        min_shared_citations: args.min_citations,
        max_sources_per_paper: args.max_sources,
    };
    let layout_params = LayoutParams {
        spread: args.spread.clamp(0.15, 6.0),
        cluster_strength: args.cluster_strength.clamp(0.0, 3.0),
        ..Default::default()
    };

    if args.live {
        let vault = RawVault::new(parsed_notes, root);
        progress.update("cluster", "Building live graph & clusters", 0.40);
        let graph = vault.build_graph(&filter);
        let mut layout = ForceLayout::new(&graph, &layout_params);
        let warm_iters = 140usize;
        for step_i in 0..warm_iters {
            layout.step(&graph, &layout_params, 1.0);
            if step_i % 4 == 0 || step_i + 1 == warm_iters {
                let frac = 0.45 + 0.48 * ((step_i + 1) as f32 / warm_iters as f32);
                progress.update(
                    "layout",
                    &format!("Preparing live graph ({}/{warm_iters})", step_i + 1),
                    frac,
                );
            }
        }
        layout.recenter();
        layout.energy = 0.6;

        let mode_label = if filter.research_mode {
            "research live"
        } else {
            "live graph"
        };
        progress.finish(&format!(
            "Ready: {mode_label} ({}n, {}e)",
            graph.stats.visible_nodes, graph.stats.visible_edges
        ));

        let initial_state = gui::LiveConfig {
            filter,
            layout_params,
            show_cluster_bubbles: args.cluster_bubbles,
            show_labels: true,
            color_mode: args.color_mode,
            export_path: args.output,
            export_width: args.width,
            export_height: args.height,
            initial_remote_refs: remote_refs,
        };
        gui::run_live_window(vault, graph, layout, initial_state)?;
        return Ok(());
    }

    if !remote_refs.is_empty() {
        progress.update(
            "remote",
            &format!("Fetching {} remote paper(s)", remote_refs.len()),
            0.34,
        );
        let (fetched, not_found) = citation_fetcher::fetch_remote_papers_blocking(&remote_refs);
        for err in &not_found {
            progress.warn(err);
        }
        parsed_notes.extend(fetched);
    }

    let vault = RawVault::new(parsed_notes, root);

    progress.update("cluster", "Building graph & Louvain clusters", 0.38);
    let graph = vault.build_graph(&filter);

    // If --bib was passed, export all referenced sources (with min_shared_citations = 1 so no
    // referenced source is silently dropped) to the requested .bib file.
    if let Some(ref bib_path) = args.bib {
        let mut bib_filter = filter.clone();
        bib_filter.min_shared_citations = 1;
        bib_filter.max_sources_per_paper = 0;
        let bib_graph = vault.build_graph(&bib_filter);
        let mut entries = bib_export::collect_bib_entries(&bib_graph);
        let mut enriched = 0usize;
        if !args.offline {
            progress.update("enrich", "Enriching citations online", 0.65);
            enriched = citation_fetcher::enrich_bib_entries_online(&mut entries);
        }
        progress.update(
            "bib",
            &format!("Writing BibTeX -> {}", short_name(bib_path)),
            0.90,
        );
        let count = bib_export::export_bibtex_entries(bib_path, &entries, args.local_too)?;
        // If user only passed --bib without overriding the default -o graph.svg, exit cleanly
        if args.output == std::path::Path::new("graph.svg") {
            progress.finish(&format!(
                "Rendered BibTeX -> {} ({count} refs)",
                short_name(bib_path)
            ));
            if enriched > 0 {
                println!(
                    "Enriched {} BibTeX reference(s) via CrossRef / OpenAlex / arXiv.",
                    enriched
                );
            }
            println!(
                "Exported {} BibTeX reference(s) to {}",
                count,
                bib_path.display()
            );
            return Ok(());
        }
        if enriched > 0 {
            progress.warn(&format!(
                "Enriched {enriched} BibTeX reference(s) via CrossRef / OpenAlex / arXiv."
            ));
        }
    }

    let ext = args
        .output
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if ext == "bib" && args.export_state.is_none() {
        let mut bib_filter = filter.clone();
        bib_filter.min_shared_citations = 1;
        bib_filter.max_sources_per_paper = 0;
        let bib_graph = vault.build_graph(&bib_filter);
        let mut entries = bib_export::collect_bib_entries(&bib_graph);
        let mut enriched = 0usize;
        if !args.offline {
            progress.update("enrich", "Enriching citations online", 0.65);
            enriched = citation_fetcher::enrich_bib_entries_online(&mut entries);
        }
        progress.update(
            "bib",
            &format!("Writing BibTeX -> {}", short_name(&args.output)),
            0.90,
        );
        let count = bib_export::export_bibtex_entries(&args.output, &entries, args.local_too)?;
        progress.finish(&format!(
            "Rendered BibTeX -> {} ({count} refs)",
            short_name(&args.output)
        ));
        if enriched > 0 {
            println!(
                "Enriched {} BibTeX reference(s) via CrossRef / OpenAlex / arXiv.",
                enriched
            );
        }
        println!(
            "Exported {} BibTeX reference(s) to {}",
            count,
            args.output.display()
        );
        return Ok(());
    }

    let mut layout = ForceLayout::new(&graph, &layout_params);
    let total_iters = args.iterations.max(1);
    for step_i in 0..total_iters {
        layout.step(&graph, &layout_params, 1.0);
        if step_i % 6 == 0 || step_i + 1 == total_iters {
            let frac = 0.42 + 0.46 * ((step_i + 1) as f32 / total_iters as f32);
            progress.update(
                "layout",
                &format!("Simulating layout ({}/{total_iters})", step_i + 1),
                frac,
            );
        }
    }
    layout.recenter();

    if let Some(ref state_path) = args.export_state {
        progress.update(
            "state",
            &format!("Exporting state -> {}", short_name(state_path)),
            0.94,
        );
        let count = state_io::export_state_json(
            state_path,
            &vault,
            &graph,
            &layout.positions,
            &filter,
            &layout_params,
            args.cluster_bubbles,
            args.color_mode,
        )?;
        if args.output == std::path::Path::new("graph.svg") {
            progress.finish(&format!(
                "Rendered state JSON -> {} ({count} notes)",
                short_name(state_path)
            ));
            println!(
                "Exported lossless graph state ({count} notes, {} visible nodes, {} edges) to {}",
                graph.stats.visible_nodes,
                graph.stats.visible_edges,
                state_path.display()
            );
            return Ok(());
        }
    }

    let out_name = short_name(&args.output);
    let render_label = if ext == "json" {
        progress.update("render", &format!("Rendering JSON -> {out_name}"), 0.94);
        svg_export::export_json(&args.output, &graph, &layout.positions)?;
        format!("Rendered JSON -> {out_name}")
    } else if ext == "csv" {
        progress.update("render", &format!("Rendering CSV -> {out_name}"), 0.94);
        csv_export::export_csv(&args.output, &graph)?;
        format!("Rendered CSV -> {out_name}")
    } else if ext == "bib" {
        let mut bib_filter = filter.clone();
        bib_filter.min_shared_citations = 1;
        bib_filter.max_sources_per_paper = 0;
        let bib_graph = vault.build_graph(&bib_filter);
        let mut entries = bib_export::collect_bib_entries(&bib_graph);
        if !args.offline {
            progress.update("enrich", "Enriching citations online", 0.92);
            let _ = citation_fetcher::enrich_bib_entries_online(&mut entries);
        }
        progress.update("render", &format!("Writing BibTeX -> {out_name}"), 0.96);
        let count = bib_export::export_bibtex_entries(&args.output, &entries, args.local_too)?;
        progress.finish(&format!("Rendered BibTeX -> {out_name} ({count} refs)"));
        println!(
            "Exported {} BibTeX reference(s) to {}",
            count,
            args.output.display()
        );
        return Ok(());
    } else {
        let target_desc = if args.cluster_bubbles {
            format!("SVG+bubbles -> {out_name}")
        } else {
            format!("SVG image -> {out_name}")
        };
        progress.update("render", &target_desc, 0.94);
        let export_opts = ExportOptions {
            width: args.width,
            height: args.height,
            show_cluster_bubbles: args.cluster_bubbles,
            show_labels: args.labels,
            color_mode: args.color_mode,
            spread: layout_params.spread,
        };
        svg_export::export_svg(&args.output, &graph, &layout.positions, &export_opts)?;
        format!("Rendered SVG -> {out_name}")
    };

    progress.finish(&render_label);
    print_summary(&graph, &args.output, args.cluster_bubbles);
    Ok(())
}

fn print_summary(graph: &graph::KnowledgeGraph, output: &std::path::Path, bubbles_enabled: bool) {
    let s = &graph.stats;
    if s.research_mode {
        println!("Scanned {} research paper(s).", s.scanned_files);
        println!(
            "Citation Graph: {} node(s) ({} papers, {} common sources, {} unresolved, {} URLs), {} edge(s) (min citations/source = {}).",
            s.visible_nodes,
            s.visible_notes,
            s.visible_citations,
            s.visible_unresolved,
            s.visible_urls,
            s.visible_edges,
            s.effective_min_citations.max(1)
        );
    } else {
        println!("Scanned {} Markdown file(s).", s.scanned_files);
        println!(
            "Graph: {} node(s) ({} notes, {} unresolved, {} images, {} URLs), {} edge(s).",
            s.visible_nodes,
            s.visible_notes,
            s.visible_unresolved,
            s.visible_images,
            s.visible_urls,
            s.visible_edges
        );
    }
    if s.hidden_orphans > 0
        || s.hidden_images > 0
        || s.hidden_urls > 0
        || s.hidden_unresolved > 0
        || s.hidden_pdf_sources > 0
        || s.hidden_citations > 0
    {
        println!(
            "Filtered out: {} orphan(s), {} image(s), {} URL(s), {} unresolved, {} PDF source(s), {} single-cited ref(s).",
            s.hidden_orphans,
            s.hidden_images,
            s.hidden_urls,
            s.hidden_unresolved,
            s.hidden_pdf_sources,
            s.hidden_citations
        );
    }

    let multi_clusters: Vec<_> = graph
        .clusters
        .iter()
        .filter(|c| !c.is_orphan_cluster && c.member_ids.len() >= 2)
        .collect();
    if !multi_clusters.is_empty() {
        println!(
            "Detected {} knowledge cluster(s){}:",
            multi_clusters.len(),
            if bubbles_enabled {
                " (background bubbles rendered)"
            } else {
                " (pass --cluster-bubbles to draw background bubbles)"
            }
        );
        for c in multi_clusters {
            let tag_note = match &c.top_tag {
                Some(t) => format!("#{t} ({} notes tagged)", c.top_tag_count),
                None => format!("{} (no tags; hub fallback)", c.display_label),
            };
            println!("  • Cluster {}: {} nodes — {}", c.id + 1, c.member_ids.len(), tag_note);
        }
    }
    if let Some(orphans) = graph.clusters.iter().find(|c| c.is_orphan_cluster) {
        println!(
            "Grouped {} orphan note(s) together under label \"{}\".",
            orphans.member_ids.len(),
            orphans.display_label
        );
    }

    println!("Saved graph to {}", output.display());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_pool_parser_preserves_deterministic_input_order() {
        let files: Vec<PathBuf> = (0..16)
            .map(|i| PathBuf::from(format!("note_{i:02}.md")))
            .collect();
        let mut progress = TerminalProgress::new();
        let parsed = parse_files_in_pool(&files, Path::new("."), &mut progress, |path, _| {
            let name = short_name(path);
            let stem = name.trim_end_matches(".md").to_string();
            // Stagger earlier tasks slightly longer to force out-of-order completion across threads
            if let Ok(n) = stem.trim_start_matches("note_").parse::<u64>() {
                std::thread::sleep(std::time::Duration::from_millis((16 - n) % 5));
            }
            Ok(vec![parser::parse_markdown_content(
                &format!("#tag\n[[next]] {stem}"),
                path.to_path_buf(),
                name,
                stem,
            )])
        });

        let titles: Vec<&str> = parsed.iter().map(|n| n.title.as_str()).collect();
        let expected: Vec<String> = (0..16).map(|i| format!("note_{i:02}")).collect();
        let expected_refs: Vec<&str> = expected.iter().map(|s| s.as_str()).collect();
        assert_eq!(titles, expected_refs);
    }
}
