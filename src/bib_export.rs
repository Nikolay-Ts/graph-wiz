//! BibTeX exporter for research papers, common sources, URLs, and Markdown notes.
//!
//! Converts graph nodes (cited sources, papers, literature notes, and web references)
//! into clean, standards-compliant `.bib` entries, tracking which notes/papers reference
//! each source and supporting selective filtering by stable `node_key`.

use crate::graph::{KnowledgeGraph, NodeKind};
use crate::research::{find_bare_arxiv_id, find_first_arxiv_id, find_first_doi};
#[cfg(not(target_arch = "wasm32"))]
use anyhow::{Context, Result};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
#[cfg(not(target_arch = "wasm32"))]
use std::fs;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

#[derive(Debug, Clone, Serialize)]
pub struct BibEntry {
    pub node_id: usize,
    pub node_key: String,
    pub citekey: String,
    pub entry_type: String,
    pub title: String,
    pub authors: Vec<String>,
    pub year: Option<String>,
    pub doi: Option<String>,
    pub arxiv: Option<String>,
    pub url: Option<String>,
    pub venue: Option<String>,
    pub kind: NodeKind,
    pub rel_path: Option<String>,
    pub tags: Vec<String>,
    pub referenced_by: Vec<String>,
    pub links_to_keys: Vec<String>,
    pub linked_from_keys: Vec<String>,
    pub in_degree: usize,
    pub is_source_note: bool,
    pub is_published: bool,
    pub default_selected: bool,
}

/// Returns true if this BibTeX entry represents a published academic work
/// (journal article, conference paper, book, chapter, thesis, arXiv/IACR preprint, or DOI-identified paper)
/// rather than a local note, website, docs page, or GitHub repository.
pub fn is_published_document(e: &BibEntry) -> bool {
    let title_low = e.title.to_ascii_lowercase();
    let looks_like_course_material = title_low.contains("lecture notes")
        || title_low.contains("course notes")
        || title_low.contains("class notes")
        || title_low.starts_with("lecture ")
        || title_low.contains("slides")
        || title_low.contains("homework")
        || title_low.contains("assignment")
        || title_low.contains("syllabus")
        || title_low.contains("problem set")
        || title_low.contains("cheat sheet");
    if looks_like_course_material && e.doi.is_none() && e.arxiv.is_none() && e.venue.is_none() {
        return false;
    }
    if e.doi.is_some() || e.arxiv.is_some() {
        return true;
    }
    if !e.authors.is_empty() && (e.year.is_some() || e.venue.is_some()) {
        return true;
    }
    // For local Markdown notes, require actual bibliographic evidence (not just an inferred topic tag like #sosp)
    let has_pub_type = matches!(
        e.entry_type.as_str(),
        "article"
            | "inproceedings"
            | "book"
            | "incollection"
            | "phdthesis"
            | "mastersthesis"
            | "techreport"
    );
    if has_pub_type && (e.kind != NodeKind::Note || (e.is_source_note && (e.year.is_some() || e.venue.is_some()))) {
        return true;
    }
    if let Some(ref url) = e.url {
        let low = url.to_ascii_lowercase();
        const ACADEMIC_HOSTS: &[&str] = &[
            "doi.org/",
            "arxiv.org/",
            "eprint.iacr.org/",
            "dl.acm.org/",
            "ieeexplore.ieee.org/",
            "link.springer.com/",
            "usenix.org/",
            "openreview.net/",
            "proceedings.mlr.press/",
            "aclanthology.org/",
            "proceedings.neurips.cc/",
            "papers.nips.cc/",
            "sciencedirect.com/",
            "nature.com/articles",
            "science.org/doi",
            "pubmed.ncbi.nlm.nih.gov/",
            "jmlr.org/",
        ];
        if ACADEMIC_HOSTS.iter().any(|h| low.contains(h)) {
            return true;
        }
    }
    false
}

/// Collects all exportable BibTeX entries from the current graph, preserving how
/// notes and papers reference each source.
pub fn collect_bib_entries(graph: &KnowledgeGraph) -> Vec<BibEntry> {
    let n = graph.nodes.len();
    let mut ref_by: Vec<Vec<String>> = vec![Vec::new(); n];
    let mut links_to_keys: Vec<Vec<String>> = vec![Vec::new(); n];
    let mut linked_from_keys: Vec<Vec<String>> = vec![Vec::new(); n];

    for edge in &graph.edges {
        if edge.source < n && edge.target < n {
            let src_label = graph.nodes[edge.source].label.clone();
            let src_key = graph.nodes[edge.source].key.clone();
            let dst_key = graph.nodes[edge.target].key.clone();
            if !ref_by[edge.target].contains(&src_label) {
                ref_by[edge.target].push(src_label);
            }
            if !links_to_keys[edge.source].contains(&dst_key) {
                links_to_keys[edge.source].push(dst_key.clone());
            }
            if !linked_from_keys[edge.target].contains(&src_key) {
                linked_from_keys[edge.target].push(src_key.clone());
            }
            if edge.bidirectional {
                let dst_label = graph.nodes[edge.target].label.clone();
                if !ref_by[edge.source].contains(&dst_label) {
                    ref_by[edge.source].push(dst_label);
                }
                if !links_to_keys[edge.target].contains(&src_key) {
                    links_to_keys[edge.target].push(src_key);
                }
                if !linked_from_keys[edge.source].contains(&dst_key) {
                    linked_from_keys[edge.source].push(dst_key);
                }
            }
        }
    }

    let mut entries: Vec<BibEntry> = Vec::new();
    let mut used_citekeys: HashMap<String, usize> = HashMap::new();

    for node in &graph.nodes {
        // Never export pasted images as BibTeX/Markdown entries
        if node.kind == NodeKind::Image {
            continue;
        }

        let referenced_by = ref_by.get(node.id).cloned().unwrap_or_default();
        let node_links_to = links_to_keys.get(node.id).cloned().unwrap_or_default();
        let node_linked_from = linked_from_keys.get(node.id).cloned().unwrap_or_default();

        // Parse DOI, arXiv, URL
        let key_body = node
            .key
            .split_once(':')
            .map(|(_, rest)| rest)
            .unwrap_or(&node.key);
        let doi = find_first_doi(&node.key)
            .or_else(|| node.target_url.as_deref().and_then(find_first_doi))
            .or_else(|| node.aliases.iter().find_map(|a| find_first_doi(a)))
            .or_else(|| find_first_doi(&node.label));
        let arxiv = find_first_arxiv_id(&node.key)
            .or_else(|| node.target_url.as_deref().and_then(find_first_arxiv_id))
            .or_else(|| node.aliases.iter().find_map(|a| find_first_arxiv_id(a)))
            .or_else(|| find_first_arxiv_id(&node.label))
            .or_else(|| find_bare_arxiv_id(&node.label));
        let url = node.target_url.clone().or_else(|| {
            if let Some(ref d) = doi {
                Some(format!("https://doi.org/{d}"))
            } else if let Some(ref a) = arxiv {
                Some(format!("https://arxiv.org/abs/{a}"))
            } else if key_body.starts_with("http://") || key_body.starts_with("https://") {
                Some(key_body.to_string())
            } else {
                None
            }
        });

        // Parse author / year / clean title from label if not already populated
        let (parsed_author, parsed_year, clean_title) = parse_label_metadata(&node.label, &node.key);
        let mut authors = node.authors.clone();
        if authors.is_empty() {
            if let Some(a) = parsed_author {
                authors.push(a);
            }
        }
        let year = parsed_year
            .or_else(|| extract_year_from_key(&node.key))
            .or_else(|| node.aliases.iter().find_map(|a| extract_year_from_key(a)));
        let venue = infer_venue_from_tags(&node.tags);

        let entry_type = choose_entry_type(node.kind, &venue, &doi, &arxiv, &url);

        let is_source_note = node.tags.iter().any(|t| {
            let l = t.to_ascii_lowercase();
            l == "source" || l == "sources" || l == "paper" || l == "reference" || l == "literature" || l == "book"
        }) || node
            .rel_path
            .as_deref()
            .map(|p| p.to_ascii_lowercase().contains("/sources/"))
            .unwrap_or(false);
        let has_bib_meta = doi.is_some() || arxiv.is_some() || url.is_some() || !authors.is_empty();

        // Default selection policy:
        // - In research mode: ONLY directly added/uploaded papers (`NodeKind::Note`) are ON by default;
        //   parsed cited sources are shown unchecked so the user can explicitly opt-in to any of them.
        // - In Obsidian mode: ONLY direct source notes (`#source`, DOI/arXiv/authors) and direct citations/URLs
        //   are ON by default; personal concept notes remain unchecked unless the user turns them on.
        let default_selected = if graph.stats.research_mode {
            node.kind == NodeKind::Note
        } else {
            match node.kind {
                NodeKind::Citation | NodeKind::Url => true,
                NodeKind::Note => is_source_note || has_bib_meta,
                NodeKind::UnresolvedNote => has_bib_meta,
                NodeKind::Image => false,
            }
        };

        let base_key = generate_citekey(&authors, year.as_deref(), &clean_title, &node.key);
        let count = used_citekeys.entry(base_key.clone()).or_insert(0);
        *count += 1;
        let citekey = if *count == 1 {
            base_key
        } else {
            format!("{base_key}_{}", *count)
        };

        let mut entry = BibEntry {
            node_id: node.id,
            node_key: node.key.clone(),
            citekey,
            entry_type,
            title: clean_title,
            authors,
            year,
            doi,
            arxiv,
            url,
            venue,
            kind: node.kind,
            rel_path: node.rel_path.clone(),
            tags: node.tags.clone(),
            referenced_by,
            links_to_keys: node_links_to,
            linked_from_keys: node_linked_from,
            in_degree: node.in_degree,
            is_source_note,
            is_published: false,
            default_selected,
        };
        entry.is_published = is_published_document(&entry);
        // In non-research (Obsidian) mode, default-select only published documents (local notes
        // remain available via `--local-too` or manual checkboxes in the web modal).
        if !graph.stats.research_mode {
            entry.default_selected = entry.is_published;
        }
        entries.push(entry);
    }

    // Deduplicate redundant `.pdf` embeds and duplicate DOI/arXiv entries, merging `referenced_by`
    // onto the richer entry so e.g. `#source` note + `![[paper - 2201.05677v3.pdf]]` never emit twice!
    deduplicate_bib_entries(&mut entries);

    // Sort: Cited sources & papers with highest in-degree first, then alphabetically by citekey
    entries.sort_by(|a, b| {
        let kind_rank = |k: NodeKind| match k {
            NodeKind::Citation => 0,
            NodeKind::Note => 1,
            NodeKind::Url => 2,
            NodeKind::UnresolvedNote => 3,
            NodeKind::Image => 4,
        };
        b.default_selected
            .cmp(&a.default_selected)
            .then_with(|| kind_rank(a.kind).cmp(&kind_rank(b.kind)))
            .then_with(|| b.in_degree.cmp(&a.in_degree))
            .then_with(|| a.citekey.cmp(&b.citekey))
    });

    regenerate_citekeys(&mut entries);
    entries
}

fn entry_richness(e: &BibEntry) -> usize {
    let mut score = 0usize;
    if e.kind == NodeKind::Note {
        score += 20;
    } else if e.kind == NodeKind::Citation {
        score += 10;
    }
    if !e.authors.is_empty() {
        score += 30;
    }
    if e.year.is_some() {
        score += 15;
    }
    if e.venue.is_some() {
        score += 10;
    }
    if e.doi.is_some() {
        score += 8;
    }
    if e.arxiv.is_some() {
        score += 6;
    }
    if !e.title.starts_with("DOI:")
        && !e.title.starts_with("arXiv:")
        && !e.title.to_ascii_lowercase().ends_with(".pdf")
    {
        score += 25;
    }
    score
}

fn normalize_stem_key(s: &str) -> String {
    let lower = s.trim().to_ascii_lowercase();
    let stripped = lower
        .strip_suffix(".pdf")
        .or_else(|| lower.strip_suffix(".md"))
        .or_else(|| lower.strip_suffix(".markdown"))
        .unwrap_or(&lower);
    stripped
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

fn merge_bib_entry(dst: &mut BibEntry, src: &BibEntry) {
    for r in &src.referenced_by {
        if !r.eq_ignore_ascii_case(&dst.title) && !dst.referenced_by.contains(r) {
            dst.referenced_by.push(r.clone());
        }
    }
    for k in &src.links_to_keys {
        if !dst.links_to_keys.contains(k) {
            dst.links_to_keys.push(k.clone());
        }
    }
    for k in &src.linked_from_keys {
        if !dst.linked_from_keys.contains(k) {
            dst.linked_from_keys.push(k.clone());
        }
    }
    if dst.authors.is_empty() && !src.authors.is_empty() {
        dst.authors = src.authors.clone();
    }
    if dst.year.is_none() && src.year.is_some() {
        dst.year = src.year.clone();
    }
    if dst.doi.is_none() && src.doi.is_some() {
        dst.doi = src.doi.clone();
    }
    if dst.arxiv.is_none() && src.arxiv.is_some() {
        dst.arxiv = src.arxiv.clone();
    }
    if dst.url.is_none() && src.url.is_some() {
        dst.url = src.url.clone();
    }
    if dst.venue.is_none() && src.venue.is_some() {
        dst.venue = src.venue.clone();
    }
    dst.default_selected |= src.default_selected;
    dst.is_published = is_published_document(dst);
    dst.in_degree = dst.in_degree.max(src.in_degree);
}

fn deduplicate_bib_entries(entries: &mut Vec<BibEntry>) {
    let mut dropped = vec![false; entries.len()];

    // 1. Deduplicate entries sharing the exact same canonical DOI, arXiv ID, or exact URL
    let mut doi_owner: HashMap<String, usize> = HashMap::new();
    let mut arxiv_owner: HashMap<String, usize> = HashMap::new();
    let mut url_owner: HashMap<String, usize> = HashMap::new();
    let mut note_stem_owner: HashMap<String, usize> = HashMap::new();

    for i in 0..entries.len() {
        if entries[i].kind == NodeKind::Note {
            let stem = entries[i]
                .rel_path
                .as_deref()
                .and_then(|p| p.rsplit('/').next())
                .unwrap_or(&entries[i].title);
            let sk = normalize_stem_key(stem);
            if sk.len() >= 4 {
                note_stem_owner.entry(sk).or_insert(i);
            }
        }
    }

    for i in 0..entries.len() {
        if dropped[i] {
            continue;
        }
        // Check if this is an UnresolvedNote `.pdf` embed whose parent Note already exists
        if entries[i].kind == NodeKind::UnresolvedNote
            && entries[i].title.to_ascii_lowercase().ends_with(".pdf")
        {
            let sk = normalize_stem_key(&entries[i].title);
            if let Some(&owner) = note_stem_owner.get(&sk) {
                if owner != i && !dropped[owner] {
                    let src = entries[i].clone();
                    merge_bib_entry(&mut entries[owner], &src);
                    dropped[i] = true;
                    continue;
                }
            }
        }

        if let Some(doi) = entries[i].doi.clone() {
            if let Some(&prev) = doi_owner.get(&doi) {
                if prev != i && !dropped[prev] {
                    if entry_richness(&entries[i]) > entry_richness(&entries[prev]) {
                        let old = entries[prev].clone();
                        merge_bib_entry(&mut entries[i], &old);
                        dropped[prev] = true;
                        doi_owner.insert(doi, i);
                    } else {
                        let cur = entries[i].clone();
                        merge_bib_entry(&mut entries[prev], &cur);
                        dropped[i] = true;
                        continue;
                    }
                }
            } else {
                doi_owner.insert(doi, i);
            }
        }

        if let Some(ax) = entries[i].arxiv.clone() {
            if let Some(&prev) = arxiv_owner.get(&ax) {
                if prev != i && !dropped[prev] {
                    if entry_richness(&entries[i]) > entry_richness(&entries[prev]) {
                        let old = entries[prev].clone();
                        merge_bib_entry(&mut entries[i], &old);
                        dropped[prev] = true;
                        arxiv_owner.insert(ax, i);
                    } else {
                        let cur = entries[i].clone();
                        merge_bib_entry(&mut entries[prev], &cur);
                        dropped[i] = true;
                        continue;
                    }
                }
            } else {
                arxiv_owner.insert(ax, i);
            }
        }

        if let Some(u) = entries[i].url.clone().map(|s| s.trim_end_matches('/').to_ascii_lowercase()) {
            if let Some(&prev) = url_owner.get(&u) {
                if prev != i && !dropped[prev] {
                    if entry_richness(&entries[i]) > entry_richness(&entries[prev]) {
                        let old = entries[prev].clone();
                        merge_bib_entry(&mut entries[i], &old);
                        dropped[prev] = true;
                        url_owner.insert(u, i);
                    } else {
                        let cur = entries[i].clone();
                        merge_bib_entry(&mut entries[prev], &cur);
                        dropped[i] = true;
                        continue;
                    }
                }
            } else {
                url_owner.insert(u, i);
            }
        }
    }

    let mut idx = 0usize;
    entries.retain(|_| {
        let keep = !dropped[idx];
        idx += 1;
        keep
    });
}

/// Regenerates clean, collision-free BibTeX citekeys (e.g. `flanagan2009fasttrack`)
/// after online or local metadata enrichment.
pub fn regenerate_citekeys(entries: &mut [BibEntry]) {
    let mut used: HashMap<String, usize> = HashMap::new();
    for e in entries.iter_mut() {
        let base = generate_citekey(&e.authors, e.year.as_deref(), &e.title, &e.node_key);
        let count = used.entry(base.clone()).or_insert(0);
        *count += 1;
        e.citekey = if *count == 1 {
            base
        } else {
            format!("{base}_{}", *count)
        };
    }
}

/// Renders a list of `BibEntry` items into a clean `.bib` document.
/// If `selected_keys` is `Some`, only entries whose `node_key` is in the set are exported;
/// if `None`, all entries with `default_selected == true` are exported.
pub fn render_bibtex_entries(
    entries: &[BibEntry],
    selected_keys: Option<&HashSet<String>>,
) -> String {
    let mut out = String::with_capacity(entries.len() * 220 + 128);
    let mut emitted = 0usize;

    for e in entries {
        let keep = match selected_keys {
            Some(set) => set.contains(&e.node_key),
            None => e.default_selected,
        };
        if !keep {
            continue;
        }

        if emitted > 0 {
            out.push('\n');
        }
        emitted += 1;

        let _ = writeln!(out, "@{}{{{},", e.entry_type, e.citekey);
        if !e.authors.is_empty() {
            let author_joined = e
                .authors
                .iter()
                .map(|a| sanitize_bib_text(a))
                .collect::<Vec<_>>()
                .join(" and ");
            let _ = writeln!(out, "  author = {{{author_joined}}},");
        }
        let _ = writeln!(out, "  title = {{{{{}}}}},", sanitize_bib_text(&e.title));
        if let Some(ref yr) = e.year {
            let _ = writeln!(out, "  year = {{{yr}}},");
        }
        if let Some(ref venue) = e.venue {
            let field = if e.entry_type == "inproceedings" {
                "booktitle"
            } else {
                "journal"
            };
            let _ = writeln!(out, "  {field} = {{{}}},", sanitize_bib_text(venue));
        }
        if let Some(ref doi) = e.doi {
            let _ = writeln!(out, "  doi = {{{doi}}},");
        }
        if let Some(ref arxiv) = e.arxiv {
            let _ = writeln!(out, "  eprint = {{{arxiv}}},");
            let _ = writeln!(out, "  archivePrefix = {{arXiv}},");
        }
        if let Some(ref url) = e.url {
            let _ = writeln!(out, "  url = {{{url}}},");
        }
        if !e.referenced_by.is_empty() {
            let refs = e
                .referenced_by
                .iter()
                .take(8)
                .map(|r| sanitize_bib_text(r))
                .collect::<Vec<_>>()
                .join(", ");
            let suffix = if e.referenced_by.len() > 8 {
                format!(" (+{} more)", e.referenced_by.len() - 8)
            } else {
                String::new()
            };
            let _ = writeln!(out, "  note = {{Referenced by: {refs}{suffix}}},");
        }
        out.push_str("}\n");
    }

    out
}

pub fn render_bibtex_string(
    graph: &KnowledgeGraph,
    selected_keys: Option<&HashSet<String>>,
) -> String {
    let entries = collect_bib_entries(graph);
    render_bibtex_entries(&entries, selected_keys)
}

/// Renders selected entries as a clean Obsidian-compatible Markdown note with `[[wikilinks]]`,
/// external Markdown links, tags, DOIs/arXiv IDs, and backlink references.
pub fn render_obsidian_markdown_entries(
    entries: &[BibEntry],
    selected_keys: Option<&HashSet<String>>,
) -> String {
    let mut notes_md = Vec::new();
    let mut sources_md = Vec::new();
    let mut urls_md = Vec::new();

    for e in entries {
        let keep = match selected_keys {
            Some(set) => set.contains(&e.node_key),
            None => e.default_selected,
        };
        if !keep {
            continue;
        }

        let mut meta_parts: Vec<String> = Vec::new();
        if !e.authors.is_empty() {
            meta_parts.push(e.authors.join(", "));
        }
        if let Some(ref yr) = e.year {
            meta_parts.push(yr.clone());
        }
        if let Some(ref doi) = e.doi {
            meta_parts.push(format!("[DOI](https://doi.org/{doi})"));
        } else if let Some(ref arxiv) = e.arxiv {
            meta_parts.push(format!("[arXiv:{arxiv}](https://arxiv.org/abs/{arxiv})"));
        }
        if !e.tags.is_empty() {
            let tag_str = e
                .tags
                .iter()
                .take(5)
                .map(|t| format!("#{t}"))
                .collect::<Vec<_>>()
                .join(" ");
            meta_parts.push(tag_str);
        }
        let meta_suffix = if meta_parts.is_empty() {
            String::new()
        } else {
            format!(" — {}", meta_parts.join(" · "))
        };

        match e.kind {
            NodeKind::Note | NodeKind::UnresolvedNote => {
                let wikilink = if let Some(ref rel) = e.rel_path {
                    let clean = rel
                        .strip_suffix(".md")
                        .or_else(|| rel.strip_suffix(".markdown"))
                        .unwrap_or(rel);
                    let stem = clean.rsplit('/').next().unwrap_or(clean);
                    if stem.eq_ignore_ascii_case(&e.title) {
                        format!("[[{stem}]]")
                    } else {
                        format!("[[{stem}|{}]]", e.title)
                    }
                } else {
                    format!("[[{}]]", e.title)
                };
                notes_md.push(format!("- {wikilink}{meta_suffix}"));
            }
            NodeKind::Citation => {
                let link_part = if let Some(ref u) = e.url {
                    format!("[{}]({u})", e.title)
                } else {
                    e.title.clone()
                };
                sources_md.push(format!("- {link_part} (`@{}`){meta_suffix}", e.citekey));
            }
            NodeKind::Url => {
                let link_part = if let Some(ref u) = e.url {
                    format!("[{}]({u})", e.title)
                } else {
                    e.title.clone()
                };
                urls_md.push(format!("- {link_part}{meta_suffix}"));
            }
            NodeKind::Image => {}
        }
    }

    let mut out = String::new();
    let _ = writeln!(out, "# Linked Notes & Sources\n");
    if !notes_md.is_empty() {
        let _ = writeln!(out, "## Obsidian Notes\n");
        for line in &notes_md {
            let _ = writeln!(out, "{line}");
        }
        out.push('\n');
    }
    if !sources_md.is_empty() {
        let _ = writeln!(out, "## Cited Sources\n");
        for line in &sources_md {
            let _ = writeln!(out, "{line}");
        }
        out.push('\n');
    }
    if !urls_md.is_empty() {
        let _ = writeln!(out, "## External Links\n");
        for line in &urls_md {
            let _ = writeln!(out, "{line}");
        }
        out.push('\n');
    }
    out
}

pub fn render_obsidian_markdown_string(
    graph: &KnowledgeGraph,
    selected_keys: Option<&HashSet<String>>,
) -> String {
    let entries = collect_bib_entries(graph);
    render_obsidian_markdown_entries(&entries, selected_keys)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn export_bibtex(path: &Path, graph: &KnowledgeGraph) -> Result<usize> {
    let entries = collect_bib_entries(graph);
    export_bibtex_entries(path, &entries, false)
}

/// Writes BibTeX entries to `path`.
/// When `include_local` is `false` (default), ONLY published documents (articles, conference papers,
/// books, theses, preprints, DOI/arXiv/academic URLs) are written.
/// When `include_local` is `true` (`--local-too`), local notes & web links are also included.
#[cfg(not(target_arch = "wasm32"))]
pub fn export_bibtex_entries(
    path: &Path,
    entries: &[BibEntry],
    include_local: bool,
) -> Result<usize> {
    let selected: HashSet<String> = entries
        .iter()
        .filter(|e| {
            if include_local {
                e.default_selected || e.is_source_note || e.kind == NodeKind::Note || e.kind == NodeKind::Url
            } else {
                e.default_selected && is_published_document(e)
            }
        })
        .map(|e| e.node_key.clone())
        .collect();
    let count = selected.len();
    let bib = render_bibtex_entries(entries, Some(&selected));
    fs::write(path, bib)
        .with_context(|| format!("Failed to write BibTeX to {}", path.display()))?;
    Ok(count)
}

fn parse_label_metadata(label: &str, key: &str) -> (Option<String>, Option<String>, String) {
    let trimmed = label.trim();

    // Pattern 1: "Surname (2017): Title goes here"
    if let Some(lparen) = trimmed.find(" (") {
        let after = &trimmed[lparen + 2..];
        if after.len() >= 6 && after.as_bytes()[4] == b')' && after[..4].chars().all(|c| c.is_ascii_digit()) {
            let yr = after[..4].to_string();
            let author_part = trimmed[..lparen].trim();
            let rest = after[5..].trim().trim_start_matches(':').trim();
            if !author_part.is_empty() && !rest.is_empty() {
                return (Some(author_part.to_string()), Some(yr), rest.to_string());
            }
        }
    }

    // Pattern 2: "(2017) Title goes here"
    if trimmed.starts_with('(') && trimmed.len() >= 7 {
        if let Some(rparen) = trimmed.find(')') {
            let maybe_yr = &trimmed[1..rparen];
            if maybe_yr.len() == 4 && maybe_yr.chars().all(|c| c.is_ascii_digit()) {
                let rest = trimmed[rparen + 1..].trim();
                if !rest.is_empty() {
                    return (None, Some(maybe_yr.to_string()), rest.to_string());
                }
            }
        }
    }

    // Pattern 3: "Title goes here (2017)"
    if trimmed.ends_with(')') && trimmed.len() >= 8 {
        if let Some(lparen) = trimmed.rfind(" (") {
            let maybe_yr = &trimmed[lparen + 2..trimmed.len() - 1];
            if maybe_yr.len() == 4 && maybe_yr.chars().all(|c| c.is_ascii_digit()) {
                let title_part = trimmed[..lparen].trim();
                if !title_part.is_empty() {
                    return (None, Some(maybe_yr.to_string()), title_part.to_string());
                }
            }
        }
    }

    // Pattern 4: ref:<year>:<slug> fallback when label is bare
    let title = if trimmed.is_empty() {
        key.to_string()
    } else {
        trimmed.to_string()
    };
    (None, None, title)
}

fn extract_year_from_key(key: &str) -> Option<String> {
    // e.g. "cite:ref:2017:attention-is-all-you-need"
    for seg in key.split(':') {
        if seg.len() == 4
            && seg.chars().all(|c| c.is_ascii_digit())
            && (seg.starts_with("19") || seg.starts_with("20") || seg.starts_with("18"))
        {
            return Some(seg.to_string());
        }
    }
    None
}

fn infer_venue_from_tags(tags: &[String]) -> Option<String> {
    const MAP: &[(&str, &str)] = &[
        ("neurips", "Advances in Neural Information Processing Systems (NeurIPS)"),
        ("icml", "International Conference on Machine Learning (ICML)"),
        ("iclr", "International Conference on Learning Representations (ICLR)"),
        ("cvpr", "IEEE/CVF Conference on Computer Vision and Pattern Recognition (CVPR)"),
        ("acl", "Annual Meeting of the Association for Computational Linguistics (ACL)"),
        ("emnlp", "Conference on Empirical Methods in Natural Language Processing (EMNLP)"),
        ("osdi", "USENIX Symposium on Operating Systems Design and Implementation (OSDI)"),
        ("sosp", "ACM Symposium on Operating Systems Principles (SOSP)"),
        ("nsdi", "USENIX Symposium on Networked Systems Design and Implementation (NSDI)"),
        ("asplos", "ACM International Conference on Architectural Support for Programming Languages and Operating Systems (ASPLOS)"),
        ("podc", "ACM Symposium on Principles of Distributed Computing (PODC)"),
        ("ccs", "ACM SIGSAC Conference on Computer and Communications Security (CCS)"),
        ("eurosys", "European Conference on Computer Systems (EuroSys)"),
        ("isca", "ACM/IEEE International Symposium on Computer Architecture (ISCA)"),
        ("micro", "IEEE/ACM International Symposium on Microarchitecture (MICRO)"),
        ("pldi", "ACM SIGPLAN Conference on Programming Language Design and Implementation (PLDI)"),
        ("popl", "ACM SIGPLAN Symposium on Principles of Programming Languages (POPL)"),
        ("usenix", "USENIX Annual Technical Conference"),
        ("sigmod", "ACM SIGMOD International Conference on Management of Data"),
        ("vldb", "Proceedings of the VLDB Endowment"),
        ("aaai", "AAAI Conference on Artificial Intelligence"),
        ("nature", "Nature"),
        ("science", "Science"),
        ("ieee", "IEEE"),
        ("acm", "ACM"),
    ];
    for tag in tags {
        let low = tag.to_ascii_lowercase();
        for &(needle, full) in MAP {
            if low == needle {
                return Some(full.to_string());
            }
        }
    }
    None
}

fn choose_entry_type(
    kind: NodeKind,
    venue: &Option<String>,
    doi: &Option<String>,
    arxiv: &Option<String>,
    url: &Option<String>,
) -> String {
    if kind == NodeKind::Url && doi.is_none() && arxiv.is_none() {
        return "misc".to_string();
    }
    if let Some(v) = venue {
        let low = v.to_ascii_lowercase();
        if low.contains("conference") || low.contains("symposium") || low.contains("meeting") || low.contains("proceedings") {
            return "inproceedings".to_string();
        }
        return "article".to_string();
    }
    if doi.is_some() {
        return "article".to_string();
    }
    if arxiv.is_some() || url.is_some() {
        return "misc".to_string();
    }
    "misc".to_string()
}

fn generate_citekey(
    authors: &[String],
    year: Option<&str>,
    title: &str,
    fallback_key: &str,
) -> String {
    let author_slug = authors
        .first()
        .map(|a| {
            // Take last token as surname (handles "Leslie Lamport" and "Lamport")
            let clean = a.split(',').next().unwrap_or(a).trim();
            let surname = clean.split_whitespace().last().unwrap_or(clean);
            ascii_ident(surname)
        })
        .filter(|s| s.len() >= 2);

    const STOP: &[&str] = &[
        "a", "an", "the", "of", "for", "in", "on", "to", "and", "or", "with", "via", "from", "by",
        "at", "as", "into", "using", "doi", "arxiv", "http", "https", "www",
    ];
    let title_word = title
        .split(|c: char| !c.is_alphanumeric())
        .map(ascii_ident)
        .find(|w| w.len() >= 3 && !STOP.contains(&w.as_str()));

    let mut key = String::new();
    if let Some(a) = author_slug {
        key.push_str(&a);
    }
    if let Some(yr) = year {
        key.push_str(yr);
    }
    if let Some(tw) = title_word {
        key.push_str(&tw);
    }

    if key.len() < 3 {
        let fb = ascii_ident(fallback_key);
        if fb.len() >= 3 {
            key = fb.chars().take(24).collect();
        } else {
            key = "ref".to_string();
        }
    }
    // BibTeX keys should start with a letter
    if !key.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false) {
        key.insert_str(0, "ref");
    }
    key.chars().take(32).collect()
}

fn ascii_ident(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}

fn sanitize_bib_text(s: &str) -> String {
    s.replace(['\r', '\n'], " ")
        .replace('{', "(")
        .replace('}', ")")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{FilterConfig, RawVault};
    use crate::research::parse_research_markdown_content;
    use std::path::PathBuf;

    #[test]
    fn exports_bibtex_from_markdown_notes_with_sources_and_filtering() {
        let note_a = parse_research_markdown_content(
            r#"---
title: Consensus Notes
tags: [distributed-systems]
---
See [[Raft Summary]] and https://raft.github.io/ plus doi:10.1145/359545.359563.

## References
[1] D. Ongaro and J. Ousterhout, "In Search of an Understandable Consensus Algorithm," USENIX ATC, 2014.
"#,
            PathBuf::from("Consensus.md"),
            "Consensus.md".into(),
            "Consensus".into(),
        );
        let note_b = parse_research_markdown_content(
            r#"---
title: Raft Summary
author: Diego Ongaro
year: 2014
tags: [source, usenix]
---
Builds on doi:10.1145/359545.359563.
"#,
            PathBuf::from("Raft Summary.md"),
            "Raft Summary.md".into(),
            "Raft Summary".into(),
        );

        let vault = RawVault::new(vec![note_a, note_b], PathBuf::from("."));
        let cfg = FilterConfig {
            research_mode: false,
            min_shared_citations: 1,
            ..FilterConfig::default()
        };
        let graph = vault.build_graph(&cfg);
        let entries = collect_bib_entries(&graph);

        assert!(
            entries.iter().any(|e| e.doi.as_deref() == Some("10.1145/359545.359563")),
            "expected DOI citation in BibTeX entries: {entries:?}"
        );
        assert!(
            entries.iter().any(|e| e.title.contains("In Search of an Understandabl")),
            "expected References entry in BibTeX entries: {entries:?}"
        );
        assert!(
            entries.iter().any(|e| e.url.as_deref() == Some("https://raft.github.io")),
            "expected external URL in BibTeX entries: {entries:?}"
        );
        // Non-published generic web URL (raft.github.io) should be marked is_published=false
        let web_entry = entries
            .iter()
            .find(|e| e.url.as_deref() == Some("https://raft.github.io"))
            .unwrap();
        assert!(!web_entry.is_published, "generic website should not be treated as a published paper");

        // Verify referenced_by tracking
        let doi_entry = entries
            .iter()
            .find(|e| e.doi.as_deref() == Some("10.1145/359545.359563"))
            .unwrap();
        assert_eq!(doi_entry.referenced_by.len(), 2);

        // Full BibTeX render
        let bib = render_bibtex_entries(&entries, None);
        assert!(bib.contains("doi = {10.1145/359545.359563}"));
        assert!(bib.contains("Referenced by:"));

        // Filtered BibTeX render (only 1 selected key)
        let mut only_one = HashSet::new();
        only_one.insert(doi_entry.node_key.clone());
        let filtered = render_bibtex_entries(&entries, Some(&only_one));
        assert_eq!(filtered.matches("\n@").count() + usize::from(filtered.starts_with('@')), 1);
        assert!(filtered.contains("10.1145/359545.359563"));
    }

    #[test]
    fn enriches_obsidian_source_wrapper_notes_and_defaults_only_direct_papers_in_research_mode() {
        let lit_note = parse_research_markdown_content(
            "#consensus See [[asplos21_predatar]] and [[Bullshark_ DAG BFT - 2201.05677v3|source]].",
            PathBuf::from("PreDataR.md"),
            "lit-notes/PreDataR.md".into(),
            "PreDataR".into(),
        );
        let apa_source = parse_research_markdown_content(
            "#source\n[source](https://doi.org/10.1145/3445814.3446714)\n\nSchlichtkrull, A., Rhiger, M., & Ernst, G. (2021). Predictive data race detection for GPUs. In Proceedings of ASPLOS '21, 433-446.",
            PathBuf::from("asplos21_predatar.md"),
            "sources/md/asplos21_predatar.md".into(),
            "asplos21_predatar".into(),
        );
        let arxiv_source = parse_research_markdown_content(
            "#source\n\n![[Bullshark_ DAG BFT - 2201.05677v3.pdf]]",
            PathBuf::from("Bullshark_ DAG BFT - 2201.05677v3.md"),
            "sources/md/Bullshark_ DAG BFT - 2201.05677v3.md".into(),
            "Bullshark_ DAG BFT - 2201.05677v3".into(),
        );

        let vault = RawVault::new(vec![lit_note, apa_source, arxiv_source], PathBuf::from("."));
        let obs_graph = vault.build_graph(&FilterConfig {
            research_mode: false,
            min_shared_citations: 1,
            ..FilterConfig::default()
        });
        let obs_entries = collect_bib_entries(&obs_graph);
        let pre = obs_entries
            .iter()
            .find(|e| e.rel_path.as_deref() == Some("sources/md/asplos21_predatar.md"))
            .expect("apa source entry");
        assert_eq!(pre.doi.as_deref(), Some("10.1145/3445814.3446714"));
        assert_eq!(pre.year.as_deref(), Some("2021"));
        assert!(!pre.authors.is_empty(), "expected extracted APA authors");
        assert!(pre.default_selected);

        let bull = obs_entries
            .iter()
            .find(|e| e.rel_path.as_deref() == Some("sources/md/Bullshark_ DAG BFT - 2201.05677v3.md"))
            .expect("arxiv source entry");
        assert_eq!(bull.arxiv.as_deref(), Some("2201.05677"));
        assert!(bull.default_selected);

        // In research mode, ONLY direct papers (NodeKind::Note) should be default_selected;
        // parsed Citation nodes should be unchecked by default.
        let paper = parse_research_markdown_content(
            "---\ntitle: My Paper\n---\n## References\n[1] L. Lamport, \"Paxos Made Simple,\" 2001. doi:10.1145/503112.503114",
            PathBuf::from("my_paper.md"),
            "my_paper.md".into(),
            "my_paper".into(),
        );
        let r_vault = RawVault::new(vec![paper], PathBuf::from("."));
        let r_graph = r_vault.build_graph(&FilterConfig {
            research_mode: true,
            min_shared_citations: 1,
            max_sources_per_paper: 0,
            ..FilterConfig::default()
        });
        let r_entries = collect_bib_entries(&r_graph);
        assert!(r_entries.iter().any(|e| e.kind == NodeKind::Note && e.default_selected));
        assert!(r_entries.iter().any(|e| e.kind == NodeKind::Citation && !e.default_selected));

        // Verify .pdf embed duplicate is merged cleanly into its #source note (no duplicate arXiv entry)
        let arxiv_hits: Vec<_> = obs_entries
            .iter()
            .filter(|e| e.arxiv.as_deref() == Some("2201.05677"))
            .collect();
        assert_eq!(
            arxiv_hits.len(),
            1,
            "expected single deduplicated BibTeX entry for #source + embedded .pdf, got {arxiv_hits:?}"
        );
    }
}
