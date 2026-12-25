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
use std::collections::HashSet;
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
    let mut self_ids: HashSet<String> = HashSet::new();

    if let Some(fm) = frontmatter {
        parse_academic_frontmatter(
            fm,
            &mut paper_title,
            &mut paper_year,
            &mut note.aliases,
            &mut note.authors,
            &mut note.tags,
            &mut note.links,
            &mut self_ids,
        );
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

    // Parse References / Bibliography section if present
    if let Some(refs_section) = extract_references_section(body) {
        parse_references_block(refs_section, &self_ids, &mut note.links);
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

    let text = extract_pdf_text(path).unwrap_or_default();
    let (meta_title, meta_authors, meta_keywords) = extract_pdf_info(path);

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

fn parse_research_pdf_text_with_meta(
    text: &str,
    stem: &str,
    rel_path: String,
    meta_title: Option<String>,
    meta_authors: Vec<String>,
    meta_keywords: Vec<String>,
) -> ParsedNote {
    let title = meta_title
        .filter(|t| is_plausible_title(t))
        .or_else(|| infer_pdf_title_from_text(text))
        .unwrap_or_else(|| clean_filename_title(stem));

    let mut aliases = vec![stem.to_string(), title.clone()];
    let mut authors = meta_authors;
    let mut tags = Vec::new();
    let mut links = Vec::new();
    let mut self_ids = HashSet::new();

    let first_chunk: String = text.chars().take(3600).collect();
    if authors.is_empty() {
        infer_pdf_authors_from_text(&first_chunk, &title, &mut authors);
    }
    let paper_year = extract_first_year(&first_chunk).or_else(|| extract_first_year(stem));

    if let Some(arxiv_id) = find_first_arxiv_id(stem).or_else(|| find_first_arxiv_id(&first_chunk)) {
        let key = format!("arxiv:{arxiv_id}");
        aliases.push(key.clone());
        aliases.push(format!("https://arxiv.org/abs/{arxiv_id}"));
        self_ids.insert(key);
    }
    if let Some(doi) = find_first_doi(&first_chunk) {
        let key = format!("doi:{doi}");
        aliases.push(key.clone());
        aliases.push(format!("https://doi.org/{doi}"));
        self_ids.insert(key);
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

    if let Some(refs_section) = extract_references_section(text) {
        parse_references_block(refs_section, &self_ids, &mut links);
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
        title: truncate_title(&title, 64),
        aliases,
        authors,
        tags,
        links,
        url: None,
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

        for (k, v) in &fields {
            let cleaned = clean_bib_value(v);
            if cleaned.is_empty() {
                continue;
            }
            match k.as_str() {
                "author" | "authors" => {
                    parse_author_string(&cleaned, &mut authors);
                }
                "doi" => {
                    if let Some(doi) = normalize_doi(&cleaned) {
                        let key = format!("doi:{doi}");
                        aliases.push(key.clone());
                        aliases.push(format!("https://doi.org/{doi}"));
                        self_ids.insert(key);
                    }
                }
                "eprint" | "arxiv" => {
                    if let Some(id) = find_first_arxiv_id(&cleaned) {
                        let key = format!("arxiv:{id}");
                        aliases.push(key.clone());
                        self_ids.insert(key);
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
            url: None,
        });
    }

    notes
}

fn parse_academic_frontmatter(
    fm: &str,
    paper_title: &mut Option<String>,
    paper_year: &mut Option<String>,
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
                            aliases.push(k.clone());
                            aliases.push(format!("https://doi.org/{doi}"));
                            self_ids.insert(k);
                        }
                    }
                    "arxiv" | "eprint" | "arxiv_id" => {
                        if let Some(id) = find_first_arxiv_id(val) {
                            let k = format!("arxiv:{id}");
                            aliases.push(k.clone());
                            aliases.push(format!("https://arxiv.org/abs/{id}"));
                            self_ids.insert(k);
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
}

#[cfg(feature = "cli")]
fn extract_pdf_text(path: &Path) -> Option<String> {
    let output = Command::new("pdftotext")
        .arg("-enc")
        .arg("UTF-8")
        .arg(path)
        .arg("-")
        .output()
        .ok()?;
    if output.status.success() {
        Some(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        None
    }
}

#[cfg(feature = "cli")]
fn extract_pdf_info(path: &Path) -> (Option<String>, Vec<String>, Vec<String>) {
    let Ok(output) = Command::new("pdfinfo").arg(path).output() else {
        return (None, Vec::new(), Vec::new());
    };
    if !output.status.success() {
        return (None, Vec::new(), Vec::new());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut title = None;
    let mut authors = Vec::new();
    let mut keywords = Vec::new();
    for line in stdout.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            match k.trim() {
                "Title" => title = Some(v.to_string()),
                "Author" => parse_author_string(v, &mut authors),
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
    (title, authors, keywords)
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

fn parse_author_string(raw: &str, out: &mut Vec<String>) {
    let normalized = raw.replace(" and ", ", ").replace(" & ", ", ");
    for part in normalized.split([';', ',']) {
        let p = trim_quotes(part).trim();
        if p.len() >= 3
            && p.len() <= 60
            && p.chars().any(|c| c.is_alphabetic())
            && !p.contains('@')
            && !p.to_ascii_lowercase().contains("university")
            && !p.to_ascii_lowercase().contains("institute")
        {
            out.push(p.to_string());
        }
    }
}

fn infer_pdf_authors_from_text(first_page: &str, title: &str, out: &mut Vec<String>) {
    let title_lower = title.to_ascii_lowercase();
    let mut past_title = false;
    for line in first_page.lines().take(28) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("abstract") || lower.starts_with("1. introduction") || lower == "introduction" {
            break;
        }
        if !past_title {
            if lower.contains(&title_lower[..title_lower.len().min(20)]) {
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
            || trimmed.len() > 110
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

fn extract_references_section(text: &str) -> Option<&str> {
    let re = references_heading_regex();
    // Pick the LAST occurrence of "References" / "Bibliography" (avoids matching a Table of Contents entry)
    let last_match = re.find_iter(text).last()?;
    Some(&text[last_match.end()..])
}

fn parse_references_block(section: &str, self_ids: &HashSet<String>, links: &mut Vec<RawLink>) {
    // Split section into individual bibliography entries ([1]..., 1. ..., - ..., or blank-line separated)
    let mut entries: Vec<String> = Vec::new();
    let mut current = String::new();
    let start_re = ref_item_start_regex();

    for line in section.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !current.trim().is_empty() {
                entries.push(std::mem::take(&mut current));
            }
            continue;
        }
        // Stop if we hit an Appendix heading after References
        let lower = trimmed.to_ascii_lowercase();
        if lower == "appendix"
            || lower.starts_with("appendix a")
            || lower.starts_with("## appendix")
            || lower.starts_with("# appendix")
        {
            break;
        }
        if start_re.is_match(trimmed) && !current.trim().is_empty() {
            entries.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(trimmed);
    }
    if !current.trim().is_empty() {
        entries.push(current);
    }

    for entry in entries {
        push_reference_entry(&entry, self_ids, links);
    }
}

fn push_reference_entry(entry: &str, self_ids: &HashSet<String>, links: &mut Vec<RawLink>) {
    let cleaned = ref_item_start_regex()
        .replace(entry.trim(), "")
        .trim()
        .to_string();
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

    // 1. Prefer DOI if present inside this reference entry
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
    }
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
        (Some(surname), Some(yr)) => format!("{surname} ({yr}): {}", truncate_title(&title, 30)),
        (None, Some(yr)) => format!("({yr}) {}", truncate_title(&title, 34)),
        _ => truncate_title(&title, 38),
    };

    Some((key, label))
}

fn build_friendly_ref_label(entry: &str) -> Option<String> {
    canonicalize_bib_reference(entry).map(|(_, label)| label)
}

fn extract_title_from_ref_entry(entry: &str) -> Option<String> {
    // 1. Quoted title: "Attention Is All You Need" or “...”
    if let Some(cap) = quoted_title_regex().captures(entry) {
        if let Some(m) = cap.get(1) {
            let t = m.as_str().trim().trim_end_matches([',', '.', ';']);
            if t.split_whitespace().count() >= 2 && t.len() >= 8 {
                return Some(t.to_string());
            }
        }
    }

    // 2. APA / author-year format: Authors (2017). Title goes here. Venue...
    if let Some(cap) = after_year_paren_regex().captures(entry) {
        if let Some(m) = cap.get(1) {
            let t = m.as_str().trim().trim_matches(['"', '\'', ' ']);
            if t.split_whitespace().count() >= 2 && t.len() >= 8 {
                return Some(t.to_string());
            }
        }
    }

    // 3. Period-separated segments: Authors. Title. Venue, Year.
    // Pick the first substantive non-author segment (skipping short initials like "A." / "et al.")
    let segments: Vec<&str> = entry.split(". ").collect();
    if segments.len() >= 2 {
        for seg in &segments[1..] {
            let s = seg.trim().trim_end_matches('.');
            let words: Vec<&str> = s.split_whitespace().collect();
            if words.len() >= 3 && s.len() >= 12 {
                let lower = s.to_ascii_lowercase();
                if lower.starts_with("in ")
                    || lower.starts_with("proceedings")
                    || lower.starts_with("http")
                    || lower.starts_with("doi:")
                    || lower.starts_with("arxiv")
                {
                    continue;
                }
                return Some(s.to_string());
            }
        }
    }

    // 4. Plain short paper title (e.g. YAML `references: ["Attention Is All You Need"]`)
    if entry.split_whitespace().count() >= 2 && entry.len() <= 140 && !entry.contains("http") {
        return Some(entry.trim().trim_end_matches('.').to_string());
    }

    None
}

fn extract_first_surname(entry: &str) -> Option<String> {
    let prefix = entry
        .split(['(', '"', '“'])
        .next()
        .unwrap_or(entry)
        .trim();
    // Handle "Vaswani, A." -> "Vaswani"
    if let Some((before_comma, _)) = prefix.split_once(',') {
        let token = before_comma
            .split_whitespace()
            .last()
            .unwrap_or("")
            .trim_matches('.');
        if token.len() >= 3 && token.chars().all(|c| c.is_alphabetic() || c == '-') {
            return Some(token.to_string());
        }
    }
    // Handle "A. Vaswani and ..." -> first word >= 3 chars not an initial
    for word in prefix.split_whitespace().take(4) {
        let clean = word.trim_matches([',', '.', ';']);
        if clean.len() >= 3
            && clean.chars().next().map(|c| c.is_uppercase()).unwrap_or(false)
            && clean.chars().all(|c| c.is_alphabetic() || c == '-')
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
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() >= 2 && !STOPWORDS.contains(w))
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
        ("usenix", "usenix"),
        ("ieee", "ieee"),
        ("nature", "nature"),
        ("science", "science"),
        ("arxiv", "arxiv"),
    ];
    for &(pat, slug) in VENUES {
        if lower.contains(pat) {
            return Some(slug.to_string());
        }
    }
    normalize_research_tag(raw)
}

fn normalize_research_tag(raw: &str) -> Option<String> {
    let trimmed = trim_quotes(raw).trim_start_matches('#').trim();
    if trimmed.len() < 2 || trimmed.len() > 42 {
        return None;
    }
    let slug: String = trimmed
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '/' || c == '_' { c } else { '-' })
        .collect();
    let slug = slug
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.len() < 2 || slug.chars().all(|c| c.is_ascii_digit()) {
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
    doi_regex()
        .find(text)
        .and_then(|m| normalize_doi(m.as_str()))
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
        Some(stripped.to_ascii_lowercase())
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
    year_regex().find(text).map(|m| m.as_str().to_string())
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
    inner
        .split([',', ';'])
        .map(|s| trim_quotes(s.trim()))
        .filter(|s| !s.is_empty())
        .collect()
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

fn arxiv_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:arxiv[:\s/]+|arxiv\.org/(?:abs|pdf)/)(\d{4}\.\d{4,5}(?:v\d+)?)")
            .unwrap()
    })
}

fn year_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b(?:19[5-9]\d|20[0-3]\d)\b").unwrap())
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
        Regex::new(r"(?im)^(?:#{1,4}\s*)?(?:\d+\.?\s*)?(?:references|bibliography|works\s+cited)\s*$")
            .unwrap()
    })
}

fn ref_item_start_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:\[\d+\]|\d+\.\s+|[-*]\s+)\s*").unwrap())
}

fn quoted_title_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"["“]([^"”]{8,180})["”]"#).unwrap())
}

fn after_year_paren_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\((?:19|20)\d{2}[a-z]?\)\.?\s+([^.\r\n]{8,180})\.").unwrap())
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
}
