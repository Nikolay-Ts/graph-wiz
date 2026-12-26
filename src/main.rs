mod citation_fetcher;
mod cli;
mod gui;
mod wayland_pinch;

use anyhow::Result;
use clap::Parser;
use cli::Cli;
use obsidian_graph_viz::{bib_export, csv_export, graph, layout, parser, research, state_io, svg_export};
use graph::{FilterConfig, RawVault};
use layout::{ForceLayout, LayoutParams};
use svg_export::ExportOptions;

fn main() -> Result<()> {
    let args = Cli::parse();

    let wants_bib = args.bib.is_some()
        || args.export_state.is_some()
        || args
            .output
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("bib"))
            .unwrap_or(false);

    let (mut parsed_notes, remote_refs, root) = if args.research {
        let (files, remote_refs, root) =
            research::collect_research_inputs(&args.inputs, &args.dirs, &args.paper_urls)?;
        let mut papers = Vec::with_capacity(files.len());
        for file in &files {
            match research::parse_research_file(file, &root) {
                Ok(mut entries) => papers.append(&mut entries),
                Err(err) => eprintln!("Warning: {err:#}"),
            }
        }
        (papers, remote_refs, root)
    } else {
        let (files, root) = parser::collect_markdown_files(&args.inputs, &args.dirs)?;
        let mut notes = Vec::with_capacity(files.len());
        for file in &files {
            // When --bib is requested on Markdown notes, also parse DOIs, arXiv IDs,
            // YAML metadata, @citekeys, and ## References while preserving all Obsidian links!
            let res = if wants_bib {
                research::parse_research_markdown(file, &root)
            } else {
                parser::parse_markdown_document(file, &root)
            };
            match res {
                Ok(note) => notes.push(note),
                Err(err) => eprintln!("Warning: {err:#}"),
            }
        }
        (notes, Vec::new(), root)
    };

    let filter = FilterConfig {
        include_orphans: !args.no_orphans,
        include_images: args.include_images && !args.no_images,
        include_urls: !args.no_urls,
        include_unresolved: !args.no_unresolved,
        include_pdf_sources: !args.no_pdf_source,
        research_mode: args.research,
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
        gui::run_live_window(vault, initial_state)?;
        return Ok(());
    }

    if !remote_refs.is_empty() {
        println!(
            "Resolving {} remote paper URL/DOI(s) via OpenAlex...",
            remote_refs.len()
        );
        let (fetched, not_found) = citation_fetcher::fetch_remote_papers_blocking(&remote_refs);
        for err in &not_found {
            eprintln!("Error: {err}");
        }
        parsed_notes.extend(fetched);
    }

    let vault = RawVault::new(parsed_notes, root);

    let graph = vault.build_graph(&filter);

    // If --bib was passed, export all referenced sources (with min_shared_citations = 1 so no
    // referenced source is silently dropped) to the requested .bib file.
    if let Some(ref bib_path) = args.bib {
        let mut bib_filter = filter.clone();
        bib_filter.min_shared_citations = 1;
        bib_filter.max_sources_per_paper = 0;
        let bib_graph = vault.build_graph(&bib_filter);
        let count = bib_export::export_bibtex(bib_path, &bib_graph)?;
        println!(
            "Exported {} BibTeX reference(s) to {}",
            count,
            bib_path.display()
        );
        // If user only passed --bib without overriding the default -o graph.svg, exit cleanly
        if args.output == std::path::Path::new("graph.svg") {
            return Ok(());
        }
    }

    let mut layout = ForceLayout::new(&graph, &layout_params);
    layout.run_iterations(&graph, &layout_params, args.iterations);

    if let Some(ref state_path) = args.export_state {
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
        println!(
            "Exported lossless graph state ({count} notes, {} visible nodes, {} edges) to {}",
            graph.stats.visible_nodes,
            graph.stats.visible_edges,
            state_path.display()
        );
        if args.output == std::path::Path::new("graph.svg") {
            return Ok(());
        }
    }

    let ext = args
        .output
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if ext == "json" {
        svg_export::export_json(&args.output, &graph, &layout.positions)?;
    } else if ext == "csv" {
        csv_export::export_csv(&args.output, &graph)?;
    } else if ext == "bib" {
        let mut bib_filter = filter.clone();
        bib_filter.min_shared_citations = 1;
        bib_filter.max_sources_per_paper = 0;
        let bib_graph = vault.build_graph(&bib_filter);
        let count = bib_export::export_bibtex(&args.output, &bib_graph)?;
        println!(
            "Exported {} BibTeX reference(s) to {}",
            count,
            args.output.display()
        );
        return Ok(());
    } else {
        let export_opts = ExportOptions {
            width: args.width,
            height: args.height,
            show_cluster_bubbles: args.cluster_bubbles,
            show_labels: args.labels,
            color_mode: args.color_mode,
            spread: layout_params.spread,
        };
        svg_export::export_svg(&args.output, &graph, &layout.positions, &export_opts)?;
    }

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
