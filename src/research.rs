//! Research paper & publication ingestion module (`--research` / `-r`).
//!
//! Supports Markdown literature notes (`.md`), PDF papers (`.pdf` via `pdftotext`/`pdfinfo`),
//! and BibTeX bibliographies (`.bib`). Extracts academic metadata (title, venue, year,
//! keywords/aims), DOIs, arXiv IDs, Pandoc/Obsidian `@citekey` citations, and bibliography
//! reference entries, canonicalizing citations so multiple papers automatically link to
//! their shared/common sources and directly to each other.

use crate::parser::{self, ParsedNote, RawLink, RawLinkKind};
#[cfg(feature = "cli")]
use anyhow::{Context, Result, bail};
use regex::Regex;
#[cfg(feature = "cli")]
use std::collections::BTreeSet;
use std::collections::{HashMap, HashSet};
#[cfg(feature = "cli")]
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(feature = "cli")]
use std::process::Command;
use std::sync::OnceLock;
#[cfg(feature = "cli")]
use walkdir::WalkDir;

#[cfg(feature = "cli")]
const IGNORED_DIRS: &[&str] = &[".git", ".obsidian", ".trash", "node_modules", "target"];

/// Generic meta-tags that shouldn't overshadow concrete research topics/venues
/// when naming cluster bubbles in `--research` mode.
pub const RESEARCH_GENERIC_TAGS: &[&str] = &[
    "paper",
    "papers",
    "pdf",
    "source",
    "sources",
    "literature",
    "reference",
    "references",
    "publication",
    "publications",
    "reading",
    "read",
    "todo",
    "toread",
    "notes",
    "note",
    "research",
    "article",
];

pub fn is_research_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown" | "pdf" | "bib"))
        .unwrap_or(false)
}

/// Returns true if a CLI input string looks like a paper URL, DOI, or arXiv identifier
/// rather than a local filesystem path.
pub fn is_remote_paper_ref(raw: &str) -> bool {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("doi:")
        || lower.starts_with("10.")
            && trimmed.contains('/')
            && trimmed
                .strip_prefix("10.")
                .and_then(|r| r.split('/').next())
                .map(|p| p.len() >= 4 && p.chars().all(|c| c.is_ascii_digit()))
                .unwrap_or(false)
        || lower.starts_with("arxiv:")
}

/// Splits research CLI inputs into local files (`.md`, `.pdf`, `.bib`) and remote paper
/// references (URLs, DOIs, arXiv IDs). Succeeds as long as at least one local file OR
/// at least one remote URL/DOI was provided.
#[cfg(feature = "cli")]
pub fn collect_research_inputs(
    inputs: &[PathBuf],
    dirs: &[PathBuf],
    explicit_refs: &[String],
) -> Result<(Vec<PathBuf>, Vec<String>, PathBuf)> {
    let mut remote_refs: Vec<String> = Vec::new();
    let mut seen_refs: HashSet<String> = HashSet::new();
    let mut local_inputs: Vec<PathBuf> = Vec::new();

    for r in explicit_refs {
        let trimmed = r.trim();
        if !trimmed.is_empty() && seen_refs.insert(trimmed.to_ascii_lowercase()) {
            remote_refs.push(trimmed.to_string());
        }
    }

    for input in inputs {
        let s = input.to_string_lossy();
        if !input.exists() && is_remote_paper_ref(&s) {
            let trimmed = s.trim();
            if seen_refs.insert(trimmed.to_ascii_lowercase()) {
                remote_refs.push(trimmed.to_string());
            }
        } else {
            local_inputs.push(input.clone());
        }
    }

    let mut all_local: Vec<PathBuf> = Vec::new();
    all_local.extend(dirs.iter().cloned());
    all_local.extend(local_inputs);

    if all_local.is_empty() && remote_refs.is_empty() {
        bail!(
            "No input papers, URLs, DOIs, or directories provided. Pass .md/.pdf/.bib files, directories, URLs, or DOIs."
        );
    }

    let mut seen_files = BTreeSet::new();
    for input in &all_local {
        if !input.exists() {
            bail!("Input path does not exist: {}", input.display());
        }
        if input.is_dir() {
            for entry in WalkDir::new(input)
                .follow_links(true)
                .into_iter()
                .filter_entry(|e| {
                    if e.depth() == 0 {
                        return true;
                    }
                    if e.file_type().is_dir() {
                        if let Some(name) = e.file_name().to_str() {
                            return !IGNORED_DIRS.contains(&name);
                        }
                    }
                    true
                })
            {
                let entry =
                    entry.with_context(|| format!("Failed reading directory {}", input.display()))?;
                if entry.file_type().is_file() && is_research_file(entry.path()) {
                    let canon =
                        fs::canonicalize(entry.path()).unwrap_or_else(|_| entry.path().to_path_buf());
                    seen_files.insert(canon);
                }
            }
        } else if input.is_file() {
            if is_research_file(input) {
                let canon = fs::canonicalize(input).unwrap_or_else(|_| input.to_path_buf());
                seen_files.insert(canon);
            } else {
                eprintln!("Skipping unsupported research file: {}", input.display());
            }
        }
    }

    if seen_files.is_empty() && remote_refs.is_empty() {
        bail!("No research paper files (.md, .pdf, .bib), URLs, or DOIs found in the provided inputs.");
    }

    let files: Vec<PathBuf> = seen_files.into_iter().collect();
    let root = compute_common_root(&files);
    Ok((files, remote_refs, root))
}

#[cfg(feature = "cli")]
pub fn parse_research_file(path: &Path, root: &Path) -> Result<Vec<ParsedNote>> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    match ext.as_str() {
        "md" | "markdown" => Ok(vec![parse_research_markdown(path, root)?]),
        "pdf" => Ok(vec![parse_research_pdf(path, root)?]),
        "bib" => parse_bibtex_file(path, root),
        _ => Ok(Vec::new()),
    }
}

#[cfg(feature = "cli")]
pub fn parse_research_markdown(path: &Path, root: &Path) -> Result<ParsedNote> {
    let content = fs::read_to_string(path)
        .with_context(|| format!("Failed to read research paper {}", path.display()))?;

    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled Paper")
        .to_string();

    let rel_path = path
        .strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");

    Ok(parse_research_markdown_content(
        &content,
        path.to_path_buf(),
        rel_path,
        stem,
    ))
}

pub fn parse_research_markdown_content(
    content: &str,
    path: PathBuf,
    rel_path: String,
    stem: String,
) -> ParsedNote {
    let mut note = parser::parse_markdown_content(content, path, rel_path, stem.clone());

    let (frontmatter, body) = split_frontmatter(content);
    let mut paper_title: Option<String> = None;
    let mut paper_year: Option<String> = None;
    let mut paper_url: Option<String> = None;
    let mut self_ids: HashSet<String> = HashSet::new();

    if let Some(fm) = frontmatter {
        parse_academic_frontmatter(
            fm,
            &mut paper_title,
            &mut paper_year,
            &mut paper_url,
            &mut note.aliases,
            &mut note.authors,
            &mut note.tags,
            &mut note.links,
            &mut self_ids,
        );
    }

    // Detect Obsidian #source wrapper notes (e.g. `#source` + `[source](url/doi)` + APA citation or arXiv ID in filename)
    let is_source_wrapper = note.tags.iter().any(|t| {
        let l = t.to_ascii_lowercase();
        l == "source" || l == "sources" || l == "paper" || l == "reference" || l == "literature"
    }) || note.rel_path.to_ascii_lowercase().contains("/sources/");

    if is_source_wrapper {
        // 1. Extract bare arXiv ID from filename stem (e.g. "Bullshark_ ... - 2201.05677v3.md")
        if let Some(arxiv_id) = find_first_arxiv_id(&stem).or_else(|| find_bare_arxiv_id(&stem)) {
            let key = format!("arxiv:{arxiv_id}");
            let url = format!("https://arxiv.org/abs/{arxiv_id}");
            note.aliases.push(key.clone());
            note.aliases.push(url.clone());
            self_ids.insert(key);
            if paper_url.is_none() && note.url.is_none() {
                paper_url = Some(url);
            }
        }
        // 2. Promote self-DOI / self-URL from explicit `[source](...)` link or bare DOI line in `#source` wrapper body
        let body_len = body.trim().len();
        if body_len <= 1800 {
            let explicit_source_url = note
                .links
                .iter()
                .find(|l| {
                    l.kind == RawLinkKind::ExternalUrl
                        && l.display
                            .as_deref()
                            .map(|d| {
                                matches!(
                                    d.trim().to_ascii_lowercase().as_str(),
                                    "source" | "paper" | "pdf" | "link" | "doi" | "arxiv"
                                )
                            })
                            .unwrap_or(false)
                })
                .map(|l| l.target.clone());

            let wrapper_doi = explicit_source_url
                .as_deref()
                .and_then(find_first_doi)
                .or_else(|| {
                    body.lines().find_map(|ln| {
                        let t = ln.trim();
                        let low = t.to_ascii_lowercase();
                        if low.starts_with("https://doi.org/")
                            || low.starts_with("http://doi.org/")
                            || low.starts_with("doi:")
                        {
                            find_first_doi(t)
                        } else {
                            None
                        }
                    })
                });

            if let Some(doi) = wrapper_doi {
                let key = format!("doi:{doi}");
                let url = format!("https://doi.org/{doi}");
                note.aliases.push(key.clone());
                note.aliases.push(url.clone());
                self_ids.insert(key);
                if paper_url.is_none() && note.url.is_none() {
                    paper_url = Some(url);
                }
            }
            if paper_url.is_none() && note.url.is_none() {
                if let Some(u) = explicit_source_url {
                    paper_url = Some(u);
                }
            }
            // 3. Parse plain APA/IEEE citation paragraph inside the `#source` wrapper note for authors, year, title & venue
            if let Some((apa_authors, apa_year, apa_title, apa_venue)) =
                parse_source_wrapper_citation(body)
            {
                if note.authors.is_empty() && !apa_authors.is_empty() {
                    note.authors = apa_authors;
                }
                if paper_year.is_none() {
                    paper_year = apa_year;
                }
                if paper_title.is_none() {
                    if let Some(t) = apa_title {
                        paper_title = Some(t);
                    }
                }
                if let Some(v) = apa_venue {
                    note.tags.push(v);
                }
            }
        }
    }

    if note.url.is_none() {
        note.url = paper_url;
    }

    if let Some(title) = paper_title {
        if !title.trim().is_empty() {
            note.aliases.push(note.title.clone());
            note.title = truncate_title(&title, 64);
        }
    }

    // Register paper's own normalized title(+year) alias so bibliography entries in other
    // papers resolve directly to this paper node!
    if let Some(slug) = normalized_title_slug(&note.title) {
        note.aliases.push(format!("ref:title:{slug}"));
        if let Some(ref yr) = paper_year {
            note.aliases.push(format!("ref:{yr}:{slug}"));
        }
    } else if let Some(ref yr) = paper_year {
        note.aliases.push(format!("ref:{yr}:source"));
    }
    if let Some(slug) = normalized_title_slug(&stem) {
        note.aliases.push(format!("ref:title:{slug}"));
    }

    // Extract inline Keywords / Index Terms & academic topic tags
    extract_keywords_lines(body, &mut note.tags);

    // Extract Pandoc / Obsidian @citekey citations from body
    extract_citekey_links(body, &self_ids, &mut note.links);

    // Extract DOI and arXiv citations from body (excluding paper's own self DOI/arXiv)
    extract_doi_and_arxiv_links(body, &self_ids, &mut note.links);

    // Parse References / Bibliography section(s) if present
    for refs_section in extract_references_sections(body) {
        parse_references_block(&refs_section, &self_ids, &mut note.links);
    }

    // Drop raw ExternalUrl links that are DOI/arXiv URLs (already promoted to canonical Citation nodes)
    note.links.retain(|link| {
        if link.kind != RawLinkKind::ExternalUrl {
            return true;
        }
        let lower = link.target.to_ascii_lowercase();
        !(lower.contains("doi.org/10.") || lower.contains("arxiv.org/abs/") || lower.contains("arxiv.org/pdf/"))
    });

    // Add gentle academic domain/venue/aim fallback tags if explicit topic tags are sparse
    let has_specific_tag = note
        .tags
        .iter()
        .any(|t| !RESEARCH_GENERIC_TAGS.contains(&t.as_str()));
    if !has_specific_tag {
        let header_sample: String = body.chars().take(2800).collect();
        let combined = format!("{} {}", note.title, header_sample);
        infer_research_domain_tags(&combined, &mut note.tags);
    }

    dedup_tags(&mut note.tags);
    dedup_aliases(&mut note.aliases);
    dedup_aliases(&mut note.authors);
    note
}

#[cfg(feature = "cli")]
pub fn parse_research_pdf(path: &Path, root: &Path) -> Result<ParsedNote> {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled PDF")
        .to_string();

    let rel_path = path
        .strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");

    let (meta_title, meta_authors, meta_keywords, page_count) = extract_pdf_info(path);
    let text = extract_pdf_text(path, page_count).unwrap_or_default();

    let mut note = parse_research_pdf_text_with_meta(
        &text,
        &stem,
        rel_path,
        meta_title,
        meta_authors,
        meta_keywords,
    );
    note.path = path.to_path_buf();
    Ok(note)
}

/// Pure-Rust PDF text parser (used by both native CLI and the WASM web app after
/// browser-side PDF text extraction).
pub fn parse_research_pdf_text(text: &str, filename: &str) -> ParsedNote {
    let stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename);
    parse_research_pdf_text_with_meta(
        text,
        stem,
        filename.to_string(),
        None,
        Vec::new(),
        Vec::new(),
    )
}

fn normalize_pdf_ligatures(text: &str) -> String {
    text.replace('\u{fb00}', "ff")
        .replace('\u{fb01}', "fi")
        .replace('\u{fb02}', "fl")
        .replace('\u{fb03}', "ffi")
        .replace('\u{fb04}', "ffl")
        .replace('\u{fb05}', "st")
        .replace('\u{fb06}', "st")
}

fn parse_research_pdf_text_with_meta(
    text: &str,
    stem: &str,
    rel_path: String,
    meta_title: Option<String>,
    meta_authors: Vec<String>,
    meta_keywords: Vec<String>,
) -> ParsedNote {
    let cleaned_owned = normalize_pdf_ligatures(text);
    let text = cleaned_owned.as_str();
    let title = meta_title
        .filter(|t| is_plausible_title(t))
        .or_else(|| infer_pdf_title_from_text(text))
        .unwrap_or_else(|| clean_filename_title(stem));

    let mut aliases = vec![stem.to_string(), title.clone()];
    let mut authors = meta_authors;
    let mut tags = Vec::new();
    let mut links = Vec::new();
    let mut self_ids = HashSet::new();

    // Never scan past the References heading when inferring the paper's own metadata/self-DOI/arXiv!
    let norm_for_head = text.replace('\x0c', "\n");
    let pre_refs_end = references_heading_regex()
        .find(&norm_for_head)
        .map(|m| m.start())
        .unwrap_or(norm_for_head.len());
    let first_chunk: String = norm_for_head[..pre_refs_end].chars().take(3600).collect();
    if authors.is_empty() {
        infer_pdf_authors_from_text(&first_chunk, &title, &mut authors);
    }
    let paper_year = extract_first_year(&first_chunk).or_else(|| extract_first_year(stem));

    let mut paper_url: Option<String> = None;

    if let Some(doi) = find_first_doi(&first_chunk) {
        let key = format!("doi:{doi}");
        let url = format!("https://doi.org/{doi}");
        aliases.push(key.clone());
        aliases.push(url.clone());
        self_ids.insert(key);
        paper_url = Some(url);
    }
    if let Some(arxiv_id) = find_first_arxiv_id(stem)
        .or_else(|| find_bare_arxiv_id(stem))
        .or_else(|| find_first_arxiv_id(&first_chunk))
    {
        let key = format!("arxiv:{arxiv_id}");
        let url = format!("https://arxiv.org/abs/{arxiv_id}");
        aliases.push(key.clone());
        aliases.push(url.clone());
        self_ids.insert(key);
        if paper_url.is_none() {
            paper_url = Some(url);
        }
    }
    if let Some(slug) = normalized_title_slug(&title) {
        aliases.push(format!("ref:title:{slug}"));
        if let Some(ref yr) = paper_year {
            aliases.push(format!("ref:{yr}:{slug}"));
        }
    }

    for kw in meta_keywords {
        if let Some(t) = normalize_research_tag(&kw) {
            tags.push(t);
        }
    }
    extract_keywords_lines(&first_chunk, &mut tags);

    let ref_sections = extract_references_sections(text);
    if !ref_sections.is_empty() {
        for refs_section in ref_sections {
            parse_references_block(&refs_section, &self_ids, &mut links);
        }
    } else {
        let rest: String = text.chars().skip(1500).collect();
        extract_doi_and_arxiv_links(&rest, &self_ids, &mut links);
    }

    let has_specific_tag = tags
        .iter()
        .any(|t| !RESEARCH_GENERIC_TAGS.contains(&t.as_str()));
    if !has_specific_tag {
        let combined = format!("{title} {first_chunk}");
        infer_research_domain_tags(&combined, &mut tags);
    }

    dedup_tags(&mut tags);
    dedup_aliases(&mut aliases);
    dedup_aliases(&mut authors);

    ParsedNote {
        path: PathBuf::new(),
        rel_path,
        title: truncate_title(&title, 160),
        aliases,
        authors,
        tags,
        links,
        url: paper_url,
    }
}

#[cfg(feature = "cli")]
pub fn parse_bibtex_file(path: &Path, root: &Path) -> Result<Vec<ParsedNote>> {
    let content = fs::read_to_string(path)
        .with_context(|| format!("Failed to read BibTeX file {}", path.display()))?;

    let rel_path = path
        .strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");

    Ok(parse_bibtex_content(&content, path, &rel_path))
}

pub fn parse_bibtex_content(content: &str, path: &Path, rel_path: &str) -> Vec<ParsedNote> {
    let mut notes = Vec::new();
    let entry_re = bib_entry_start_regex();

    let starts: Vec<(usize, String)> = entry_re
        .captures_iter(content)
        .filter_map(|cap| {
            let full = cap.get(0)?;
            let etype = cap.get(1)?.as_str().to_ascii_lowercase();
            if matches!(etype.as_str(), "comment" | "preamble" | "string") {
                return None;
            }
            let key = cap.get(2)?.as_str().trim().to_string();
            Some((full.start(), key))
        })
        .collect();

    for (idx, (start, citekey)) in starts.iter().enumerate() {
        let end = starts
            .get(idx + 1)
            .map(|(next_start, _)| *next_start)
            .unwrap_or(content.len());
        let block = &content[*start..end];

        let fields = parse_bib_fields(block);
        let raw_title = fields
            .iter()
            .find(|(k, _)| k == "title")
            .map(|(_, v)| clean_bib_value(v))
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| citekey.clone());

        let year = fields
            .iter()
            .find(|(k, _)| k == "year")
            .map(|(_, v)| clean_bib_value(v));

        let mut aliases = vec![citekey.clone(), format!("@{citekey}"), raw_title.clone()];
        let mut authors = Vec::new();
        let mut tags = Vec::new();
        let mut links = Vec::new();
        let mut self_ids = HashSet::new();
        self_ids.insert(format!("cite:{}", citekey.to_ascii_lowercase()));

        if let Some(slug) = normalized_title_slug(&raw_title) {
            aliases.push(format!("ref:title:{slug}"));
            if let Some(ref yr) = year {
                aliases.push(format!("ref:{yr}:{slug}"));
            }
        }

        let mut explicit_url: Option<String> = None;
        let mut doi_url: Option<String> = None;
        let mut arxiv_url: Option<String> = None;

        for (k, v) in &fields {
            let cleaned = clean_bib_value(v);
            if cleaned.is_empty() {
                continue;
            }
            match k.as_str() {
                "author" | "authors" => {
                    parse_author_string(&cleaned, &mut authors);
                }
                "url" | "link" => {
                    let lower = cleaned.to_ascii_lowercase();
                    if lower.starts_with("http://") || lower.starts_with("https://") {
                        explicit_url = Some(cleaned);
                    }
                }
                "doi" => {
                    if let Some(doi) = normalize_doi(&cleaned) {
                        let key = format!("doi:{doi}");
                        let url = format!("https://doi.org/{doi}");
                        aliases.push(key.clone());
                        aliases.push(url.clone());
                        self_ids.insert(key);
                        doi_url = Some(url);
                    }
                }
                "eprint" | "arxiv" => {
                    if let Some(id) = find_first_arxiv_id(&cleaned) {
                        let key = format!("arxiv:{id}");
                        let url = format!("https://arxiv.org/abs/{id}");
                        aliases.push(key.clone());
                        aliases.push(url.clone());
                        self_ids.insert(key);
                        arxiv_url = Some(url);
                    }
                }
                "keywords" | "tags" | "topics" => {
                    for part in cleaned.split([',', ';']) {
                        if let Some(t) = normalize_research_tag(part) {
                            tags.push(t);
                        }
                    }
                }
                "journal" | "booktitle" | "venue" => {
                    if let Some(vtag) = normalize_venue_tag(&cleaned) {
                        tags.push(vtag);
                    }
                }
                "crossref" => {
                    links.push(RawLink {
                        target: cleaned.clone(),
                        display: Some(cleaned),
                        kind: RawLinkKind::Citation,
                    });
                }
                "cites" | "references" | "note" | "annote" => {
                    extract_citekey_links(&cleaned, &self_ids, &mut links);
                    extract_doi_and_arxiv_links(&cleaned, &self_ids, &mut links);
                }
                _ => {}
            }
        }

        let has_specific_tag = tags
            .iter()
            .any(|t| !RESEARCH_GENERIC_TAGS.contains(&t.as_str()));
        if !has_specific_tag {
            let abstract_text = fields
                .iter()
                .find(|(k, _)| k == "abstract")
                .map(|(_, v)| clean_bib_value(v))
                .unwrap_or_default();
            infer_research_domain_tags(&format!("{raw_title} {abstract_text}"), &mut tags);
        }

        dedup_tags(&mut tags);
        dedup_aliases(&mut aliases);
        dedup_aliases(&mut authors);

        notes.push(ParsedNote {
            path: path.to_path_buf(),
            rel_path: format!("{rel_path}#{citekey}"),
            title: truncate_title(&raw_title, 64),
            aliases,
            authors,
            tags,
            links,
            url: explicit_url.or(doi_url).or(arxiv_url),
        });
    }

    notes
}

#[allow(clippy::too_many_arguments)]
fn parse_academic_frontmatter(
    fm: &str,
    paper_title: &mut Option<String>,
    paper_year: &mut Option<String>,
    paper_url: &mut Option<String>,
    aliases: &mut Vec<String>,
    authors: &mut Vec<String>,
    tags: &mut Vec<String>,
    links: &mut Vec<RawLink>,
    self_ids: &mut HashSet<String>,
) {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ListField {
        None,
        Authors,
        Keywords,
        References,
    }

    let mut active = ListField::None;
    let mut explicit_url: Option<String> = None;
    let mut doi_url: Option<String> = None;
    let mut arxiv_url: Option<String> = None;

    for line in fm.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        if (line.starts_with(' ') || line.starts_with('\t') || trimmed.starts_with("- "))
            && trimmed.starts_with('-')
            && active != ListField::None
        {
            let item = trim_quotes(trimmed.trim_start_matches('-').trim());
            if !item.is_empty() {
                match active {
                    ListField::Authors => {
                        parse_author_string(item, authors);
                    }
                    ListField::Keywords => {
                        if let Some(t) = normalize_research_tag(item) {
                            tags.push(t);
                        }
                    }
                    ListField::References => {
                        push_reference_entry(item, self_ids, links);
                    }
                    ListField::None => {}
                }
            }
            continue;
        }

        if !line.starts_with(' ') && !line.starts_with('\t') {
            active = ListField::None;
            if let Some((key, val)) = trimmed.split_once(':') {
                let key = key.trim().to_ascii_lowercase();
                let val = trim_quotes(val.trim());
                match key.as_str() {
                    "title" => {
                        if !val.is_empty() {
                            *paper_title = Some(val.to_string());
                        }
                    }
                    "url" | "link" => {
                        let lower = val.to_ascii_lowercase();
                        if lower.starts_with("http://") || lower.starts_with("https://") {
                            explicit_url = Some(val.to_string());
                        }
                    }
                    "author" | "authors" | "researcher" | "researchers" => {
                        if val.is_empty() {
                            active = ListField::Authors;
                        } else {
                            for item in split_yaml_inline_items(val) {
                                parse_author_string(item, authors);
                            }
                        }
                    }
                    "year" | "date" => {
                        if let Some(yr) = extract_first_year(val) {
                            *paper_year = Some(yr);
                        }
                    }
                    "citekey" | "citation_key" | "citation-key" | "bibtex_key" | "id" => {
                        if !val.is_empty() {
                            let clean = val.trim_start_matches('@');
                            aliases.push(clean.to_string());
                            aliases.push(format!("@{clean}"));
                            self_ids.insert(format!("cite:{}", clean.to_ascii_lowercase()));
                        }
                    }
                    "doi" => {
                        if let Some(doi) = normalize_doi(val) {
                            let k = format!("doi:{doi}");
                            let u = format!("https://doi.org/{doi}");
                            aliases.push(k.clone());
                            aliases.push(u.clone());
                            self_ids.insert(k);
                            doi_url = Some(u);
                        }
                    }
                    "arxiv" | "eprint" | "arxiv_id" => {
                        if let Some(id) = find_first_arxiv_id(val) {
                            let k = format!("arxiv:{id}");
                            let u = format!("https://arxiv.org/abs/{id}");
                            aliases.push(k.clone());
                            aliases.push(u.clone());
                            self_ids.insert(k);
                            arxiv_url = Some(u);
                        }
                    }
                    "venue" | "journal" | "conference" | "booktitle" | "published_in" => {
                        if let Some(vtag) = normalize_venue_tag(val) {
                            tags.push(vtag);
                        }
                    }
                    "keywords" | "topics" | "field" | "domain" | "aim" | "research_aim"
                    | "methodology" | "method" => {
                        if val.is_empty() {
                            active = ListField::Keywords;
                        } else {
                            for item in split_yaml_inline_items(val) {
                                if let Some(t) = normalize_research_tag(item) {
                                    tags.push(t);
                                }
                            }
                        }
                    }
                    "references" | "citations" | "cites" | "sources" => {
                        if val.is_empty() {
                            active = ListField::References;
                        } else {
                            for item in split_yaml_inline_items(val) {
                                push_reference_entry(item, self_ids, links);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    if paper_url.is_none() {
        *paper_url = explicit_url.or(doi_url).or(arxiv_url);
    }
}

#[cfg(feature = "cli")]
fn run_pdftotext_range(path: &Path, first_page: Option<usize>, last_page: Option<usize>) -> Option<String> {
    let mut cmd = Command::new("pdftotext");
    cmd.arg("-enc").arg("UTF-8");
    if let Some(f) = first_page {
        cmd.arg("-f").arg(f.to_string());
    }
    if let Some(l) = last_page {
        cmd.arg("-l").arg(l.to_string());
    }
    let output = cmd.arg(path).arg("-").output().ok()?;
    if output.status.success() {
        Some(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        None
    }
}

#[cfg(feature = "cli")]
fn extract_pdf_text(path: &Path, page_count: Option<usize>) -> Option<String> {
    // For massive textbooks / manuals (>80 pages), extract the front matter (title, authors,
    // ISBN/DOI, preface) and back matter (bibliography/references) instead of hundreds of body
    // pages — cuts 800-page textbook extraction from ~4.5s down to ~0.25s with no loss of
    // bibliographic metadata.
    if let Some(pages) = page_count {
        if pages > 80 {
            let head = run_pdftotext_range(path, Some(1), Some(15)).unwrap_or_default();
            let tail_start = pages.saturating_sub(39).max(16);
            let tail = run_pdftotext_range(path, Some(tail_start), Some(pages)).unwrap_or_default();
            let combined = format!("{head}\n\n{tail}");
            if !combined.trim().is_empty() {
                return Some(combined);
            }
        }
    }
    run_pdftotext_range(path, None, None)
}

#[cfg(feature = "cli")]
fn extract_pdf_info(path: &Path) -> (Option<String>, Vec<String>, Vec<String>, Option<usize>) {
    let Ok(output) = Command::new("pdfinfo").arg(path).output() else {
        return (None, Vec::new(), Vec::new(), None);
    };
    if !output.status.success() {
        return (None, Vec::new(), Vec::new(), None);
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut title = None;
    let mut authors = Vec::new();
    let mut keywords = Vec::new();
    let mut pages = None;
    for line in stdout.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            match k.trim() {
                "Title" => title = Some(v.to_string()),
                "Author" => parse_author_string(v, &mut authors),
                "Pages" => pages = v.parse::<usize>().ok(),
                "Keywords" | "Subject" => {
                    for part in v.split([',', ';']) {
                        let p = part.trim();
                        if !p.is_empty() && p.len() <= 40 {
                            keywords.push(p.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
    }
    (title, authors, keywords, pages)
}

fn is_plausible_title(t: &str) -> bool {
    let trimmed = t.trim();
    if trimmed.len() < 5 || trimmed.len() > 160 {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.ends_with(".pdf")
        || lower.ends_with(".dvi")
        || lower.ends_with(".tex")
        || lower.starts_with("microsoft word")
        || lower.starts_with("microsoft powerpoint")
        || lower.contains("pdf.js")
        || lower == "untitled"
        || lower == "document"
        || lower == "paper"
        || lower == "slides"
    {
        return false;
    }
    true
}

fn push_clean_author(raw: &str, out: &mut Vec<String>) {
    let p = trim_quotes(raw).trim();
    if p.is_empty() {
        return;
    }
    // Normalize single "Last, First" (BibTeX/YAML author form) -> "First Last"
    let normalized = if let Some((last, first)) = p.split_once(',') {
        let last = last.trim();
        let first = first.trim();
        if !last.is_empty() && !first.is_empty() && !first.contains(',') {
            format!("{first} {last}")
        } else {
            p.to_string()
        }
    } else {
        p.to_string()
    };
    let clean = normalized
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let lower = clean.to_lowercase();
    if clean.chars().count() >= 3
        && clean.chars().count() <= 60
        && clean.chars().any(|c| c.is_alphabetic())
        && !clean.contains('@')
        && !lower.contains("university")
        && !lower.contains("institute")
    {
        out.push(clean);
    }
}

fn parse_author_string(raw: &str, out: &mut Vec<String>) {
    let trimmed = trim_quotes(raw).trim();
    if trimmed.is_empty() {
        return;
    }
    // Standard BibTeX / semicolon / ampersand delimiter mode: split on " and " / ";" / " & "
    // BEFORE looking at commas so "Last, First and Last2, First2" stays intact!
    let has_explicit_delim = trimmed.contains(';')
        || trimmed.contains(" and ")
        || trimmed.contains(" AND ")
        || trimmed.contains(" & ");
    if has_explicit_delim {
        let unified = trimmed
            .replace(" AND ", ";")
            .replace(" and ", ";")
            .replace(" & ", ";");
        for part in unified.split(';') {
            push_clean_author(part, out);
        }
        return;
    }

    // No " and " / ";" / " & ": distinguish single "Last, First" from "First Last, First2 Last2"
    let comma_parts: Vec<&str> = trimmed
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if comma_parts.len() == 2 {
        let left_words = comma_parts[0].split_whitespace().count();
        let right_words = comma_parts[1].split_whitespace().count();
        // Single "Last, First [Middle]" has 1 surname token (or "de la Last") on the left
        // and 1-2 given-name tokens on the right; whereas "Ashish Vaswani, Noam Shazeer" has 2+ words on left.
        let left_has_particle = comma_parts[0]
            .split_whitespace()
            .next()
            .map(|w| matches!(w.to_ascii_lowercase().as_str(), "de" | "del" | "da" | "di" | "la" | "le" | "van" | "von" | "st."))
            .unwrap_or(false);
        if (left_words == 1 || (left_words <= 3 && left_has_particle)) && right_words <= 2 {
            push_clean_author(trimmed, out);
            return;
        }
    }

    for part in comma_parts {
        push_clean_author(part, out);
    }
}

fn infer_pdf_authors_from_text(first_page: &str, title: &str, out: &mut Vec<String>) {
    let title_lower = title.to_lowercase();
    let title_prefix: String = title_lower.chars().take(20).collect();
    let mut past_title = title_prefix.is_empty();
    for line in first_page.lines().take(28) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_lowercase();
        if lower.starts_with("abstract") || lower.starts_with("1. introduction") || lower == "introduction" {
            break;
        }
        if !past_title {
            if lower.contains(&title_prefix) {
                past_title = true;
            }
            continue;
        }
        if trimmed.contains('@')
            || lower.contains("university")
            || lower.contains("department")
            || lower.contains("institute")
            || lower.contains("laboratory")
            || lower.contains("http")
            || lower.contains("proceedings")
            || trimmed.chars().count() > 110
        {
            continue;
        }
        // Heuristic: author line contains capitalized names (e.g. "Ashish Vaswani, Noam Shazeer")
        let cap_words = trimmed
            .split_whitespace()
            .filter(|w| w.chars().next().map(|c| c.is_uppercase()).unwrap_or(false))
            .count();
        let total_words = trimmed.split_whitespace().count();
        if total_words >= 2 && cap_words * 2 >= total_words {
            parse_author_string(trimmed, out);
            if out.len() >= 6 {
                break;
            }
        }
    }
}

fn infer_pdf_title_from_text(text: &str) -> Option<String> {
    for line in text.lines().take(24) {
        let trimmed = line.trim();
        if trimmed.len() < 8 || trimmed.len() > 140 {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("arxiv:")
            || lower.starts_with("preprint")
            || lower.starts_with("published as")
            || lower.starts_with("proceedings")
            || lower.starts_with("http")
            || trimmed.contains('@')
        {
            continue;
        }
        if trimmed.chars().filter(|c| c.is_alphabetic()).count() >= 6 {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn extract_keywords_lines(text: &str, tags: &mut Vec<String>) {
    let re = keywords_line_regex();
    for cap in re.captures_iter(text) {
        if let Some(m) = cap.get(1) {
            let line = m.as_str().trim();
            for part in line.split([',', ';', '·', '•', '|']) {
                if let Some(t) = normalize_research_tag(part) {
                    tags.push(t);
                }
            }
        }
    }
}

fn extract_citekey_links(text: &str, self_ids: &HashSet<String>, links: &mut Vec<RawLink>) {
    // Bracketed Pandoc citations: [@vaswani2017; @he2016deep, p. 4]
    let bracket_re = pandoc_bracket_cite_regex();
    let key_re = citekey_token_regex();
    for cap in bracket_re.captures_iter(text) {
        if let Some(inner) = cap.get(1) {
            for kcap in key_re.captures_iter(inner.as_str()) {
                if let Some(km) = kcap.get(1) {
                    let key = km.as_str().trim();
                    let norm = format!("cite:{}", key.to_ascii_lowercase());
                    if !self_ids.contains(&norm) {
                        links.push(RawLink {
                            target: key.to_string(),
                            display: Some(format!("@{key}")),
                            kind: RawLinkKind::Citation,
                        });
                    }
                }
            }
        }
    }
}

fn extract_doi_and_arxiv_links(text: &str, self_ids: &HashSet<String>, links: &mut Vec<RawLink>) {
    for cap in doi_regex().captures_iter(text) {
        if let Some(m) = cap.get(0) {
            if let Some(doi) = normalize_doi(m.as_str()) {
                let canonical = format!("doi:{doi}");
                if !self_ids.contains(&canonical) {
                    links.push(RawLink {
                        target: canonical,
                        display: Some(format!("DOI:{doi}")),
                        kind: RawLinkKind::Citation,
                    });
                }
            }
        }
    }

    for cap in arxiv_regex().captures_iter(text) {
        if let Some(m) = cap.get(1) {
            let id = strip_arxiv_version(m.as_str());
            let canonical = format!("arxiv:{id}");
            if !self_ids.contains(&canonical) {
                links.push(RawLink {
                    target: canonical,
                    display: Some(format!("arXiv:{id}")),
                    kind: RawLinkKind::Citation,
                });
            }
        }
    }
}

/// Normalizes form-feeds (`\x0c`) and CRLF so `pdftotext` page breaks never break
/// heading detection, and locates all genuine References / Bibliography sections
/// (filtering out Table of Contents matches and table column headers, with an
/// APS/RevTeX no-heading `[1] ... [2] ... [3]` fallback).
fn extract_references_sections(text: &str) -> Vec<String> {
    let normalized = text.replace("\r\n", "\n").replace('\x0c', "\n\n");
    let re = references_heading_regex();
    let mut candidates: Vec<(usize, usize, i32)> = Vec::new();

    for m in re.find_iter(&normalized) {
        let heading = m.as_str().trim();
        let win_end = floor_char_boundary(&normalized, (m.end() + 3200).min(normalized.len()));
        let window = &normalized[m.end()..win_end];
        let score = score_references_window(window);
        // Reject bare all-lowercase "references" unless the following text is unmistakably a bibliography
        let is_all_lower = heading == heading.to_lowercase() && heading.chars().any(|c| c.is_alphabetic());
        if is_all_lower && score < 40 {
            continue;
        }
        if score >= 14 {
            candidates.push((m.start(), m.end(), score));
        }
    }

    // Fallback for short Markdown notes or clean test snippets whose References section has only 1-2 items
    if candidates.is_empty() {
        if let Some(m) = re.find_iter(&normalized).last() {
            let win_end = floor_char_boundary(&normalized, (m.end() + 1500).min(normalized.len()));
            let window = &normalized[m.end()..win_end];
            if !is_toc_or_table_window(window) && window.trim().len() >= 12 {
                candidates.push((m.start(), m.end(), 10));
            }
        }
    }

    // Fallback for APS / Physical Review (RevTeX) papers that omit a "References" heading entirely
    // and jump straight from a horizontal rule to "[1] Author, Title, Phys. Rev. ..."
    if candidates.is_empty() {
        let start_search = floor_char_boundary(&normalized, normalized.len() / 6);
        let tail = &normalized[start_search..];
        let br1 = bracket_one_start_regex();
        for m in br1.find_iter(tail) {
            let abs_pos = start_search + m.start();
            let win_end = floor_char_boundary(&normalized, (abs_pos + 3500).min(normalized.len()));
            let win = &normalized[abs_pos..win_end];
            if bracket_two_start_regex().is_match(win) && bracket_three_start_regex().is_match(win) {
                candidates.push((abs_pos, abs_pos, 100));
                break;
            }
        }
    }

    if candidates.is_empty() {
        return Vec::new();
    }

    // If multiple candidates exist, drop early low-scoring false matches (e.g., TOC/survey tables)
    if candidates.len() > 1 {
        let min_pos = normalized.len() / 4;
        let filtered: Vec<_> = candidates
            .iter()
            .copied()
            .filter(|&(start, _, score)| start >= min_pos || score >= 50)
            .collect();
        if !filtered.is_empty() {
            candidates = filtered;
        }
    }

    let mut sections = Vec::with_capacity(candidates.len() + 1);

    // 2-column PDF column-order recovery: `pdftotext` sometimes emits the right-column
    // numbered references (e.g., `[14]..[38]` or `[4]..[17]`) immediately BEFORE the
    // left-column `References` heading. Recover any contiguous sequential `[N]` block
    // located right before the first `References` heading in the back 2/3 of the paper.
    if let Some(&(first_start, _, _)) = candidates.first() {
        let min_back = floor_char_boundary(&normalized, normalized.len() / 3);
        if first_start > min_back + 200 {
            let scan_start = floor_char_boundary(
                &normalized,
                first_start.saturating_sub(32_000).max(min_back),
            );
            if let Some(pre_slice) = find_preceding_bracket_ref_run(&normalized[scan_start..first_start]) {
                sections.push(pre_slice.to_string());
            }
        }
    }

    for (idx, &(_, end, _)) in candidates.iter().enumerate() {
        let next_start = candidates
            .get(idx + 1)
            .map(|&(s, _, _)| s)
            .unwrap_or(normalized.len());
        if end < next_start {
            sections.push(normalized[end..next_start].to_string());
        }
    }
    sections
}

/// Finds a trailing contiguous sequential `[N]` reference block (e.g. `[14]..[38]`)
/// emitted before a `References` heading due to 2-column PDF stream ordering.
fn find_preceding_bracket_ref_run(prefix: &str) -> Option<&str> {
    let re = multiline_bracket_num_regex();
    let hits: Vec<(usize, u32)> = re
        .captures_iter(prefix)
        .filter_map(|cap| {
            let full = cap.get(0)?;
            let n = cap.get(1)?.as_str().parse::<u32>().ok()?;
            if (1..=600).contains(&n) {
                Some((full.start(), n))
            } else {
                None
            }
        })
        .collect();
    if hits.len() < 3 {
        return None;
    }

    // Walk backward from the last hit to find the earliest start of a dense sequential run
    // ending close to the References heading (within 2,600 chars of the end of prefix).
    let &(last_pos, _) = hits.last()?;
    if prefix.len().saturating_sub(last_pos) > 2600 {
        return None;
    }

    let mut run_start_idx = hits.len() - 1;
    let mut seq_links = 0usize;
    for i in (0..hits.len() - 1).rev() {
        let (pos_a, n_a) = hits[i];
        let (pos_b, n_b) = hits[i + 1];
        let gap = pos_b.saturating_sub(pos_a);
        let monotonic = n_b > n_a && n_b <= n_a + 6;
        if monotonic && gap <= 2600 {
            run_start_idx = i;
            seq_links += 1;
        } else {
            break;
        }
    }

    if seq_links >= 2 {
        let start_pos = hits[run_start_idx].0;
        let slice = &prefix[start_pos..];
        if year_regex().find_iter(slice).count() >= 2 {
            return Some(slice);
        }
    }
    None
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn is_toc_or_table_window(window: &str) -> bool {
    let lines: Vec<&str> = window
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(20)
        .collect();
    if lines.is_empty() {
        return true;
    }
    // Detached number columns (MDPI "1.\n2.\n3." or LIPIcs "1\n2\n3") are real bibliographies!
    let leading_seq_nums = lines
        .iter()
        .take(6)
        .filter(|l| is_standalone_index_line(l))
        .count();
    if leading_seq_nums >= 3 {
        return false;
    }
    // Table of Contents signature right after "References"
    if lines.iter().take(5).any(|l| {
        let low = l.to_ascii_lowercase();
        low == "supplemental material"
            || low == "supplementary material"
            || low.starts_with("a. outline of")
            || low.starts_with("table of contents")
    }) {
        return true;
    }
    // Survey comparison table header signature
    if lines.iter().take(8).any(|&l| {
        l.contains("Ours (Theorem") || l.contains("Iterationsa") || l == "Ratea" || l == "Assumption"
    }) {
        return true;
    }
    let long_lines = lines.iter().filter(|l| l.chars().count() >= 45).count();
    let years = year_regex().find_iter(window).count();
    let has_markers = bracket_one_start_regex().is_match(window)
        || dot_one_start_regex().is_match(window)
        || lines.iter().take(6).any(|l| l.starts_with("- ") || l.starts_with("* "));
    if !has_markers && long_lines <= 1 && years <= 1 {
        return true;
    }
    false
}

fn score_references_window(window: &str) -> i32 {
    if is_toc_or_table_window(window) {
        return 0;
    }
    let mut score = 0i32;
    let years = year_regex().find_iter(window).count();
    score += (years.min(30) as i32) * 2;

    if bracket_one_start_regex().is_match(window) {
        score += 35;
    }
    if bracket_two_start_regex().is_match(window) {
        score += 20;
    }
    // Also recognize 2-column PDFs where the text right after "References" starts at [8], [9], [10]...
    let seq_brackets: Vec<u32> = multiline_bracket_num_regex()
        .captures_iter(window)
        .filter_map(|c| c.get(1)?.as_str().parse::<u32>().ok())
        .take(12)
        .collect();
    if seq_brackets.len() >= 3 && seq_brackets.windows(2).any(|w| w[1] > w[0] && w[1] <= w[0] + 4) {
        score += 40;
    }
    if dot_one_start_regex().is_match(window) && dot_two_start_regex().is_match(window) {
        score += 35;
    }
    if detached_seq_start_regex().is_match(window) {
        score += 35;
    }
    let alpha_hits = window
        .lines()
        .take(40)
        .filter(|l| is_alpha_bracket_start(l.trim()))
        .count();
    if alpha_hits >= 3 {
        score += 35;
    }
    let bullet_hits = window
        .lines()
        .take(20)
        .filter(|l| {
            let t = l.trim();
            t.starts_with("- ") || t.starts_with("* ") || t.starts_with("• ")
        })
        .count();
    if bullet_hits >= 2 {
        score += 25;
    }
    let bib_tokens = bib_keyword_regex().find_iter(window).count();
    score += (bib_tokens.min(25) as i32) * 3;
    score
}

fn is_standalone_index_line(s: &str) -> bool {
    let trimmed = s.trim().trim_end_matches('.');
    !trimmed.is_empty() && trimmed.len() <= 3 && trimmed.chars().all(|c| c.is_ascii_digit())
}

fn is_standalone_page_number(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty() && t.len() <= 6 && t.chars().all(|c| c.is_ascii_digit())
}

fn is_running_footer_or_header(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    if lower == "usenix association"
        || lower == "frontiersin.org"
        || lower.starts_with("page ") && lower.contains(" of ")
        || lower.starts_with("volume ") && lower.len() <= 24
        || lower.starts_with("connotas.")
        || lower.starts_with("núm. ")
        || lower.starts_with("issn ")
        || lower.starts_with("© ")
        || lower.contains("usenix symposium on ")
        || lower.contains("creative commons attribution")
        || lower.starts_with("plos one |")
        || lower.starts_with("plos computational biology |")
    {
        return true;
    }
    false
}

fn is_alpha_bracket_start(trimmed: &str) -> bool {
    let Some(cap) = alpha_bracket_start_regex().captures(trimmed) else {
        return false;
    };
    let Some(inner) = cap.get(1) else {
        return false;
    };
    let low = inner.as_str().trim().to_ascii_lowercase();
    !matches!(
        low.as_str(),
        "online"
            | "crossref"
            | "pubmed"
            | "google scholar"
            | "n.d."
            | "pdf"
            | "mask"
            | "cls"
            | "sep"
            | "pad"
            | "unk"
            | "url"
            | "code"
            | "data"
            | "note"
            | "sic"
    )
}

fn parse_numeric_bracket(trimmed: &str) -> Option<u32> {
    let cap = numeric_bracket_start_regex().captures(trimmed)?;
    cap.get(1)?.as_str().parse::<u32>().ok()
}

fn parse_inline_dot_number(trimmed: &str) -> Option<u32> {
    let cap = inline_dot_num_regex().captures(trimmed)?;
    let n = cap.get(1)?.as_str().parse::<u32>().ok()?;
    if (1..=600).contains(&n) {
        Some(n)
    } else {
        None
    }
}

fn parse_standalone_dot_number(trimmed: &str) -> Option<u32> {
    let rest = trimmed.strip_suffix('.')?;
    if !rest.is_empty() && rest.len() <= 3 && rest.chars().all(|c| c.is_ascii_digit()) {
        let n = rest.parse::<u32>().ok()?;
        if (1..=600).contains(&n) {
            return Some(n);
        }
    }
    None
}

fn parse_paren_number(trimmed: &str) -> Option<u32> {
    let cap = paren_num_start_regex().captures(trimmed)?;
    let raw = cap.get(1).or_else(|| cap.get(2))?.as_str();
    let n = raw.parse::<u32>().ok()?;
    if (1..=600).contains(&n) {
        Some(n)
    } else {
        None
    }
}

fn is_post_references_stop_heading(trimmed: &str, prev_nonempty: &str, prev_was_blank: bool) -> bool {
    if ieee_bio_start_regex().is_match(trimmed) {
        return true;
    }
    if trimmed.chars().count() > 85 {
        return false;
    }
    let clean = trimmed.trim_start_matches('#').trim();
    if clean.ends_with('.') || clean.ends_with(',') {
        return false;
    }
    if year_regex().is_match(clean) {
        return false;
    }
    if !post_ref_stop_heading_regex().is_match(clean) {
        return false;
    }
    // Guard against stopping mid-entry on a wrapped title fragment:
    // require either a preceding blank line, a sentence/ref ending on prev line, or an unmistakable heading.
    let strong_heading = {
        let low = clean.to_ascii_lowercase();
        low == "appendix"
            || low.starts_with("appendix ")
            || low == "a appendix"
            || low == "a. appendix"
            || low.starts_with("supplementary material")
            || low.starts_with("supplemental material")
            || low.starts_with("supporting information")
            || low.starts_with("neurips paper checklist")
            || low == "acknowledgments"
            || low == "acknowledgements"
            || low == "author contributions"
            || low == "competing interests"
            || low == "conflicts of interest"
            || low == "conflict of interest"
            || low == "biographies"
            || low == "about the authors"
            || low == "ethics statement"
            || low == "broader impact"
    };
    if strong_heading {
        return true;
    }
    prev_was_blank
        || prev_nonempty.ends_with('.')
        || prev_nonempty.ends_with(')')
        || prev_nonempty.ends_with(']')
}

/// Joins a wrapped continuation line onto an accumulated reference entry while repairing
/// line-broken DOIs (`10.1093/\nrestud/rdy065`, `doi:10\n.1007/...`, `https://doi\n.org/...`),
/// broken URLs (`https:\n//...`), and line-broken hyphenated words (`representa-\ntion`).
fn append_ref_line(acc: &mut String, next: &str) {
    let next = next.trim();
    if next.is_empty() {
        return;
    }
    if acc.is_empty() {
        acc.push_str(next);
        return;
    }

    // 1. Broken URL/DOI across line breaks (no space!)
    let last_token = acc.split_whitespace().last().unwrap_or("");
    let last_tok_lower = last_token.to_ascii_lowercase();
    let in_url_or_doi = last_tok_lower.contains("http")
        || last_tok_lower.contains("doi")
        || last_tok_lower.contains("www.")
        || last_tok_lower.starts_with("10.")
        || last_tok_lower.contains("arxiv");

    if acc.ends_with('/')
        || (in_url_or_doi && (next.starts_with('.') || next.starts_with('/') || next.starts_with('-')))
        || ((acc.ends_with("http:") || acc.ends_with("https:")) && next.starts_with("//"))
        || (last_tok_lower == "10." || last_tok_lower.ends_with(":10.") || last_tok_lower == "doi:10")
            && (next.starts_with('.') || next.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false))
        || (in_url_or_doi && acc.ends_with('.') && !next.contains(' ') && !next.ends_with('.'))
    {
        acc.push_str(next);
        return;
    }

    // 2. Hyphenated break at end of line
    if acc.ends_with('-') && !acc.ends_with("--") && !acc.ends_with(" -") {
        if in_url_or_doi {
            acc.push_str(next);
            return;
        }
        if next.chars().next().map(|c| c.is_ascii_lowercase()).unwrap_or(false) {
            let prefix_word = last_token.trim_end_matches('-').to_ascii_lowercase();
            let keep_hyphen = matches!(
                prefix_word.as_str(),
                "self"
                    | "pre"
                    | "non"
                    | "multi"
                    | "semi"
                    | "cross"
                    | "co"
                    | "re"
                    | "sub"
                    | "auto"
                    | "meta"
                    | "end"
                    | "real"
                    | "fine"
                    | "zero"
                    | "few"
                    | "high"
                    | "low"
                    | "open"
                    | "large"
                    | "deep"
                    | "state"
                    | "one"
                    | "two"
                    | "three"
                    | "long"
                    | "short"
                    | "task"
                    | "time"
                    | "word"
                    | "data"
                    | "model"
                    | "human"
                    | "single"
                    | "double"
                    | "first"
                    | "second"
                    | "in"
                    | "out"
                    | "on"
                    | "off"
            );
            if !keep_hyphen {
                acc.pop();
            }
            acc.push_str(next);
            return;
        }
    }

    acc.push(' ');
    acc.push_str(next);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BibMode {
    BracketNumeric,
    BracketAlpha,
    InlineDotNumeric,
    BlockDotNumeric,
    ParenNumeric,
    Bulleted,
    Unnumbered,
}

fn detect_bib_mode(lines: &[&str]) -> BibMode {
    // Only inspect the opening window of the References section so numbered lists or
    // parenthesized examples inside a later Appendix never hijack bibliography mode!
    let mut head_non_empty: Vec<&str> = Vec::with_capacity(48);
    for &raw in lines {
        let t = raw.trim();
        if t.is_empty() || is_running_footer_or_header(t) {
            continue;
        }
        if head_non_empty.len() >= 4
            && is_post_references_stop_heading(t, head_non_empty.last().copied().unwrap_or(""), false)
        {
            break;
        }
        head_non_empty.push(t);
        if head_non_empty.len() >= 48 {
            break;
        }
    }
    let non_empty = &head_non_empty;

    // 1. Bracketed numeric [1], [2], ... (or 2-column out-of-order [8], [9], [10]...)
    let mut bracks: Vec<(usize, u32)> = Vec::new();
    for (idx, l) in non_empty.iter().enumerate() {
        if let Some(n) = parse_numeric_bracket(l) {
            bracks.push((idx, n));
        }
    }
    let has_seq_bracks_near_top = bracks
        .windows(2)
        .any(|w| w[0].0 < 25 && w[1].1 > w[0].1 && w[1].1 <= w[0].1 + 5);
    if bracks.len() >= 3
        && (bracks.iter().any(|&(idx, n)| idx < 20 && n <= 3) || has_seq_bracks_near_top)
    {
        return BibMode::BracketNumeric;
    }

    // 2. Alphanumeric bracketed [ADG+ 16], [S1], [Vas17] (must appear near the top of the section)
    let alpha_count = non_empty.iter().filter(|l| is_alpha_bracket_start(l)).count();
    let alpha_near_top = non_empty
        .iter()
        .take(15)
        .any(|l| is_alpha_bracket_start(l));
    if alpha_count >= 3 && alpha_near_top {
        return BibMode::BracketAlpha;
    }

    // 3. Inline dot-numbered: "1. Author...", "2. Author..." (must start near the top)
    let mut inline_dots: Vec<(usize, u32)> = Vec::new();
    for (idx, l) in non_empty.iter().enumerate() {
        if let Some(n) = parse_inline_dot_number(l) {
            inline_dots.push((idx, n));
        }
    }
    if inline_dots.len() >= 3
        && inline_dots.iter().any(|&(idx, _)| idx < 20)
        && inline_dots.windows(2).any(|w| w[1].1 == w[0].1 + 1)
    {
        return BibMode::InlineDotNumeric;
    }

    // 4. Standalone dot-numbered: distinguish MDPI detached column ("1.\n2.\n3.") vs Block ("1.\n\nAuthor...\n\n2.\n\nAuthor...")
    let mut standalone_dots: Vec<(usize, u32)> = Vec::new();
    for (idx, l) in non_empty.iter().enumerate() {
        if let Some(n) = parse_standalone_dot_number(l) {
            standalone_dots.push((idx, n));
        }
    }
    if standalone_dots.len() >= 3
        && standalone_dots.iter().any(|&(idx, n)| idx < 20 && n == 1)
        && standalone_dots.iter().any(|&(_, n)| n == 2)
    {
        let consecutive_pairs = standalone_dots
            .windows(2)
            .filter(|w| w[1].0 == w[0].0 + 1)
            .count();
        if consecutive_pairs < 2 {
            return BibMode::BlockDotNumeric;
        }
        // Else MDPI detached column -> fall through to Unnumbered (which strips detached numbers & splits bodies)
    }

    // 5. Parenthesized numeric "(1) Author..." or "1) Author..." (must start near the top)
    let mut parens: Vec<(usize, u32)> = Vec::new();
    for (idx, l) in non_empty.iter().enumerate() {
        if let Some(n) = parse_paren_number(l) {
            parens.push((idx, n));
        }
    }
    if parens.len() >= 3
        && parens.iter().any(|&(idx, n)| idx < 20 && n == 1)
        && parens.iter().any(|&(_, n)| n == 2)
    {
        return BibMode::ParenNumeric;
    }

    // 6. Markdown bullets (- / * / •)
    let bullets = non_empty
        .iter()
        .filter(|l| l.starts_with("- ") || l.starts_with("* ") || l.starts_with("• "))
        .count();
    if bullets >= 2 && bullets * 2 >= non_empty.len().min(10) {
        return BibMode::Bulleted;
    }

    // Single or double-item [1] / 1. / - Markdown reference blocks (only when starting near the top)
    if bracks.iter().any(|&(idx, n)| idx < 8 && n <= 3) {
        return BibMode::BracketNumeric;
    }
    if inline_dots.iter().any(|&(idx, n)| idx < 8 && n == 1) {
        return BibMode::InlineDotNumeric;
    }
    if bullets >= 1 && non_empty.iter().take(6).any(|l| l.starts_with("- ") || l.starts_with("* ") || l.starts_with("• ")) {
        return BibMode::Bulleted;
    }

    BibMode::Unnumbered
}

/// Truncates any runaway unlabeled Appendix tail that slipped past stop-heading detection
/// at the end of a numbered reference entry (e.g., an Appendix starting with `Table 1:` or prose).
fn trim_runaway_entry_tail(entry: &str) -> String {
    if entry.len() <= 1400 {
        return entry.to_string();
    }
    // Look for an appendix/table/figure marker after the first 250 chars
    let start_check = floor_char_boundary(entry, 250);
    if let Some(m) = appendix_body_marker_regex().find(&entry[start_check..]) {
        return entry[..start_check + m.start()].trim().to_string();
    }
    // Cap at 1400 chars on a sentence boundary
    let cap = floor_char_boundary(entry, 1400);
    entry[..cap].trim().to_string()
}

fn line_ends_reference(prev: &str, current_acc: &str) -> bool {
    let p = prev.trim();
    if p.is_empty() {
        return false;
    }
    // Never break if previous line clearly continues mid-clause
    if p.ends_with(',')
        || p.ends_with(';')
        || p.ends_with(':')
        || p.ends_with('-')
        || p.ends_with('–')
        || p.ends_with('/')
    {
        return false;
    }
    let last_word = p.split_whitespace().last().unwrap_or("").to_ascii_lowercase();
    if matches!(
        last_word.as_str(),
        "and" | "&" | "of" | "in" | "for" | "the" | "to" | "on" | "with" | "from" | "by" | "at" | "a" | "an" | "or"
    ) {
        return false;
    }

    if ref_line_strong_end_regex().is_match(p) {
        return true;
    }
    // Otherwise: ends with sentence period (not a common abbreviation or single initial)
    // AND the accumulated entry already has a year/DOI/arXiv/URL.
    if p.ends_with('.') && !trailing_abbrev_regex().is_match(p) {
        if year_regex().is_match(current_acc)
            || current_acc.contains("doi")
            || current_acc.contains("DOI")
            || current_acc.contains("arXiv")
            || current_acc.contains("arxiv")
            || current_acc.contains("http")
        {
            return true;
        }
    }
    false
}

fn line_starts_new_author_entry(line: &str) -> bool {
    let s = line.trim();
    if s.chars().count() < 6 {
        return false;
    }
    // Skip lines that obviously continue a venue, URL, or publisher
    let low = s.to_ascii_lowercase();
    if low.starts_with("in ")
        || low.starts_with("proceedings")
        || low.starts_with("conference")
        || low.starts_with("journal")
        || low.starts_with("transactions")
        || low.starts_with("international ")
        || low.starts_with("advances in")
        || low.starts_with("annual ")
        || low.starts_with("pages ")
        || low.starts_with("pp.")
        || low.starts_with("vol.")
        || low.starts_with("volume ")
        || low.starts_with("http")
        || low.starts_with("doi:")
        || low.starts_with("arxiv")
        || low.starts_with("url ")
        || low.starts_with("issn ")
        || low.starts_with("association for ")
        || low.starts_with("ieee ")
        || low.starts_with("acm ")
        || low.starts_with("springer")
        || low.starts_with("available online")
        || low.starts_with("accessed")
        || low.starts_with("preprint")
    {
        return false;
    }
    author_entry_start_regex().is_match(s)
}

fn split_single_spaced_unnumbered(lines: &[&str]) -> Vec<String> {
    let mut entries: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut prev_line = "";

    for &raw in lines {
        let s = raw.trim();
        if s.is_empty() {
            continue;
        }
        if is_standalone_index_line(s) || is_standalone_page_number(s) || is_running_footer_or_header(s) {
            continue;
        }
        if current.is_empty() {
            current.push_str(s);
            prev_line = s;
            continue;
        }
        if current.chars().count() >= 32
            && line_ends_reference(prev_line, &current)
            && line_starts_new_author_entry(s)
        {
            entries.push(std::mem::take(&mut current));
            current.push_str(s);
            prev_line = s;
        } else {
            append_ref_line(&mut current, s);
            prev_line = s;
        }
    }
    if current.chars().count() >= 20 {
        entries.push(current);
    }
    entries
}

fn parse_references_block(section: &str, self_ids: &HashSet<String>, links: &mut Vec<RawLink>) {
    let raw_lines: Vec<&str> = section.lines().collect();
    if raw_lines.is_empty() {
        return;
    }

    // Detect repeated short lines across pages inside References (running headers/footers)
    let mut line_freq: HashMap<&str, usize> = HashMap::new();
    for &line in &raw_lines {
        let t = line.trim();
        if t.len() >= 3
            && t.chars().count() <= 90
            && !is_standalone_index_line(t)
            && !t.contains("doi:")
            && !t.contains("http")
            && !t.contains("arXiv")
            && !t.starts_with('[')
        {
            *line_freq.entry(t).or_insert(0) += 1;
        }
    }
    let repeated_headers: HashSet<&str> = line_freq
        .into_iter()
        .filter(|&(_, count)| count >= 2)
        .map(|(line, _)| line)
        .collect();

    let mode = detect_bib_mode(&raw_lines);

    // Truncate at post-references stop heading (Appendix, Checklist, Biographies, etc.),
    // while guarding numbered bibliographies from stopping if the next sequential marker follows.
    let mut active_lines: Vec<&str> = Vec::with_capacity(raw_lines.len());
    let mut seen_nonempty = 0usize;
    let mut prev_nonempty = "";
    let mut prev_was_blank = true;

    for (idx, &raw) in raw_lines.iter().enumerate() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            active_lines.push("");
            prev_was_blank = true;
            continue;
        }
        if repeated_headers.contains(trimmed) || is_running_footer_or_header(trimmed) {
            continue;
        }
        if seen_nonempty >= 4 && is_post_references_stop_heading(trimmed, prev_nonempty, prev_was_blank) {
            // In numbered modes, verify no numbered reference marker resumes right below!
            let resumes_numbered = matches!(
                mode,
                BibMode::BracketNumeric | BibMode::InlineDotNumeric | BibMode::BlockDotNumeric | BibMode::ParenNumeric
            ) && raw_lines[idx + 1..]
                .iter()
                .take(12)
                .any(|l| {
                    let t = l.trim();
                    match mode {
                        BibMode::BracketNumeric => parse_numeric_bracket(t).is_some(),
                        BibMode::InlineDotNumeric => parse_inline_dot_number(t).is_some(),
                        BibMode::BlockDotNumeric => parse_standalone_dot_number(t).is_some(),
                        BibMode::ParenNumeric => parse_paren_number(t).is_some(),
                        _ => false,
                    }
                });
            if !resumes_numbered {
                break;
            }
        }
        active_lines.push(trimmed);
        seen_nonempty += 1;
        prev_nonempty = trimmed;
        prev_was_blank = false;
    }

    let mut entries: Vec<String> = Vec::new();

    match mode {
        BibMode::BracketNumeric => {
            let mut current = String::new();
            let mut started = false;
            for &line in &active_lines {
                if line.is_empty() || is_standalone_page_number(line) {
                    continue;
                }
                if parse_numeric_bracket(line).is_some() {
                    if !current.is_empty() {
                        entries.push(trim_runaway_entry_tail(&std::mem::take(&mut current)));
                    }
                    started = true;
                    current.push_str(line);
                } else if started {
                    // Stop appending runaway unlabeled Appendix prose
                    if current.len() <= 2200 {
                        append_ref_line(&mut current, line);
                    }
                }
            }
            if !current.is_empty() {
                entries.push(trim_runaway_entry_tail(&current));
            }
        }
        BibMode::BracketAlpha => {
            let mut current = String::new();
            let mut started = false;
            for &line in &active_lines {
                if line.is_empty() || is_standalone_page_number(line) {
                    continue;
                }
                if is_alpha_bracket_start(line) {
                    if !current.is_empty() {
                        entries.push(trim_runaway_entry_tail(&std::mem::take(&mut current)));
                    }
                    started = true;
                    current.push_str(line);
                } else if started && current.len() <= 2200 {
                    append_ref_line(&mut current, line);
                }
            }
            if !current.is_empty() {
                entries.push(trim_runaway_entry_tail(&current));
            }
        }
        BibMode::InlineDotNumeric | BibMode::BlockDotNumeric => {
            // Handles pure inline ("1. Author"), pure block ("1.\n\nAuthor"), and mixed
            // Nature/Cell/PLOS pdftotext output where "1.".."9." are standalone and "10. Author" are inline!
            let mut current = String::new();
            let mut last_num: u32 = 0;
            for &line in &active_lines {
                if line.is_empty() {
                    continue;
                }
                if let Some(n) = parse_standalone_dot_number(line) {
                    let valid_next = (last_num == 0 && n <= 60)
                        || (n > last_num && n <= last_num + 15);
                    if valid_next {
                        if !current.is_empty() {
                            entries.push(trim_runaway_entry_tail(&std::mem::take(&mut current)));
                        }
                        last_num = n;
                        continue;
                    }
                }
                if let Some(n) = parse_inline_dot_number(line) {
                    let valid_next = (last_num == 0 && n <= 60)
                        || (n > last_num && n <= last_num + 15);
                    if valid_next {
                        if !current.is_empty() {
                            entries.push(trim_runaway_entry_tail(&std::mem::take(&mut current)));
                        }
                        last_num = n;
                        current.push_str(line);
                        continue;
                    }
                }
                if is_standalone_page_number(line) {
                    continue;
                }
                if last_num > 0 && current.len() <= 2200 {
                    append_ref_line(&mut current, line);
                }
            }
            if !current.is_empty() {
                entries.push(trim_runaway_entry_tail(&current));
            }
        }
        BibMode::ParenNumeric => {
            let mut current = String::new();
            let mut last_num: u32 = 0;
            for &line in &active_lines {
                if line.is_empty() || is_standalone_page_number(line) {
                    continue;
                }
                if let Some(n) = parse_paren_number(line) {
                    let valid_next = (last_num == 0 && n <= 5)
                        || (n > last_num && n <= last_num + 15);
                    if valid_next {
                        if !current.is_empty() {
                            entries.push(trim_runaway_entry_tail(&std::mem::take(&mut current)));
                        }
                        last_num = n;
                        current.push_str(line);
                        continue;
                    }
                }
                if last_num > 0 && current.len() <= 2200 {
                    append_ref_line(&mut current, line);
                }
            }
            if !current.is_empty() {
                entries.push(trim_runaway_entry_tail(&current));
            }
        }
        BibMode::Bulleted => {
            let mut current = String::new();
            for &line in &active_lines {
                if line.is_empty() {
                    if !current.is_empty() {
                        entries.push(std::mem::take(&mut current));
                    }
                    continue;
                }
                if (line.starts_with("- ") || line.starts_with("* ") || line.starts_with("• "))
                    && !current.is_empty()
                {
                    entries.push(std::mem::take(&mut current));
                }
                append_ref_line(&mut current, line);
            }
            if !current.is_empty() {
                entries.push(current);
            }
        }
        BibMode::Unnumbered => {
            // Group into blank-line-separated paragraphs (stripping standalone index/page numbers)
            let mut paragraphs: Vec<Vec<&str>> = Vec::new();
            let mut cur_para: Vec<&str> = Vec::new();
            for &line in &active_lines {
                if line.is_empty() {
                    if !cur_para.is_empty() {
                        paragraphs.push(std::mem::take(&mut cur_para));
                    }
                    continue;
                }
                if is_standalone_index_line(line) || is_standalone_page_number(line) {
                    continue;
                }
                cur_para.push(line);
            }
            if !cur_para.is_empty() {
                paragraphs.push(cur_para);
            }

            // Decide if entries are blank-line separated (Frontiers, PLOS ONE) vs single-spaced
            // (JMLR, ICML/PMLR, NeurIPS, ACL/EMNLP, MDPI bodies, LIPIcs bodies, Econometrics)
            let substantive_paras: Vec<&Vec<&str>> = paragraphs
                .iter()
                .filter(|p| {
                    let joined = p.join(" ");
                    joined.chars().count() >= 30
                        && (year_regex().is_match(&joined)
                            || joined.contains("doi")
                            || joined.contains("http")
                            || joined.contains("arXiv"))
                })
                .collect();
            let avg_lines_per_para = if substantive_paras.is_empty() {
                99.0
            } else {
                substantive_paras.iter().map(|p| p.len()).sum::<usize>() as f64
                    / substantive_paras.len() as f64
            };

            if substantive_paras.len() >= 3 && avg_lines_per_para <= 5.5 {
                // Blank-line separated bibliography (merge orphan fragments & split any merged multi-entry blocks)
                for para in paragraphs {
                    if para.len() >= 6 {
                        entries.extend(split_single_spaced_unnumbered(&para));
                        continue;
                    }
                    let mut joined = String::new();
                    for l in &para {
                        append_ref_line(&mut joined, l);
                    }
                    let trimmed = joined.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    // If this tiny block is clearly a continuation (URL/DOI/pages/lowercase start), merge into previous
                    let is_continuation = !entries.is_empty()
                        && (trimmed.len() < 28
                            || trimmed.starts_with("http")
                            || trimmed.starts_with("doi:")
                            || trimmed.starts_with("DOI:")
                            || trimmed.starts_with("arXiv:")
                            || trimmed.starts_with("pp.")
                            || trimmed.starts_with("pages ")
                            || trimmed
                                .chars()
                                .next()
                                .map(|c| c.is_lowercase())
                                .unwrap_or(false));
                    if is_continuation {
                        if let Some(last) = entries.last_mut() {
                            append_ref_line(last, trimmed);
                        }
                    } else {
                        entries.push(joined);
                    }
                }
            } else {
                // Single-spaced unnumbered bibliography (or MDPI / LIPIcs detached-column bodies)
                entries = split_single_spaced_unnumbered(&active_lines);
            }
        }
    }

    for entry in entries {
        push_reference_entry(&entry, self_ids, links);
    }
}

fn push_reference_entry(entry: &str, self_ids: &HashSet<String>, links: &mut Vec<RawLink>) {
    let cleaned = strip_ref_item_prefix(entry.trim());
    if cleaned.len() < 4 {
        return;
    }

    // Strip wikilink wrappers if present (already handled by markdown parser)
    if cleaned.starts_with("[[") && cleaned.ends_with("]]") {
        let inner = cleaned.trim_start_matches("[[").trim_end_matches("]]").trim();
        if !inner.is_empty() {
            links.push(RawLink {
                target: inner.to_string(),
                display: None,
                kind: RawLinkKind::Citation,
            });
        }
        return;
    }

    // 1. Prefer DOI if present inside this reference entry (repairing any line-break spaces)
    if let Some(doi) = find_first_doi(&cleaned) {
        let canonical = format!("doi:{doi}");
        if !self_ids.contains(&canonical) {
            let label = build_friendly_ref_label(&cleaned)
                .unwrap_or_else(|| format!("DOI:{doi}"));
            links.push(RawLink {
                target: canonical,
                display: Some(label),
                kind: RawLinkKind::Citation,
            });
        }
        return;
    }

    // 2. Next prefer arXiv ID if present
    if let Some(arxiv_id) = find_first_arxiv_id(&cleaned) {
        let canonical = format!("arxiv:{arxiv_id}");
        if !self_ids.contains(&canonical) {
            let label = build_friendly_ref_label(&cleaned)
                .unwrap_or_else(|| format!("arXiv:{arxiv_id}"));
            links.push(RawLink {
                target: canonical,
                display: Some(label),
                kind: RawLinkKind::Citation,
            });
        }
        return;
    }

    // 3. Single @citekey token (e.g. YAML `references: [vaswani2017, he2016]`)
    if !cleaned.contains(' ') {
        let key = cleaned.trim_start_matches('@');
        if !key.is_empty() && !self_ids.contains(&format!("cite:{}", key.to_ascii_lowercase())) {
            links.push(RawLink {
                target: key.to_string(),
                display: Some(key.to_string()),
                kind: RawLinkKind::Citation,
            });
        }
        return;
    }

    // 4. Canonical title(+year) fingerprint so different citation styles merge onto one shared source!
    if let Some((canonical_key, display_label)) = canonicalize_bib_reference(&cleaned) {
        if !self_ids.contains(&canonical_key) {
            links.push(RawLink {
                target: canonical_key,
                display: Some(display_label),
                kind: RawLinkKind::Citation,
            });
        }
        return;
    }

    // 5. Fallback for short software/URL references (e.g. "[1] Akka. https://akka.io/.")
    if let Some((canonical_key, display_label)) = canonicalize_url_reference(&cleaned) {
        if !self_ids.contains(&canonical_key) {
            links.push(RawLink {
                target: canonical_key,
                display: Some(display_label),
                kind: RawLinkKind::Citation,
            });
        }
    }
}

fn strip_ref_item_prefix(entry: &str) -> String {
    let s = ref_item_start_regex().replace(entry, "").trim().to_string();
    if is_alpha_bracket_start(&s) {
        alpha_bracket_start_regex().replace(&s, "").trim().to_string()
    } else {
        s
    }
}

fn canonicalize_url_reference(entry: &str) -> Option<(String, String)> {
    let url_m = url_token_regex().find(entry)?;
    let url = url_m.as_str().trim_end_matches(['.', ',', ';', ')', ']']);
    let without_proto = url
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("www.")
        .trim_end_matches('/');
    let slug: String = without_proto
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|p| !p.is_empty())
        .take(6)
        .collect::<Vec<_>>()
        .join("-");
    if slug.len() < 4 {
        return None;
    }
    let before_url = entry[..url_m.start()].trim().trim_end_matches(['.', ',', ':', ' ']);
    let label = if before_url.chars().count() >= 3 && before_url.chars().count() <= 48 {
        truncate_title(before_url, 38)
    } else {
        truncate_title(without_proto, 38)
    };
    Some((format!("ref:url:{slug}"), label))
}

/// Extracts a stable canonical key (`ref:<year>:<title_slug>` or `ref:title:<title_slug>`)
/// and readable label from a raw academic reference string so two papers citing the same
/// work in IEEE, APA, ACM, or plain formats link to the exact same shared source node.
fn canonicalize_bib_reference(entry: &str) -> Option<(String, String)> {
    let year = extract_first_year(entry);
    let title = extract_title_from_ref_entry(entry)?;
    let slug = normalized_title_slug(&title)?;

    let key = match &year {
        Some(yr) => format!("ref:{yr}:{slug}"),
        None => format!("ref:title:{slug}"),
    };

    let author_hint = extract_first_surname(entry);
    let label = match (author_hint, year) {
        (Some(surname), Some(yr)) => format!("{surname} ({yr}): {}", truncate_title(&title, 140)),
        (None, Some(yr)) => format!("({yr}) {}", truncate_title(&title, 140)),
        _ => truncate_title(&title, 150),
    };

    Some((key, label))
}

fn build_friendly_ref_label(entry: &str) -> Option<String> {
    canonicalize_bib_reference(entry).map(|(_, label)| label)
}

/// Splits a bibliography entry on sentence-ending periods (`. `) WITHOUT splitting after
/// single-letter author initials (`A.`, `J.-C.`), `vs.`, `e.g.`, `Proc.`, etc., while
/// cleanly splitting AFTER `et al.` so the author list stays in segment 0 and the title in segment 1!
fn split_bib_sentences(entry: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = entry.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;

    while i + 1 < bytes.len() {
        let is_delim = (bytes[i] == b'.' || bytes[i] == b'?' || bytes[i] == b'!')
            && bytes[i + 1] == b' ';
        if is_delim {
            let seg_before = &entry[start..i];
            let skip_split = if bytes[i] == b'.' {
                let last_word = seg_before
                    .split(|c: char| c.is_whitespace() || c == ',' || c == ';' || c == '(' || c == '-')
                    .last()
                    .unwrap_or("");
                let is_single_initial = last_word.chars().count() == 1
                    && last_word.chars().next().map(|c| c.is_uppercase()).unwrap_or(false);
                // Distinguish Vancouver/PLOS trailing author initial ("Watson M, Warr A. Title...")
                // from a Western leading initial ("A. Vaswani").
                let is_vancouver_trailing_initial = if is_single_initial {
                    let ws: Vec<&str> = seg_before.split_whitespace().collect();
                    let prev_tok = if ws.len() >= 2 { ws[ws.len() - 2] } else { "" };
                    let prev_is_surname = prev_tok.chars().count() >= 2
                        && !prev_tok.ends_with([',', ';', '.'])
                        && prev_tok
                            .chars()
                            .next()
                            .map(|c| c.is_uppercase())
                            .unwrap_or(false)
                        && !matches!(prev_tok.to_ascii_lowercase().as_str(), "and" | "de" | "van" | "von");
                    let rest_after = entry[i + 2..].trim_start();
                    let rest_looks_like_title = seg_before.contains(',')
                        || rest_after.contains(';')
                        || rest_after.contains(':')
                        || rest_after
                            .split(['.', ';'])
                            .next()
                            .map(|s| s.split_whitespace().count() >= 4)
                            .unwrap_or(false);
                    prev_is_surname && rest_looks_like_title
                } else {
                    false
                };
                // Check if two-letter fused initials like "C.C." or "J.E."
                let is_dotted_initial = last_word.len() >= 3
                    && last_word.chars().enumerate().all(|(idx, c)| {
                        if idx % 2 == 0 {
                            c.is_uppercase()
                        } else {
                            c == '.'
                        }
                    });
                let low = last_word.to_ascii_lowercase();
                let is_non_ending_abbrev = matches!(
                    low.as_str(),
                    "vs" | "e.g"
                        | "i.e"
                        | "dr"
                        | "mr"
                        | "mrs"
                        | "ms"
                        | "st"
                        | "no"
                        | "vol"
                        | "pp"
                        | "ed"
                        | "eds"
                        | "proc"
                        | "conf"
                        | "int"
                        | "trans"
                        | "soc"
                        | "univ"
                        | "dept"
                        | "rep"
                        | "tech"
                        | "art"
                        | "fig"
                        | "eq"
                        | "jan"
                        | "feb"
                        | "mar"
                        | "apr"
                        | "jun"
                        | "jul"
                        | "aug"
                        | "sep"
                        | "sept"
                        | "oct"
                        | "nov"
                        | "dec"
                        | "jr"
                        | "sr"
                );
                // Note: do NOT skip after "et al." or Vancouver trailing initial "Surname I."
                (is_single_initial && !is_vancouver_trailing_initial)
                    || is_dotted_initial
                    || is_non_ending_abbrev
            } else {
                false
            };

            if !skip_split {
                let piece = entry[start..=i].trim().trim_end_matches('.');
                if !piece.is_empty() {
                    out.push(piece);
                }
                start = i + 2;
                i += 2;
                continue;
            }
        }
        i += 1;
    }
    let tail = entry[start..].trim().trim_end_matches('.');
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

fn is_likely_venue_or_meta_segment(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.starts_with("in ")
        || lower.starts_with("in:")
        || lower.starts_with("proceedings")
        || lower.starts_with("proc.")
        || lower.starts_with("http")
        || lower.starts_with("www.")
        || lower.starts_with("doi:")
        || lower.starts_with("arxiv")
        || lower.starts_with("corr ")
        || lower.starts_with("accessed")
        || lower.starts_with("available online")
        || lower.starts_with("retrieved ")
        || lower.starts_with("url ")
        || lower.starts_with("issn ")
        || lower.starts_with("isbn ")
        || lower.starts_with("pp.")
        || lower.starts_with("pages ")
        || lower.starts_with("vol.")
        || lower.starts_with("volume ")
        || lower.starts_with("ieee ")
        || lower.starts_with("acm ")
        || lower.starts_with("springer")
        || lower.starts_with("association for computational linguistics")
        || lower.starts_with("advances in neural information")
        || lower.starts_with("international conference on ")
        || lower.starts_with("journal of ")
        || lower.starts_with("transactions on ")
        || lower.starts_with("neural information processing")
        || lower.starts_with("technical report")
        || lower.starts_with("phd thesis")
        || lower.starts_with("master's thesis")
        || lower.starts_with("m.s. thesis")
        || lower == "[n.d.]"
        || lower == "n.d"
        || s.chars().all(|c| c.is_ascii_digit() || c == 'a' || c == 'b' || c == 'c')
}

fn is_likely_author_segment(s: &str) -> bool {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.ends_with("et al") || trimmed.ends_with("et al.") || trimmed.ends_with(", editor") || trimmed.ends_with(", editors") {
        return true;
    }
    // High density of commas and single-letter initials (e.g. "Y. Bengio, P. Simard, and P. Frasconi")
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    if words.is_empty() {
        return true;
    }
    let initials = words
        .iter()
        .filter(|w| {
            let clean = w.trim_matches([',', ';', '.']);
            clean.len() == 1 && clean.chars().next().map(|c| c.is_uppercase()).unwrap_or(false)
        })
        .count();
    let commas = trimmed.matches(',').count() + trimmed.matches(';').count();
    if initials >= 2 && (commas >= 1 || words.len() <= 6) {
        return true;
    }
    // Small-caps spaced surnames like "C HEN , T., L I , M."
    if commas >= 2 && initials * 3 >= words.len() {
        return true;
    }
    false
}

fn extract_title_from_ref_entry(entry: &str) -> Option<String> {
    // 1. Quoted title: "...", “...”, ‘‘...’’ (IEEE Access), ``...'', «...», ł...” (TeX custom font)
    if let Some(cap) = quoted_title_regex().captures(entry) {
        for idx in 1..=6 {
            if let Some(m) = cap.get(idx) {
                let t = m.as_str().trim().trim_end_matches([',', '.', ';', ':']);
                if t.split_whitespace().count() >= 2 && t.chars().count() >= 6 {
                    return Some(t.to_string());
                }
            }
        }
    }

    // 2. Springer LNCS format: "Authors.: Title. In: Venue (Year)" or "et al.: Title (Year)"
    if let Some(cap) = springer_colon_title_regex().captures(entry) {
        if let Some(m) = cap.get(1) {
            let t = m
                .as_str()
                .trim()
                .trim_end_matches(['.', ',', ';'])
                .trim();
            if t.split_whitespace().count() >= 2
                && t.chars().count() >= 6
                && !is_likely_venue_or_meta_segment(t)
            {
                return Some(t.to_string());
            }
        }
    }

    // 3. Author-Year formats:
    //    - APA: Authors (2017). Title goes here. Venue...
    //    - ACL/ACM/VLDB bare year: Authors. 2018. Title goes here. Venue...
    //    - Crypto/Elsevier comma year: Authors, 2003. Title goes here. Venue...
    //    - [n.d.]: Apache Arrow. [n.d.]. Title goes here. https://...
    if let Some(m) = after_year_boundary_regex().find(entry) {
        let rest = entry[m.end()..].trim();
        let sentences = split_bib_sentences(rest);
        if let Some(&first) = sentences.first() {
            let clean = first
                .trim()
                .trim_matches(['"', '\'', '“', '”', '‘', '’', ' '])
                .trim_end_matches(['.', ',', ';']);
            // Strip trailing URL if attached without a period
            let clean = url_token_regex()
                .find(clean)
                .map(|um| clean[..um.start()].trim().trim_end_matches(['.', ',', ':']))
                .unwrap_or(clean);
            if clean.split_whitespace().count() >= 2
                && clean.chars().count() >= 6
                && !is_likely_venue_or_meta_segment(clean)
            {
                return Some(clean.to_string());
            }
        }
    }

    // 4. Author-initial-aware sentence splitting: Authors. Title. Venue, Year.
    let segments = split_bib_sentences(entry);
    if segments.len() >= 2 {
        for &seg in &segments[1..] {
            let s = seg.trim().trim_end_matches(['.', ',', ';']);
            // Strip trailing URL if attached
            let s = url_token_regex()
                .find(s)
                .map(|um| s[..um.start()].trim().trim_end_matches(['.', ',', ':']))
                .unwrap_or(s);
            let words = s.split_whitespace().count();
            if words >= 2
                && s.chars().count() >= 6
                && !is_likely_venue_or_meta_segment(s)
                && !is_likely_author_segment(s)
            {
                return Some(s.to_string());
            }
        }
        // Check segment 0 for short software/web entries like "Amazon EC2. http://aws.amazon.com/ec2."
        let first = segments[0].trim();
        let has_url_later = segments[1..]
            .iter()
            .any(|s| s.contains("http") || s.contains("www.") || s.contains(".org/") || s.contains(".com/"));
        if has_url_later
            && first.split_whitespace().count() >= 2
            && first.chars().count() >= 6
            && !is_likely_author_segment(first)
        {
            return Some(first.to_string());
        }
    }

    // 5. Comma-separated Math/Physics (AMS / Phys. Rev.) format:
    //    "F. Petrovich, N. Canosa, and R. Rossignoli, Ground-state separability..., Phys. Rev. A 105 (2022)."
    if let Some(comma_title) = extract_comma_separated_title(entry) {
        return Some(comma_title);
    }

    // 6. Plain short paper title or software citation (stripping trailing URL/Accessed clause)
    let stripped = url_token_regex()
        .find(entry)
        .map(|um| entry[..um.start()].trim().trim_end_matches(['.', ',', ':']))
        .unwrap_or(entry.trim().trim_end_matches('.'));
    if stripped.split_whitespace().count() >= 2
        && stripped.chars().count() >= 6
        && stripped.chars().count() <= 140
        && !is_likely_venue_or_meta_segment(stripped)
        && !is_likely_author_segment(stripped)
    {
        return Some(stripped.to_string());
    }

    None
}

fn extract_comma_separated_title(entry: &str) -> Option<String> {
    // If there's an " and <Author>, " clause, start scanning right after that comma
    let scan_from = if let Some(m) = and_author_comma_regex().find(entry) {
        &entry[m.end()..]
    } else if let Some((_, rest)) = entry.split_once(", ") {
        rest
    } else {
        return None;
    };

    for part in scan_from.split(", ") {
        let p = part.trim().trim_end_matches(['.', ';']);
        // Strip trailing "(2022)" if directly attached to title
        let p = trailing_year_paren_regex().replace(p, "").trim().to_string();
        if p.split_whitespace().count() >= 3
            && p.chars().count() >= 14
            && !is_likely_author_segment(&p)
            && !is_likely_venue_or_meta_segment(&p)
        {
            return Some(p);
        }
    }
    None
}

fn extract_first_surname(entry: &str) -> Option<String> {
    let prefix = entry
        .split(['(', '"', '“', '‘', '«'])
        .next()
        .unwrap_or(entry)
        .trim();
    // Collapse small-caps spaced surname like "B OUCHERON , S." -> "Boucheron"
    let normalized_prefix = if let Some(cap) = small_caps_surname_regex().captures(prefix) {
        let first = cap.get(1).map(|m| m.as_str()).unwrap_or("");
        let rest = cap.get(2).map(|m| m.as_str()).unwrap_or("");
        return Some(format!("{}{}", first, rest.to_lowercase()));
    } else {
        prefix
    };
    // Handle "Vaswani, A." -> "Vaswani"
    if let Some((before_comma, _)) = normalized_prefix.split_once(',') {
        let token = before_comma
            .split_whitespace()
            .last()
            .unwrap_or("")
            .trim_matches('.');
        if token.chars().count() >= 3
            && token.chars().all(|c| c.is_alphabetic() || c == '-' || c == '\'' || c == '’')
        {
            return Some(token.to_string());
        }
    }
    // Handle "A. Vaswani and ..." -> first word >= 3 chars not an initial
    for word in normalized_prefix.split_whitespace().take(4) {
        let clean = word.trim_matches([',', '.', ';']);
        if clean.chars().count() >= 3
            && clean.chars().next().map(|c| c.is_uppercase()).unwrap_or(false)
            && clean.chars().all(|c| c.is_alphabetic() || c == '-' || c == '\'' || c == '’')
            && !matches!(clean, "The" | "And" | "For" | "With")
        {
            return Some(clean.to_string());
        }
    }
    None
}

/// Produces a normalized, stopword-tolerant slug of the title's key words (up to 6 words)
/// so minor punctuation/capitalization differences still resolve to the exact same source!
pub fn normalized_title_slug(title: &str) -> Option<String> {
    const STOPWORDS: &[&str] = &[
        "a", "an", "the", "of", "for", "in", "on", "to", "and", "or", "with", "via", "from", "by",
        "at", "as", "into", "using", "toward", "towards",
    ];
    let words: Vec<String> = title
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 2 && !STOPWORDS.contains(&w))
        .take(6)
        .map(|w| w.to_string())
        .collect();
    if words.len() < 2 {
        return None;
    }
    Some(words.join("-"))
}

fn infer_research_domain_tags(text: &str, tags: &mut Vec<String>) {
    let lower = text.to_ascii_lowercase();
    const PATTERNS: &[(&str, &str)] = &[
        ("transformer", "transformers"),
        ("self-attention", "transformers"),
        ("large language model", "llm"),
        ("language model", "nlp"),
        ("natural language", "nlp"),
        ("reinforcement learning", "reinforcement-learning"),
        ("graph neural", "graph-neural-networks"),
        ("computer vision", "computer-vision"),
        ("image classification", "computer-vision"),
        ("object detection", "computer-vision"),
        ("diffusion model", "generative-models"),
        ("federated learning", "federated-learning"),
        ("distributed consensus", "distributed-systems"),
        ("byzantine fault", "distributed-systems"),
        ("raft", "distributed-systems"),
        ("paxos", "distributed-systems"),
        ("lsm-tree", "databases"),
        ("b-tree", "databases"),
        ("query optimization", "databases"),
        ("vector index", "databases"),
        ("zero-knowledge", "cryptography"),
        ("differential privacy", "privacy-security"),
        ("benchmark", "benchmark"),
        ("survey", "survey"),
        ("neurips", "neurips"),
        ("icml", "icml"),
        ("iclr", "iclr"),
        ("cvpr", "cvpr"),
        ("acl", "acl"),
        ("emnlp", "emnlp"),
        ("sigmod", "sigmod"),
        ("vldb", "vldb"),
        ("osdi", "osdi"),
        ("sosp", "sosp"),
    ];

    let mut added = 0usize;
    for &(needle, tag) in PATTERNS {
        if contains_word_or_phrase(&lower, needle) {
            tags.push(tag.to_string());
            added += 1;
            if added >= 3 {
                break;
            }
        }
    }
}

fn contains_word_or_phrase(haystack: &str, needle: &str) -> bool {
    if needle.contains(' ') || needle.contains('-') {
        return haystack.contains(needle);
    }
    for (idx, _) in haystack.match_indices(needle) {
        let before_ok = idx == 0
            || !haystack[..idx]
                .chars()
                .next_back()
                .map(|c| c.is_ascii_alphanumeric())
                .unwrap_or(false);
        let after_idx = idx + needle.len();
        let after_ok = after_idx >= haystack.len()
            || !haystack[after_idx..]
                .chars()
                .next()
                .map(|c| c.is_ascii_alphanumeric())
                .unwrap_or(false);
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

fn normalize_venue_tag(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    const VENUES: &[(&str, &str)] = &[
        ("neurips", "neurips"),
        ("neural information processing", "neurips"),
        ("icml", "icml"),
        ("international conference on machine learning", "icml"),
        ("iclr", "iclr"),
        ("learning representations", "iclr"),
        ("cvpr", "cvpr"),
        ("emnlp", "emnlp"),
        ("acl", "acl"),
        ("aaai", "aaai"),
        ("sigmod", "sigmod"),
        ("vldb", "vldb"),
        ("osdi", "osdi"),
        ("sosp", "sosp"),
        ("nsdi", "nsdi"),
        ("asplos", "asplos"),
        ("podc", "podc"),
        ("ccs", "ccs"),
        ("eurosys", "eurosys"),
        ("isca", "isca"),
        ("micro", "micro"),
        ("pldi", "pldi"),
        ("popl", "popl"),
        ("usenix", "usenix"),
        ("ieee", "ieee"),
        ("nature", "nature"),
        ("science", "science"),
        ("arxiv", "arxiv"),
    ];
    for &(pat, slug) in VENUES {
        if contains_word_or_phrase(&lower, pat) {
            return Some(slug.to_string());
        }
    }
    None
}

fn normalize_research_tag(raw: &str) -> Option<String> {
    let trimmed = trim_quotes(raw).trim_start_matches('#').trim();
    let char_count = trimmed.chars().count();
    if !(2..=42).contains(&char_count) {
        return None;
    }
    let slug: String = trimmed
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '/' || c == '_' { c } else { '-' })
        .collect();
    let slug = slug
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.chars().count() < 2 || slug.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(slug)
}

fn parse_bib_fields(block: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Some(first_comma) = block.find(',') else {
        return out;
    };
    let rest = &block[first_comma + 1..];
    let bytes = rest.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'}' {
            break;
        }
        let key_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-') {
            i += 1;
        }
        let key = rest[key_start..i].trim().to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            // Skip to next comma/line
            while i < bytes.len() && bytes[i] != b',' && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        i += 1; // skip '='
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        let val_start;
        let val_end;
        if bytes[i] == b'{' {
            i += 1;
            val_start = i;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'{' {
                    depth += 1;
                } else if bytes[i] == b'}' {
                    depth -= 1;
                }
                if depth > 0 {
                    i += 1;
                }
            }
            val_end = i;
            if i < bytes.len() {
                i += 1;
            }
        } else if bytes[i] == b'"' {
            i += 1;
            val_start = i;
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            val_end = i;
            if i < bytes.len() {
                i += 1;
            }
        } else {
            val_start = i;
            while i < bytes.len() && bytes[i] != b',' && bytes[i] != b'}' && bytes[i] != b'\n' {
                i += 1;
            }
            val_end = i;
        }

        if !key.is_empty() && val_start <= val_end && val_end <= rest.len() {
            out.push((key, rest[val_start..val_end].to_string()));
        }
    }

    out
}

fn clean_bib_value(raw: &str) -> String {
    raw.replace(['{', '}', '\r', '\n'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn find_first_doi(text: &str) -> Option<String> {
    if let Some(doi) = doi_regex()
        .find(text)
        .and_then(|m| normalize_doi(m.as_str()))
    {
        return Some(doi);
    }
    // Repair line-break spaces inside DOIs (e.g. "doi:10 .1007/s00145..." or "10.1145/ 3293611")
    if text.contains("10.") || text.contains("10 .") {
        let repaired = broken_doi_space_regex().replace_all(text, "$1$2");
        return doi_regex()
            .find(&repaired)
            .and_then(|m| normalize_doi(m.as_str()));
    }
    None
}

pub fn normalize_doi(raw: &str) -> Option<String> {
    let stripped = raw
        .trim()
        .trim_start_matches("https://doi.org/")
        .trim_start_matches("http://doi.org/")
        .trim_start_matches("https://dx.doi.org/")
        .trim_start_matches("doi:")
        .trim_start_matches("DOI:")
        .trim()
        .trim_end_matches(['.', ',', ';', ')', ']', '>', '\'', '"']);
    if stripped.starts_with("10.") && stripped.contains('/') && stripped.len() >= 8 {
        let low = stripped.to_ascii_lowercase();
        // Reject LaTeX template placeholder DOIs like "10.1145/nnnnnnn.nnnnnnn" or "10.xxxx/xxxx"
        if let Some((_, suffix)) = low.split_once('/') {
            let alpha_chars: Vec<char> = suffix.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
            let is_placeholder = alpha_chars.len() >= 4
                && (alpha_chars.iter().all(|&c| c == 'n')
                    || alpha_chars.iter().all(|&c| c == 'x')
                    || alpha_chars.iter().all(|&c| c == '0')
                    || suffix.contains("nnnnn")
                    || suffix.contains("xxxxx"));
            if is_placeholder {
                return None;
            }
        }
        Some(low)
    } else {
        None
    }
}

pub fn find_first_arxiv_id(text: &str) -> Option<String> {
    arxiv_regex()
        .captures(text)
        .and_then(|c| c.get(1))
        .map(|m| strip_arxiv_version(m.as_str()))
}

/// Detects a bare arXiv identifier inside a filename or title (e.g. `2201.05677v3` or `1908.01738`),
/// validating that the YYMM prefix is a plausible arXiv year/month (`0704`..=`2912`).
pub fn find_bare_arxiv_id(text: &str) -> Option<String> {
    for cap in bare_arxiv_regex().captures_iter(text) {
        if let Some(m) = cap.get(1) {
            let raw = m.as_str();
            let yy: u32 = raw[0..2].parse().ok()?;
            let mm: u32 = raw[2..4].parse().ok()?;
            if (7..=29).contains(&yy) && (1..=12).contains(&mm) {
                return Some(strip_arxiv_version(raw));
            }
        }
    }
    None
}

/// Extracts `(authors, year, title, venue_tag)` from a plain APA-style citation line inside
/// an Obsidian `#source` wrapper note, e.g.:
/// `Schlichtkrull, A., Rhiger, M., & Ernst, G. (2021). Predictive data race detection for GPUs. In Proceedings of ASPLOS '21.`
fn parse_source_wrapper_citation(
    body: &str,
) -> Option<(Vec<String>, Option<String>, Option<String>, Option<String>)> {
    for raw_line in body.lines() {
        let line = raw_line.trim();
        if line.len() < 28
            || line.starts_with('#')
            || line.starts_with("![[")
            || line.starts_with("[[")
            || line.starts_with('[')
            || line.starts_with("http")
        {
            continue;
        }
        // Look for "(YYYY)." author-year boundary
        if let Some(m) = after_year_boundary_regex().find(line) {
            let before = line[..m.start()].trim().trim_end_matches([',', '.']);
            let year = extract_first_year(m.as_str());
            let title = extract_title_from_ref_entry(line)
                .map(|t| t.trim_matches(['*', '_', '`', ' ']).to_string())
                .filter(|t| !t.is_empty());
            let mut authors = Vec::new();
            if !before.is_empty() && before.len() <= 220 {
                // Split APA "Last, I., Last2, I2., & Last3, I3." cleanly
                let unified = before
                    .replace(", & ", "; ")
                    .replace(" & ", "; ")
                    .replace(", and ", "; ")
                    .replace(" and ", "; ");
                for chunk in unified.split(';') {
                    // Further split "Last, I., Last2, I2." on "., "
                    for sub in chunk.split("., ") {
                        let cleaned = sub.trim().trim_end_matches([',', '.']);
                        if cleaned.len() >= 3 {
                            push_clean_author(cleaned, &mut authors);
                        }
                    }
                }
            }
            let venue = normalize_venue_tag(line);
            if year.is_some() && (title.is_some() || !authors.is_empty()) {
                return Some((authors, year, title, venue));
            }
        }
    }
    None
}

fn strip_arxiv_version(id: &str) -> String {
    let lower = id.trim().to_ascii_lowercase();
    if let Some(pos) = lower.rfind('v') {
        if pos > 4 && lower[pos + 1..].chars().all(|c| c.is_ascii_digit()) {
            return lower[..pos].to_string();
        }
    }
    lower
}

fn extract_first_year(text: &str) -> Option<String> {
    for m in year_regex().find_iter(text) {
        // Never misinterpret the YYMM prefix of an arXiv ID like `1908.01738` as year 1908!
        let rest = &text[m.end()..];
        if rest.starts_with('.')
            && rest[1..]
                .chars()
                .take(4)
                .filter(|c| c.is_ascii_digit())
                .count()
                == 4
        {
            continue;
        }
        return Some(m.as_str().to_string());
    }
    None
}

fn split_frontmatter(content: &str) -> (Option<&str>, &str) {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let Some(rest) = content
        .strip_prefix("---\n")
        .or_else(|| content.strip_prefix("---\r\n"))
    else {
        return (None, content);
    };
    let mut offset = 0usize;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "..." {
            return (Some(&rest[..offset]), &rest[offset + line.len()..]);
        }
        offset += line.len();
    }
    (None, content)
}

fn split_yaml_inline_items(val: &str) -> Vec<&str> {
    let trimmed = val.trim();
    let inner = if trimmed.starts_with('[') && trimmed.ends_with(']') {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    let mut items = Vec::new();
    let mut start = 0usize;
    let mut in_quote: Option<char> = None;
    for (idx, ch) in inner.char_indices() {
        match in_quote {
            Some(q) if ch == q => in_quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => in_quote = Some(ch),
            None if ch == ',' || ch == ';' => {
                let piece = trim_quotes(inner[start..idx].trim());
                if !piece.is_empty() {
                    items.push(piece);
                }
                start = idx + ch.len_utf8();
            }
            None => {}
        }
    }
    let tail = trim_quotes(inner[start..].trim());
    if !tail.is_empty() {
        items.push(tail);
    }
    items
}

fn trim_quotes(s: &str) -> &str {
    s.trim().trim_matches('"').trim_matches('\'').trim()
}

fn clean_filename_title(stem: &str) -> String {
    stem.replace(['_', '-'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn truncate_title(s: &str, max_chars: usize) -> String {
    let clean = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= max_chars {
        clean
    } else {
        let mut out: String = clean.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn dedup_tags(tags: &mut Vec<String>) {
    let mut seen = HashSet::new();
    tags.retain(|t| seen.insert(t.clone()));
}

fn dedup_aliases(aliases: &mut Vec<String>) {
    let mut seen = HashSet::new();
    aliases.retain(|a| seen.insert(a.to_ascii_lowercase()));
}

#[cfg(feature = "cli")]
fn compute_common_root(paths: &[PathBuf]) -> PathBuf {
    let Some(first) = paths.first() else {
        return PathBuf::from(".");
    };
    let mut prefix: Vec<_> = first
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .components()
        .collect();
    for path in &paths[1..] {
        let comps: Vec<_> = path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .components()
            .collect();
        let mut common_len = 0;
        for (a, b) in prefix.iter().zip(comps.iter()) {
            if a == b {
                common_len += 1;
            } else {
                break;
            }
        }
        prefix.truncate(common_len);
    }
    if prefix.is_empty() {
        PathBuf::from(".")
    } else {
        prefix.into_iter().collect()
    }
}

fn doi_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"10\.\d{4,9}/[-._;()/:A-Za-z0-9]+").unwrap())
}

fn broken_doi_space_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(10(?:\.\d{4,9})?[/.\-])\s+([.\-A-Za-z0-9_/;()]+)").unwrap()
    })
}

fn arxiv_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:arxiv[:\s/]+|arxiv\.org/(?:abs|pdf)/|(?:corr[,\s]+|arxiv[,\s]+)?\babs/)(\d{4}\.\d{4,5}(?:v\d+)?)",
        )
        .unwrap()
    })
}

fn bare_arxiv_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b(\d{4}\.\d{4,5}(?:v\d+)?)\b").unwrap())
}

fn year_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b(?:18\d{2}|19\d{2}|20[0-3]\d)\b").unwrap())
}

fn pandoc_bracket_cite_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[([^\[\]\r\n]*@[A-Za-z][A-Za-z0-9_:-]*[^\[\]\r\n]*)\]").unwrap())
}

fn citekey_token_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"@([A-Za-z][A-Za-z0-9_:-]{1,64})").unwrap())
}

fn keywords_line_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?im)^(?:keywords|index\s+terms|key\s+words)\s*[:—–-]\s*(.+)$").unwrap()
    })
}

fn references_heading_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?im)^[ \t]*(?:#{1,4}[ \t]*)?(?:(?:[IVXLC]+|\d+(?:\.\d+)*)\.?[ \t]+)?(?:(?:methods|extended[ \t]+data|supplementary)[ \t]+)?(?:r[ \t]*e[ \t]*f[ \t]*e[ \t]*r[ \t]*e[ \t]*n[ \t]*c[ \t]*e[ \t]*s(?:[ \t]+(?:and|&)[ \t]+notes)?|bibliography|works[ \t]+cited|literature[ \t]+cited|bibliograf[ií]a|referencias|r[eé]f[eé]rences)[ \t.:]*$",
        )
        .unwrap()
    })
}

fn ref_item_start_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(?:\[\d{1,3}\]|\(\d{1,3}\)|\d{1,3}[.)]|[-*•])\s+").unwrap()
    })
}

fn numeric_bracket_start_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\[(\d{1,3})\](?:\s|$)").unwrap())
}

fn multiline_bracket_num_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^\[(\d{1,3})\]\s+\S").unwrap())
}

fn bracket_one_start_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^\[1\]\s+\S").unwrap())
}

fn bracket_two_start_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^\[2\]\s+\S").unwrap())
}

fn bracket_three_start_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^\[3\]\s+\S").unwrap())
}

fn dot_one_start_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^1\.(?:\s+\S|\s*$)").unwrap())
}

fn dot_two_start_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^2\.(?:\s+\S|\s*$)").unwrap())
}

fn detached_seq_start_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^1\.?\s*\n+(?:2\.?\s*\n+)?3\.?\s*$").unwrap())
}

fn inline_dot_num_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"^(\d{1,3})\.\s+[\p{Lu}"“‘(]"#).unwrap())
}

fn paren_num_start_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:\((\d{1,3})\)|(\d{1,3})\))\s+\S").unwrap())
}

fn alpha_bracket_start_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\[([A-Za-z][A-Za-z0-9+.,' -]{0,18})\](?:\s+|$)").unwrap())
}

fn bib_keyword_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:doi|arxiv|crossref|pubmed|vol\.|pp\.|pages|proceedings|journal|in\s+proc|press|editores|editorial|ieee|acm|springer)\b",
        )
        .unwrap()
    })
}

fn post_ref_stop_heading_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^(?:appendix(?:\s+[a-z0-9]+)?(?:\s*[:.\-].*)?|a\.?\s+(?:appendix|additional|supplementary|supplemental|proofs?|experimental|implementation|details?|ablation|dataset|hyperparameter|notation|background|extended|ethics|broader|limitations|checklist)\b.*|a\.1\s+[A-Z].*|supplementary\s+(?:material|information|data|methods|figures|tables|text|appendix).*|supplemental\s+(?:material|information|text).*|supporting\s+information.*|additional\s+information.*|acknowledg(?:e)?ments?\b.*|author\s+contributions?\b.*|funding\b.*|competing\s+interests?\b.*|conflict(?:s)?\s+of\s+interest.*|data\s+availability.*|ethics\s+statement.*|broader\s+impact.*|neurips\s+paper\s+checklist.*|paper\s+checklist.*|checklist\b.*|biograph(?:y|ies)\b.*|about\s+the\s+authors.*|publisher['’]?s\s+note.*|disclaimer.*)$",
        )
        .unwrap()
    })
}

fn ieee_bio_start_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^[A-Z][A-Z\s.\-']{3,45}(?:\([^)]*IEEE[^)]*\))?\s+(?:received|is currently|graduated|was born|earned|obtained)\b",
        )
        .unwrap()
    })
}

fn appendix_body_marker_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\b(?:Table\s+\d+\s*:|Figure\s+\d+\s*:|Fig\.\s+\d+\.\s+Example|Theorem\s+\d+\.|Lemma\s+\d+\.|Appendix\s+[A-Z]\b)").unwrap()
    })
}

fn ref_line_strong_end_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:\b(?:18|19|20)\d{2}[a-z]?\.?|\((?:18|19|20)\d{2}[a-z]?\)\.?|\(unpublished\)\.?|in\s+preparation\.?|to\s+appear\.?|\[crossref\]|\[pubmed\]|\[google\s+scholar\]|doi:\s*10\.\S+|https?://\S+|arxiv:\S+|issn\s+\S+|mr\s+\d+|pmlr\.|ieee\.|acm\.|springer\.|mit\s+press\.|nist\.|emnlp\.|naacl\.|acl\.|cvpr\.|icml\.|iclr\.|neurips\.|linguistics\.|press\.|pp?\.\s*\d+[–\-]\d+\.?|pages\s+\d+[–\-]\d+\.?|\d+[–\-]\d+\.?)$",
        )
        .unwrap()
    })
}

fn trailing_abbrev_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?:\b(?:et\s+al|Proc|Conf|Vol|No|pp|ed|eds|Int|Trans|Univ|Dept|Tech|Rep|Art|Fig|vs|e\.g|i\.e)|\b[A-Z])\.$")
            .unwrap()
    })
}

fn author_entry_start_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"^(?:\p{Lu}[\p{L}'’\-]+(?:\s+\p{Lu}[\p{L}'’\-]+)?,\s+(?:\p{Lu}\.|\p{Lu}\p{Ll})|\p{Lu}\s+\p{Lu}{2,}\s*,|(?:\p{Lu}\.\s*){1,3}\p{Lu}[\p{L}'’\-]{2,}|\p{Lu}[\p{L}'’\-]{1,18}\s+(?:\p{Lu}\.?\s+)?\p{Lu}[\p{L}'’\-]{2,}(?:,|;|\s+and\s+|\.\s*(?:18|19|20)\d{2})|\p{Lu}[A-Za-z0-9\- ]{2,35}\.\s*(?:18|19|20)\d{2}[a-z]?\.|[“"]\p{Lu})"#,
        )
        .unwrap()
    })
}

fn quoted_title_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?:"([^"]{6,200})"|“([^”]{6,200})”|‘‘([^’]{6,200})’’|``([^']{6,200})''|«([^»]{6,200})»|ł([^”"]{6,200})[”"])"#,
        )
        .unwrap()
    })
}

fn springer_colon_title_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:\.:|et\s+al\.:)\s+([^.\r\n(]{6,200})(?:\.|\s*\((?:18|19|20)\d{2}\))").unwrap())
}

fn after_year_boundary_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?:(?:\((?:18|19|20)\d{2}[a-z]?\)|\[n\.d\.\])\.?\s+|[.,]\s+(?:18|19|20)\d{2}[a-z]?\.\s+)").unwrap()
    })
}

fn url_token_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"https?://\S+").unwrap())
}

fn and_author_comma_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\band\s+(?:\p{Lu}\.?\s*){1,3}\p{Lu}[\p{L}'’\-]{2,}(?:\s+\p{Lu}[\p{L}'’\-]{2,})?,\s+").unwrap()
    })
}

fn trailing_year_paren_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s*\((?:18|19|20)\d{2}[a-z]?\)\s*$").unwrap())
}

fn small_caps_surname_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^([A-Z])\s+([A-Z]{2,})\s*,").unwrap())
}

fn bib_entry_start_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)@([A-Za-z]+)\s*\{\s*([^,\s]+)\s*,").unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_different_citation_styles_to_same_common_source() {
        let paper_a = parse_research_markdown_content(
            r#"---
title: Sparse Attention Study
year: 2024
venue: NeurIPS
keywords: [transformers, efficiency]
---
We build upon [@vaswani2017] and arXiv:1706.03762.

## References
[1] A. Vaswani, N. Shazeer, "Attention Is All You Need," NeurIPS, 2017.
[2] J. Devlin et al., "BERT: Pre-training of Deep Bidirectional Transformers for Language Understanding," NAACL, 2019. DOI: 10.18653/v1/N19-1423
"#,
            PathBuf::from("paper_a.md"),
            "paper_a.md".into(),
            "paper_a".into(),
        );

        let paper_b = parse_research_markdown_content(
            r#"---
title: Long Context Evaluation
year: 2025
venue: ICLR
keywords: [transformers, long-context]
---
Compare with prior work (arXiv:1706.03762v7).

## References
- Vaswani, A., Shazeer, N. (2017). Attention is all you need. NeurIPS.
- Devlin, J., Chang, M. (2019). BERT Pre-training. https://doi.org/10.18653/v1/N19-1423
"#,
            PathBuf::from("paper_b.md"),
            "paper_b.md".into(),
            "paper_b".into(),
        );

        let targets_a: HashSet<&str> = paper_a.links.iter().map(|l| l.target.as_str()).collect();
        let targets_b: HashSet<&str> = paper_b.links.iter().map(|l| l.target.as_str()).collect();

        assert!(targets_a.contains("arxiv:1706.03762"));
        assert!(targets_b.contains("arxiv:1706.03762"));
        assert!(targets_a.contains("doi:10.18653/v1/n19-1423"));
        assert!(targets_b.contains("doi:10.18653/v1/n19-1423"));
        assert!(targets_a.contains("ref:2017:attention-is-all-you-need"));
        assert!(targets_b.contains("ref:2017:attention-is-all-you-need"));
        assert!(paper_a.tags.contains(&"transformers".to_string()));
        assert!(paper_a.tags.contains(&"neurips".to_string()));
    }

    #[cfg(feature = "cli")]
    #[test]
    fn recognizes_remote_paper_urls_and_dois() {
        assert!(is_remote_paper_ref("10.1145/3293611.3331591"));
        assert!(is_remote_paper_ref("doi:10.1145/571637.571640"));
        assert!(is_remote_paper_ref("https://doi.org/10.1145/571637.571640"));
        assert!(is_remote_paper_ref("https://arxiv.org/abs/1706.03762"));
        assert!(is_remote_paper_ref("arXiv:2307.08691"));
        assert!(!is_remote_paper_ref("examples/research_papers/HotStuff.md"));
        assert!(!is_remote_paper_ref("notes/10.2.md"));

        let (files, remotes, _) = collect_research_inputs(
            &[
                PathBuf::from("10.1145/3293611.3331591"),
                PathBuf::from("https://arxiv.org/abs/1706.03762"),
            ],
            &[],
            &["doi:10.1145/571637.571640".to_string()],
        )
        .expect("should accept remote-only research inputs");
        assert!(files.is_empty());
        assert_eq!(remotes.len(), 3);
    }

    #[test]
    fn parses_ieee_and_usenix_bracketed_numeric_pdf_references() {
        let pdf_text = concat!(
            "Scalable Consensus in Modern Datacenters\n",
            "Alice Smith, Bob Jones\n",
            "DOI: 10.1145/9999999.1111111\n\n",
            "Abstract\n",
            "We evaluate consensus protocols under network partitions.\n\n",
            "\x0cREFERENCES\n",
            "[1] D. Ongaro and J. Ousterhout, ‘‘In Search of an Understandable Consensus Algorithm,’’ in Proc. USENIX ATC, 2014, pp. 305–319.\n",
            "[2] L. Lamport, \"Paxos Made Simple,\" ACM SIGACT News, vol. 32, no. 4, pp. 51–58, 2001. doi:10.1145/\n",
            "503112.503114\n",
            "[3] M. Castro and B. Liskov, \"Practical Byzantine Fault Tolerance,\" in OSDI, 1999, pp. 173–186.\n",
            "[4] J. Dean and S. Ghemawat, \"MapReduce: Simplified Data Processing on Large Clusters,\" Commun. ACM, 2008. arXiv:1234.56789\n\n",
            "ALICE SMITH (Member, IEEE) received the Ph.D. degree in computer science in 2020.\n"
        );
        let note = parse_research_pdf_text(pdf_text, "ieee_consensus.pdf");
        let targets: HashSet<&str> = note.links.iter().map(|l| l.target.as_str()).collect();
        assert_eq!(targets.len(), 4, "expected 4 distinct IEEE/USENIX sources, got {targets:?}");
        assert!(targets.contains("doi:10.1145/503112.503114"));
        assert!(targets.contains("arxiv:1234.56789"));
        assert_eq!(note.url.as_deref(), Some("https://doi.org/10.1145/9999999.1111111"));
    }

    #[test]
    fn parses_springer_lncs_and_mixed_nature_numbered_dot_references() {
        let pdf_text = r#"Single-Cell Atlas Integration
D. Lee, Z. Liu

References

1.

Lee, D. et al. Single-cell atlas of transcriptomic vulnerability across brain disorders. Nature 657, 988–1002 (2026). https://doi.org/10.1038/s41586-025-09573-z

2.

Liu, Z. et al. Single-cell multiregion epigenomic rewiring in disease. Cell 188, 4980–5002 (2025). https://doi.org/10.1016/j.cell.2025.06.031

3.

Vaswani, A. et al.: Attention Is All You Need. In: NeurIPS (2017)

10. Slyper, M. et al. A single-cell and single-nucleus RNA-Seq toolbox for human tumors. Nat. Med. 26, 792–802 (2020). https://doi.org/10.1038/s41591-020-0844-1
11. Thrupp, N. et al. Single-nucleus RNA-seq is not suitable for detection of activation genes. Cell Rep. 32, 108189 (2020). https://doi.org/10.1016/j.celrep.2020.108189

Methods references

51. Foy, J.-P. et al. Datasets for gene expression profiles of head and neck carcinoma. Data Brief 44, 108556 (2022). https://doi.org/10.1016/j.dib.2022.108556
52. Limagne, E. et al. MEK inhibition overcomes chemoimmunotherapy resistance. Cancer Cell 40, 136–152 (2022). https://doi.org/10.1016/j.ccell.2021.12.009
53. Jung, H. et al. DNA methylation loss promotes immune evasion. Nat. Commun. 10, 4278 (2019). https://doi.org/10.1038/s41467-019-12159-9
"#;
        let note = parse_research_pdf_text(pdf_text, "nature_mixed.pdf");
        let targets: HashSet<&str> = note.links.iter().map(|l| l.target.as_str()).collect();
        assert_eq!(targets.len(), 8, "expected all 8 mixed standalone+inline+Methods references, got {targets:?}");
        assert!(targets.contains("doi:10.1038/s41591-020-0844-1"));
        assert!(targets.contains("doi:10.1016/j.dib.2022.108556"));
    }

    #[test]
    fn parses_plos_vancouver_trailing_single_initial_references() {
        let pdf_text = r#"Polypolish: Short-read polishing of bacterial genomes
Ryan Wick, Kathryn Holt

References

1.

Koren S, Phillippy AM. One chromosome, one contig: complete microbial genomes from long-read sequencing and assembly; 23:110–120.

2.

Watson M, Warr A. Errors in long-read assemblies can critically affect protein prediction; 37(2):124–126.

3.

Hu J, Fan J, Sun Z, Liu S. NextPolish: a fast and efficient genome polishing tool for long-read assembly; 36(7):2253–2255.

4.

Li H, Durbin R. Fast and accurate short read alignment with Burrows-Wheeler transform; 25(14):1754–1760.
"#;
        let note = parse_research_pdf_text(pdf_text, "plos_vancouver.pdf");
        let targets: HashSet<&str> = note.links.iter().map(|l| l.target.as_str()).collect();
        assert_eq!(targets.len(), 4, "expected all 4 PLOS Vancouver references including 1-letter trailing initials, got {targets:?}");
    }

    #[test]
    fn parses_author_year_pdf_with_numbered_appendix_without_zero_sources() {
        // Reproduces exact real-world failure from arXiv / ACL papers where References are
        // unnumbered Author-Year but a later Appendix contains numbered lists "1. ... 2. ... 3. ..."
        // or "(1) ... (2) ... (3) ...".
        let pdf_text = r#"Looped Weight-Space Programming
Jane Doe, John Roe

References

Dehghani, M., Gouws, S., Vinyals, O., Uszkoreit, J., and Kaiser, Ł. Universal Transformers. In International Conference on Learning Representations (ICLR), 2019. arXiv:1807.03819.

Altabaa, A., Chen, S., Lafferty, J., and Yang, Z. Unlocking Out-of-Distribution Generalization in Transformers via Recursive Reasoning. arXiv preprint arXiv:2510.14095, 2025.

Back de Luca, A. and Fountoulakis, K. Simulation of Graph Algorithms with Looped Transformers. In ICML, 2024. arXiv:2402.01107.

Wenqiang Lei, Xisen Jin, and Dawei Yin. 2018. Sequicity: Simplifying task-oriented dialogue systems with single sequence-to-sequence architectures. In Proceedings of ACL, pages 1437–1447.

Appendix A. Prompt Templates
1. First prompt instruction for the evaluation harness.
2. Second prompt instruction for the evaluation harness.
3. Third prompt instruction for the evaluation harness.
(1) Dialogue turn example one.
(2) Dialogue turn example two.
(3) Dialogue turn example three.
"#;
        let note = parse_research_pdf_text(pdf_text, "arxiv_author_year_appendix.pdf");
        let targets: HashSet<&str> = note.links.iter().map(|l| l.target.as_str()).collect();
        assert_eq!(targets.len(), 4, "expected 4 author-year sources unaffected by numbered Appendix, got {targets:?}");
        assert!(targets.contains("arxiv:1807.03819"));
        assert!(targets.contains("arxiv:2510.14095"));
        assert!(targets.contains("arxiv:2402.01107"));
    }

    #[test]
    fn parses_detached_number_column_mdpi_and_lipics_references() {
        let pdf_text = r#"Algorithmic Verification of Distributed Protocols
Carlos Baquero, Nuno Preguiça

References
1.
2.
3.
4.

Shapiro, M.; Preguiça, N.; Baquero, C.; Zawirski, M. Conflict-Free Replicated Data Types. In SSS 2011; pp. 386–400. doi:10.1007/978-3-642-24550-3_29.
Lamport, L. Time, Clocks, and the Ordering of Events in a Distributed System. Commun. ACM 1978, 21, 558–565. doi:10.1145/359545.359563.
Fischer, M.J.; Lynch, N.A.; Paterson, M.S. Impossibility of Distributed Consensus with One Faulty Process. J. ACM 1985, 32, 374–382.
Gilbert, S.; Lynch, N. Brewer's Conjecture and the Feasibility of Consistent, Available, Partition-Tolerant Web Services. SIGACT News 2002, 33, 51–59.
"#;
        let note = parse_research_pdf_text(pdf_text, "mdpi_detached.pdf");
        let targets: HashSet<&str> = note.links.iter().map(|l| l.target.as_str()).collect();
        assert_eq!(targets.len(), 4, "expected 4 references from detached-column MDPI/LIPIcs layout, got {targets:?}");
        assert!(targets.contains("doi:10.1007/978-3-642-24550-3_29"));
        assert!(targets.contains("doi:10.1145/359545.359563"));
    }

    #[test]
    fn parses_alphanumeric_bracket_and_aps_no_heading_references() {
        let alpha_pdf = r#"Zero-Knowledge Proofs in Practice
Eve Crypto

Bibliography
[GMR85] S. Goldwasser, S. Micali, and C. Rackoff. The knowledge complexity of interactive proof-systems. STOC 1985.
[Gro16] J. Groth. On the size of pairing-based non-interactive arguments. EUROCRYPT 2016. doi:10.1007/978-3-662-49896-5_11
[GWC19] A. Gabizon, Z. Williamson, and O. Ciobotaru. PLONK: Permutations over Lagrange-bases for Oecumenical Noninteractive arguments of Knowledge. 2019.
"#;
        let alpha_note = parse_research_pdf_text(alpha_pdf, "crypto_alpha.pdf");
        let alpha_targets: HashSet<&str> = alpha_note.links.iter().map(|l| l.target.as_str()).collect();
        assert_eq!(alpha_targets.len(), 3, "expected 3 alphanumeric [Key] sources, got {alpha_targets:?}");

        // APS / RevTeX style: NO "References" heading, jumps straight from body text into [1], [2], [3]
        let aps_body = "Quantum error correction relies on stabilizer measurements and fault-tolerant decoding across lattices. ".repeat(12);
        let aps_pdf = format!(
            "Quantum Error Compensation\nAda Phys\n\n{aps_body}\n\n[1] A. Kitaev, Fault-tolerant quantum computation by anyons, Ann. Phys. 303, 2 (2003).\n[2] A. G. Fowler, M. Mariantoni, J. M. Martinis, and A. N. Cleland, Surface codes: Towards practical large-scale quantum computation, Phys. Rev. A 86, 032324 (2012).\n[3] D. Gottesman, Stabilizer Codes and Quantum Error Correction, Ph.D. thesis, Caltech (1997).\n"
        );
        let aps_note = parse_research_pdf_text(&aps_pdf, "aps_revtex.pdf");
        let aps_targets: HashSet<&str> = aps_note.links.iter().map(|l| l.target.as_str()).collect();
        assert_eq!(aps_targets.len(), 3, "expected 3 APS/RevTeX no-heading sources, got {aps_targets:?}");
    }

    #[test]
    fn handles_multibyte_utf8_titles_bibtex_authors_urls_and_unicode_tags() {
        // P0: Multibyte UTF-8 characters straddling byte 20 in PDF titles must never panic
        let cjk = parse_research_pdf_text(
            "分布式系统中的共识算法与容错机制研究\n张三, 李四\nAbstract: Consensus.\n",
            "cjk.pdf",
        );
        assert!(!cjk.title.is_empty());

        let emoji = parse_research_pdf_text(
            "Distributed Graph 🚀 Visualization\nAlice Smith, Bob Jones\nAbstract: Hello.\n",
            "emoji.pdf",
        );
        assert!(!emoji.title.is_empty());

        let accented = parse_research_pdf_text(
            "Paper on Marc & N. ç author\nNuno Preguiça\nAbstract: CRDT.\n",
            "accent.pdf",
        );
        assert!(!accented.title.is_empty());

        // P1: BibTeX "Last, First and Last2, First2" authors + URL + Unicode keywords
        let bib = parse_bibtex_content(
            r#"@inproceedings{shapiro2011,
  title = {Conflict-Free Replicated Data Types},
  author = {Shapiro, Marc and Preguiça, Nuno and Baquero, Carlos},
  year = {2011},
  doi = {10.1007/978-3-642-24550-3_29},
  keywords = {CRDT, 分布式系统, résumé}
}"#,
            Path::new("refs.bib"),
            "refs.bib",
        );
        assert_eq!(bib.len(), 1);
        assert_eq!(bib[0].authors.len(), 3, "expected 3 authors, got {:?}", bib[0].authors);
        assert_eq!(
            bib[0].url.as_deref(),
            Some("https://doi.org/10.1007/978-3-642-24550-3_29")
        );
        assert!(bib[0].tags.contains(&"résumé".to_string()));
        assert!(bib[0].tags.contains(&"分布式系统".to_string()));

        // P1/P2: YAML quoted "Last, First" authors + URL populated from DOI
        let md = parse_research_markdown_content(
            r#"---
title: CRDT Study
authors: ["Preguiça, Nuno", "Smith, Alice"]
doi: 10.1145/3293611.3331591
---
Body text.
"#,
            PathBuf::from("crdt.md"),
            "crdt.md".into(),
            "crdt".into(),
        );
        assert_eq!(md.authors.len(), 2, "expected 2 YAML authors, got {:?}", md.authors);
        assert_eq!(md.url.as_deref(), Some("https://doi.org/10.1145/3293611.3331591"));
    }

    #[test]
    fn recovers_two_column_out_of_order_bracket_references_and_ligatures() {
        let body = "This paper studies distributed consensus and efficient data race detection across GPUs. ".repeat(16);
        let pdf_text = format!(
            "Ef\u{fb01}cient Consensus & Race Detection\nAlice Smith\n\n{body}\n\n\
[14] A. Spiegelman, N. Giridharan, \"Bullshark: DAG BFT Protocols Made Practical,\" CCS, 2022.\n\
[15] G. Danezis, L. Kokoris-Kogias, \"Narwhal and Tusk: A DAG-based Mempool,\" EuroSys, 2022.\n\
[16] I. Keidar, E. Kokoris-Kogias, \"All You Need Is DAG,\" PODC, 2021.\n\n\
References\n\n\
[8] L. Yang, S. J. Park, łDispersedLedger: High-Throughput Byzantine Consensus,” NSDI, 2022.\n\
[9] M. Castro and B. Liskov, łPractical Byzantine Fault Tolerance,” OSDI, 1999.\n\
[10] L. Lamport, łPaxos Made Simple,” ACM SIGACT News, 2001.\n"
        );
        let note = parse_research_pdf_text(&pdf_text, "two_col.pdf");
        assert!(note.title.contains("Efficient"), "ligature should normalize: {}", note.title);
        let targets: HashSet<&str> = note.links.iter().map(|l| l.target.as_str()).collect();
        assert_eq!(
            targets.len(),
            6,
            "expected all 6 references (3 pre-heading + 3 post-heading starting at [8]), got {targets:?}"
        );
    }

    #[test]
    fn rejects_placeholder_dois_and_arxiv_prefix_years() {
        assert_eq!(normalize_doi("10.1145/nnnnnnn.nnnnnnn"), None);
        assert_eq!(normalize_doi("10.xxxx/xxxx.xxxx"), None);
        assert_eq!(
            normalize_doi("10.1145/3548606.3559361"),
            Some("10.1145/3548606.3559361".to_string())
        );
        assert_eq!(extract_first_year("scalable-1908.01738.pdf"), None);
        assert_eq!(extract_first_year("paper 2201.05677v3"), None);
        assert_eq!(
            extract_first_year("Bullshark (2022) arXiv:2201.05677"),
            Some("2022".to_string())
        );
    }
}
