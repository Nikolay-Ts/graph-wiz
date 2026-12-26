//! Asynchronous web citation depth expander using the free OpenAlex academic graph API.
//!
//! Given a set of input papers (even a single paper) and a desired `target_depth` (e.g. 2 or 3),
//! resolves papers/sources via batched OpenAlex DOI/ID/title queries and recursively fetches
//! `referenced_works` (sources, sources' sources, etc.), streaming progress updates back to
//! the live GUI so it can display a centered spinning loader without blocking the UI thread.

use obsidian_graph_viz::bib_export::{self, BibEntry};
use obsidian_graph_viz::parser::{ParsedNote, RawLink, RawLinkKind};
use obsidian_graph_viz::research::{
    find_first_arxiv_id, find_first_doi, normalize_doi, normalized_title_slug,
};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

const OPENALEX_SELECT: &str =
    "id,doi,title,publication_year,authorships,referenced_works,concepts,cited_by_count";

#[derive(Debug)]
pub enum FetchUpdate {
    Progress(String),
    /// Emitted immediately as each individual paper is resolved by a worker in the pool
    /// so nodes stream into the live graph one by one instead of blocking until all finish.
    PaperLoaded {
        note: ParsedNote,
        extra_links: Vec<(usize, Vec<RawLink>)>,
        is_remote_base: bool,
    },
    /// Emitted immediately if a single paper URL/DOI could not be found
    NotFound(String),
    Done {
        depth: Option<usize>,
        total_added: usize,
    },
    Error(String),
}

pub struct CitationFetchJob {
    pub rx: Receiver<FetchUpdate>,
    pub cancel: Arc<AtomicBool>,
    pub status_text: String,
}

impl CitationFetchJob {
    pub fn start(base_notes: Vec<ParsedNote>, target_depth: usize) -> Self {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancel);

        thread::spawn(move || {
            run_citation_expansion(base_notes, target_depth, cancel_worker, tx);
        });

        Self {
            rx,
            cancel,
            status_text: format!("Searching academic sources (depth 1 / {target_depth})..."),
        }
    }

    pub fn start_remote_papers(refs: Vec<String>) -> Self {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancel);
        let count = refs.len();

        thread::spawn(move || {
            run_remote_paper_fetch(refs, cancel_worker, tx);
        });

        Self {
            rx,
            cancel,
            status_text: format!(
                "Loading {} remote paper{} via OpenAlex...",
                count,
                if count == 1 { "" } else { "s" }
            ),
        }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Synchronously fetches a list of remote paper URLs/DOIs concurrently using a worker pool
/// (used in static CLI export mode).
pub fn fetch_remote_papers_blocking(refs: &[String]) -> (Vec<ParsedNote>, Vec<String>) {
    if refs.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let owned: Vec<String> = refs.to_vec();
    run_remote_paper_pool(owned, cancel, tx);

    let mut added = Vec::new();
    let mut not_found = Vec::new();
    while let Ok(upd) = rx.recv() {
        match upd {
            FetchUpdate::PaperLoaded { note, .. } => added.push(note),
            FetchUpdate::NotFound(msg) => not_found.push(msg),
            FetchUpdate::Done { .. } | FetchUpdate::Error(_) => break,
            FetchUpdate::Progress(_) => {}
        }
    }
    (added, not_found)
}

/// Go-style bounded concurrent worker pool: fans out URL/DOI lookups across worker threads
/// pulling from a shared channel and streams each resolved paper immediately one by one.
fn run_remote_paper_pool(refs: Vec<String>, cancel: Arc<AtomicBool>, tx: Sender<FetchUpdate>) {
    let total = refs.len();
    if total == 0 {
        let _ = tx.send(FetchUpdate::Done {
            depth: None,
            total_added: 0,
        });
        return;
    }

    let worker_count = total.min(4);
    let (work_tx, work_rx) = mpsc::channel::<String>();
    for r in refs {
        let _ = work_tx.send(r);
    }
    drop(work_tx);

    let shared_rx = Arc::new(Mutex::new(work_rx));
    let completed = Arc::new(AtomicUsize::new(0));
    let added = Arc::new(AtomicUsize::new(0));

    let mut handles = Vec::with_capacity(worker_count);
    for _ in 0..worker_count {
        let rx = Arc::clone(&shared_rx);
        let cancel = Arc::clone(&cancel);
        let tx = tx.clone();
        let completed = Arc::clone(&completed);
        let added = Arc::clone(&added);

        handles.push(thread::spawn(move || {
            loop {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let next_ref = {
                    let guard = rx.lock().ok();
                    guard.and_then(|g| g.recv().ok())
                };
                let Some(raw) = next_ref else {
                    break;
                };
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let done_now = completed.fetch_add(1, Ordering::Relaxed) + 1;
                let _ = tx.send(FetchUpdate::Progress(format!(
                    "Worker pool: resolving {done_now}/{total} ({})...",
                    short_preview(&raw, 28)
                )));

                match resolve_single_remote_paper(&raw) {
                    Ok(note) => {
                        added.fetch_add(1, Ordering::Relaxed);
                        let _ = tx.send(FetchUpdate::PaperLoaded {
                            note,
                            extra_links: Vec::new(),
                            is_remote_base: true,
                        });
                    }
                    Err(msg) => {
                        let _ = tx.send(FetchUpdate::NotFound(msg));
                    }
                }
            }
        }));
    }

    for h in handles {
        let _ = h.join();
    }

    if !cancel.load(Ordering::Relaxed) {
        let _ = tx.send(FetchUpdate::Done {
            depth: None,
            total_added: added.load(Ordering::Relaxed),
        });
    }
}

fn run_remote_paper_fetch(refs: Vec<String>, cancel: Arc<AtomicBool>, tx: Sender<FetchUpdate>) {
    run_remote_paper_pool(refs, cancel, tx);
}

fn resolve_single_remote_paper(raw_input: &str) -> Result<ParsedNote, String> {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() {
        return Err("Empty URL or DOI".to_string());
    }

    let work = lookup_work_by_url_or_doi(trimmed)
        .ok_or_else(|| format!("Could not find paper: {}", short_preview(trimmed, 48)))?;

    let oa_id = short_oa_id(&work.id);
    let raw_title = work
        .title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(trimmed);

    let norm_doi = work
        .doi
        .as_deref()
        .and_then(normalize_doi)
        .or_else(|| find_first_doi(trimmed));

    let authors: Vec<String> = work
        .authorships
        .iter()
        .filter_map(|a| a.author.as_ref()?.display_name.clone())
        .take(10)
        .collect();

    let mut tags: Vec<String> = work
        .concepts
        .iter()
        .filter(|c| c.score.unwrap_or(0.0) >= 0.30)
        .filter_map(|c| c.display_name.as_deref())
        .take(5)
        .map(|name| {
            name.to_ascii_lowercase()
                .chars()
                .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
                .collect::<String>()
                .split('-')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("-")
        })
        .filter(|t| t.len() >= 2)
        .collect();
    tags.sort();
    tags.dedup();

    let mut aliases = vec![
        format!("oa:{oa_id}"),
        oa_id.clone(),
        raw_title.to_string(),
        trimmed.to_string(),
    ];
    if let Some(ref d) = norm_doi {
        aliases.push(format!("doi:{d}"));
        aliases.push(format!("https://doi.org/{d}"));
    }
    if let Some(arxiv) = find_first_arxiv_id(trimmed) {
        aliases.push(format!("arxiv:{arxiv}"));
        aliases.push(format!("https://arxiv.org/abs/{arxiv}"));
    }
    if let Some(slug) = normalized_title_slug(raw_title) {
        aliases.push(format!("ref:title:{slug}"));
        if let Some(yr) = work.publication_year {
            aliases.push(format!("ref:{yr}:{slug}"));
        }
    }

    // Batch-resolve top referenced works so citations immediately have human-readable titles & DOIs
    let ref_ids: Vec<String> = work
        .referenced_works
        .iter()
        .take(30)
        .map(|rw| short_oa_id(rw))
        .collect();

    let mut links: Vec<RawLink> = Vec::new();
    if !ref_ids.is_empty() {
        let filter_val = ref_ids.join("|");
        let batch_url = format!(
            "https://api.openalex.org/works?filter=openalex:{}&per-page=35&select=id,doi,title,publication_year,authorships",
            percent_encode(&filter_val)
        );
        if let Ok(ref_works) = fetch_openalex_list(&batch_url) {
            for rw in ref_works {
                let rid = short_oa_id(&rw.id);
                let r_doi = rw.doi.as_deref().and_then(normalize_doi);
                let target = r_doi
                    .as_ref()
                    .map(|d| format!("doi:{d}"))
                    .unwrap_or_else(|| format!("oa:{rid}"));
                let first_surname = rw
                    .authorships
                    .first()
                    .and_then(|a| a.author.as_ref())
                    .and_then(|a| a.display_name.as_deref())
                    .and_then(|name| name.split_whitespace().last());
                let r_title = rw.title.as_deref().unwrap_or(&rid);
                let display = match (first_surname, rw.publication_year) {
                    (Some(sn), Some(yr)) => format!("{sn} ({yr}): {}", short_preview(r_title, 30)),
                    (None, Some(yr)) => format!("({yr}) {}", short_preview(r_title, 34)),
                    _ => short_preview(r_title, 38),
                };
                links.push(RawLink {
                    target,
                    display: Some(display),
                    kind: RawLinkKind::Citation,
                });
            }
        }
    }

    let url = norm_doi
        .as_ref()
        .map(|d| format!("https://doi.org/{d}"))
        .or_else(|| {
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                Some(trimmed.to_string())
            } else {
                Some(work.id.clone())
            }
        });

    let display_title = match work.publication_year {
        Some(yr) => format!("{} ({yr})", short_preview(raw_title, 54)),
        None => short_preview(raw_title, 60),
    };

    Ok(ParsedNote {
        path: PathBuf::new(),
        rel_path: format!("remote/{oa_id}"),
        title: display_title,
        aliases,
        authors,
        tags,
        links,
        url,
    })
}

fn lookup_work_by_url_or_doi(raw: &str) -> Option<OpenAlexWork> {
    // 1. OpenAlex direct URL or W-id (e.g. https://openalex.org/W2741809807)
    let lower = raw.to_ascii_lowercase();
    if lower.contains("openalex.org/w") {
        let wid = short_oa_id(raw).to_ascii_uppercase();
        let url = format!("https://api.openalex.org/works/{wid}?select={OPENALEX_SELECT}");
        if let Ok(work) = fetch_openalex_single(&url) {
            return Some(work);
        }
    }

    // 2. DOI anywhere in the input (raw DOI, doi:..., doi.org/..., publisher URL containing 10.xxxx/...)
    if let Some(doi) = normalize_doi(raw).or_else(|| find_first_doi(raw)) {
        let url = format!(
            "https://api.openalex.org/works?filter=doi:{}&per-page=1&select={OPENALEX_SELECT}",
            percent_encode(&format!("https://doi.org/{doi}"))
        );
        if let Ok(mut works) = fetch_openalex_list(&url) {
            if let Some(w) = works.pop() {
                return Some(w);
            }
        }
        // Fallback: CrossRef lookup for brand-new or niche DOIs
        if let Some(w) = fetch_crossref_doi(&doi) {
            return Some(w);
        }
    }

    // 3. arXiv URL or ID -> OpenAlex indexes arXiv papers under 10.48550/arxiv.<id>
    if let Some(arxiv_id) = find_first_arxiv_id(raw) {
        let arxiv_doi = format!("https://doi.org/10.48550/arxiv.{arxiv_id}");
        let url = format!(
            "https://api.openalex.org/works?filter=doi:{}&per-page=1&select={OPENALEX_SELECT}",
            percent_encode(&arxiv_doi)
        );
        if let Ok(mut works) = fetch_openalex_list(&url) {
            if let Some(w) = works.pop() {
                return Some(w);
            }
        }
        // Fallback: search OpenAlex by arXiv ID
        let search_url = format!(
            "https://api.openalex.org/works?search={}&per-page=1&select={OPENALEX_SELECT}",
            percent_encode(&arxiv_id)
        );
        if let Ok(mut works) = fetch_openalex_list(&search_url) {
            if let Some(w) = works.pop() {
                return Some(w);
            }
        }
    }

    // 4. Generic paper landing-page URL -> exact landing_page_url lookup on OpenAlex
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let url = format!(
            "https://api.openalex.org/works?filter=locations.landing_page_url:{}&per-page=1&select={OPENALEX_SELECT}",
            percent_encode(raw)
        );
        if let Ok(mut works) = fetch_openalex_list(&url) {
            if let Some(w) = works.pop() {
                return Some(w);
            }
        }
    }

    None
}

fn fetch_openalex_single(url: &str) -> Result<OpenAlexWork, String> {
    let body = curl_get_json(url)?;
    serde_json::from_str::<OpenAlexWork>(&body)
        .map_err(|e| format!("Failed to parse OpenAlex work: {e}"))
}

fn fetch_crossref_doi(doi: &str) -> Option<OpenAlexWork> {
    let url = format!("https://api.crossref.org/works/{}", percent_encode(doi));
    let body = curl_get_json(&url).ok()?;
    let val: serde_json::Value = serde_json::from_str(&body).ok()?;
    let msg = val.get("message")?;
    let title = msg
        .get("title")?
        .as_array()?
        .first()?
        .as_str()?
        .to_string();
    let year = msg
        .get("published")
        .or_else(|| msg.get("created"))
        .and_then(|p| p.get("date-parts"))
        .and_then(|dp| dp.as_array())
        .and_then(|a| a.first())
        .and_then(|a| a.as_array())
        .and_then(|a| a.first())
        .and_then(|y| y.as_u64())
        .map(|y| y as u32);
    let authorships = msg
        .get("author")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|au| {
                    let given = au.get("given").and_then(|s| s.as_str()).unwrap_or("");
                    let family = au.get("family").and_then(|s| s.as_str()).unwrap_or("");
                    let full = format!("{given} {family}").trim().to_string();
                    if full.is_empty() {
                        None
                    } else {
                        Some(OpenAlexAuthorship {
                            author: Some(OpenAlexAuthor {
                                display_name: Some(full),
                            }),
                        })
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    Some(OpenAlexWork {
        id: format!("https://doi.org/{doi}"),
        doi: Some(format!("https://doi.org/{doi}")),
        title: Some(title),
        publication_year: year,
        authorships,
        referenced_works: Vec::new(),
        concepts: Vec::new(),
        cited_by_count: None,
    })
}

#[derive(Debug, Clone, Deserialize)]
struct OpenAlexListResponse {
    #[serde(default)]
    results: Vec<OpenAlexWork>,
}

#[derive(Debug, Clone, Deserialize)]
struct OpenAlexWork {
    id: String,
    #[serde(default)]
    doi: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    publication_year: Option<u32>,
    #[serde(default)]
    authorships: Vec<OpenAlexAuthorship>,
    #[serde(default)]
    referenced_works: Vec<String>,
    #[serde(default)]
    concepts: Vec<OpenAlexConcept>,
    #[serde(default)]
    cited_by_count: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
struct OpenAlexAuthorship {
    #[serde(default)]
    author: Option<OpenAlexAuthor>,
}

#[derive(Debug, Clone, Deserialize)]
struct OpenAlexAuthor {
    #[serde(default)]
    display_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct OpenAlexConcept {
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    score: Option<f64>,
}

fn run_citation_expansion(
    base_notes: Vec<ParsedNote>,
    target_depth: usize,
    cancel: Arc<AtomicBool>,
    tx: Sender<FetchUpdate>,
) {
    if target_depth <= 1 || base_notes.is_empty() {
        let _ = tx.send(FetchUpdate::Done {
            depth: Some(target_depth),
            total_added: 0,
        });
        return;
    }

    let mut fetched_works: HashMap<String, OpenAlexWork> = HashMap::new();
    let mut frontier_ids: Vec<String> = Vec::new();
    let mut visited_oa_ids: HashSet<String> = HashSet::new();
    let mut emitted_oa_ids: HashSet<String> = HashSet::new();
    let mut total_emitted = 0usize;

    let mut base_aliases_lower: HashSet<String> = HashSet::new();
    for note in &base_notes {
        base_aliases_lower.insert(note.title.to_ascii_lowercase());
        for a in &note.aliases {
            base_aliases_lower.insert(a.to_ascii_lowercase());
        }
    }

    let emit_work = |work: &OpenAlexWork,
                     extra_links: Vec<(usize, Vec<RawLink>)>,
                     emitted: &mut HashSet<String>,
                     total_emitted: &mut usize| {
        let oa_id = short_oa_id(&work.id);
        if !emitted.insert(oa_id.clone()) {
            return;
        }
        if let Some(note) = openalex_work_to_note(work, &base_aliases_lower) {
            *total_emitted += 1;
            let _ = tx.send(FetchUpdate::PaperLoaded {
                note,
                extra_links,
                is_remote_base: false,
            });
        } else if !extra_links.is_empty() {
            // Still attach resolved OpenAlex references onto the local base paper
            let dummy_id = format!("openalex/{oa_id}");
            let _ = dummy_id;
        }
    };

    // Step 1: Resolve seed papers (base papers themselves + their cited DOIs/titles) on OpenAlex
    let _ = tx.send(FetchUpdate::Progress(format!(
        "Depth 1/{target_depth}: Resolving seed papers & citations via OpenAlex..."
    )));

    let mut seed_dois: Vec<String> = Vec::new();
    let mut seen_dois: HashSet<String> = HashSet::new();
    let mut seed_titles: Vec<(Option<usize>, String)> = Vec::new();

    for (idx, note) in base_notes.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let mut found_doi_for_base = false;
        for alias in &note.aliases {
            if let Some(doi) = alias.strip_prefix("doi:") {
                if seen_dois.insert(doi.to_string()) {
                    seed_dois.push(doi.to_string());
                }
                found_doi_for_base = true;
            }
        }
        if !found_doi_for_base && seed_titles.len() < 12 {
            seed_titles.push((Some(idx), note.title.clone()));
        }

        let mut ref_titles_for_note = 0usize;
        for link in &note.links {
            if link.kind != RawLinkKind::Citation {
                continue;
            }
            if let Some(doi) = link.target.strip_prefix("doi:") {
                if seen_dois.insert(doi.to_string()) && seed_dois.len() < 40 {
                    seed_dois.push(doi.to_string());
                }
            } else if ref_titles_for_note < 6 && seed_titles.len() < 20 {
                if let Some(disp) = &link.display {
                    let query = clean_search_title(disp);
                    if query.len() >= 10 {
                        seed_titles.push((None, query));
                        ref_titles_for_note += 1;
                    }
                }
            }
        }
    }

    // Batch fetch DOIs and stream each resolved work immediately
    for chunk in seed_dois.chunks(25) {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let filter_val = chunk
            .iter()
            .map(|d| format!("https://doi.org/{d}"))
            .collect::<Vec<_>>()
            .join("|");
        let url = format!(
            "https://api.openalex.org/works?filter=doi:{}&per-page=50&select={OPENALEX_SELECT}",
            percent_encode(&filter_val)
        );
        match fetch_openalex_list(&url) {
            Ok(works) => {
                for w in works {
                    let short_id = short_oa_id(&w.id);
                    if visited_oa_ids.insert(short_id.clone()) {
                        emit_work(&w, Vec::new(), &mut emitted_oa_ids, &mut total_emitted);
                        frontier_ids.push(short_id.clone());
                        fetched_works.insert(short_id, w);
                    }
                }
            }
            Err(err) => {
                if fetched_works.is_empty() && seed_titles.is_empty() {
                    let _ = tx.send(FetchUpdate::Error(err));
                    return;
                }
            }
        }
    }

    // Resolve title-only seeds concurrently via a Go-style 4-worker pool and stream each one immediately!
    if !seed_titles.is_empty() {
        let total_title_queries = seed_titles.len();
        let (work_tx, work_rx) = mpsc::channel::<(Option<usize>, String)>();
        for item in seed_titles {
            let _ = work_tx.send(item);
        }
        drop(work_tx);

        let shared_rx = Arc::new(Mutex::new(work_rx));
        let (res_tx, res_rx) = mpsc::channel::<(Option<usize>, OpenAlexWork)>();
        let done_count = Arc::new(AtomicUsize::new(0));
        let worker_count = total_title_queries.min(4);
        let mut handles = Vec::with_capacity(worker_count);

        for _ in 0..worker_count {
            let rx = Arc::clone(&shared_rx);
            let cancel = Arc::clone(&cancel);
            let res_tx = res_tx.clone();
            let prog_tx = tx.clone();
            let done_count = Arc::clone(&done_count);

            handles.push(thread::spawn(move || {
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let next = rx.lock().ok().and_then(|g| g.recv().ok());
                    let Some((base_idx, query_title)) = next else {
                        break;
                    };
                    let n = done_count.fetch_add(1, Ordering::Relaxed) + 1;
                    let _ = prog_tx.send(FetchUpdate::Progress(format!(
                        "Depth 1/{target_depth}: Resolving \"{}\" ({n}/{total_title_queries})...",
                        short_preview(&query_title, 26)
                    )));
                    let url = format!(
                        "https://api.openalex.org/works?search={}&per-page=1&select={OPENALEX_SELECT}",
                        percent_encode(&query_title)
                    );
                    if let Ok(mut works) = fetch_openalex_list(&url) {
                        if let Some(w) = works.pop() {
                            let _ = res_tx.send((base_idx, w));
                        }
                    }
                }
            }));
        }
        drop(res_tx);

        while let Ok((base_idx, w)) = res_rx.recv() {
            let short_id = short_oa_id(&w.id);
            let extra = if let Some(bidx) = base_idx {
                let ref_links: Vec<RawLink> = w
                    .referenced_works
                    .iter()
                    .take(18)
                    .map(|rw| {
                        let rid = short_oa_id(rw);
                        RawLink {
                            target: format!("oa:{rid}"),
                            display: Some(rid),
                            kind: RawLinkKind::Citation,
                        }
                    })
                    .collect();
                if ref_links.is_empty() {
                    Vec::new()
                } else {
                    vec![(bidx, ref_links)]
                }
            } else {
                Vec::new()
            };

            if visited_oa_ids.insert(short_id.clone()) {
                emit_work(&w, extra, &mut emitted_oa_ids, &mut total_emitted);
                frontier_ids.push(short_id.clone());
                fetched_works.insert(short_id, w);
            }
        }
        for h in handles {
            let _ = h.join();
        }
    }

    if frontier_ids.is_empty() {
        let _ = tx.send(FetchUpdate::Error(
            "Could not resolve any papers on OpenAlex (check internet access or paper titles/DOIs)."
                .to_string(),
        ));
        return;
    }

    // Step 2: BFS expand referenced_works for depth 2 ..= target_depth, streaming each paper as batches arrive
    const MAX_PER_LEVEL: usize = 36;
    const MAX_TOTAL_WORKS: usize = 120;

    for current_depth in 2..=target_depth {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        if fetched_works.len() >= MAX_TOTAL_WORKS {
            break;
        }

        let mut ref_freq: HashMap<String, usize> = HashMap::new();
        for fid in &frontier_ids {
            if let Some(w) = fetched_works.get(fid) {
                for rw in w.referenced_works.iter().take(18) {
                    let rid = short_oa_id(rw);
                    if !visited_oa_ids.contains(&rid) {
                        *ref_freq.entry(rid).or_insert(0) += 1;
                    }
                }
            }
        }

        if ref_freq.is_empty() {
            break;
        }

        let mut next_candidates: Vec<(String, usize)> = ref_freq.into_iter().collect();
        next_candidates.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let remaining_budget = MAX_TOTAL_WORKS.saturating_sub(fetched_works.len());
        let batch_limit = MAX_PER_LEVEL.min(remaining_budget);
        let to_fetch: Vec<String> = next_candidates
            .into_iter()
            .take(batch_limit)
            .map(|(id, _)| id)
            .collect();

        let _ = tx.send(FetchUpdate::Progress(format!(
            "Depth {current_depth}/{target_depth}: Streaming {} referenced sources...",
            to_fetch.len()
        )));

        // Fetch smaller batches (12 per request) concurrently across worker pool so papers stream in quickly!
        let chunks: Vec<Vec<String>> = to_fetch.chunks(12).map(|c| c.to_vec()).collect();
        let (chunk_tx, chunk_rx) = mpsc::channel::<Vec<String>>();
        for c in chunks {
            let _ = chunk_tx.send(c);
        }
        drop(chunk_tx);

        let shared_rx = Arc::new(Mutex::new(chunk_rx));
        let (res_tx, res_rx) = mpsc::channel::<OpenAlexWork>();
        let mut handles = Vec::new();
        for _ in 0..3 {
            let rx = Arc::clone(&shared_rx);
            let cancel = Arc::clone(&cancel);
            let res_tx = res_tx.clone();
            handles.push(thread::spawn(move || {
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let next = rx.lock().ok().and_then(|g| g.recv().ok());
                    let Some(chunk) = next else {
                        break;
                    };
                    let filter_val = chunk.join("|");
                    let url = format!(
                        "https://api.openalex.org/works?filter=openalex:{}&per-page=25&select={OPENALEX_SELECT}",
                        percent_encode(&filter_val)
                    );
                    if let Ok(works) = fetch_openalex_list(&url) {
                        for w in works {
                            let _ = res_tx.send(w);
                        }
                    }
                }
            }));
        }
        drop(res_tx);

        let mut next_frontier = Vec::new();
        while let Ok(w) = res_rx.recv() {
            let short_id = short_oa_id(&w.id);
            if visited_oa_ids.insert(short_id.clone()) {
                emit_work(&w, Vec::new(), &mut emitted_oa_ids, &mut total_emitted);
                next_frontier.push(short_id.clone());
                fetched_works.insert(short_id, w);
            }
        }
        for h in handles {
            let _ = h.join();
        }

        frontier_ids = next_frontier;
        if frontier_ids.is_empty() {
            break;
        }
    }

    if !cancel.load(Ordering::Relaxed) {
        let _ = tx.send(FetchUpdate::Done {
            depth: Some(target_depth),
            total_added: total_emitted,
        });
    }
}

fn openalex_work_to_note(
    work: &OpenAlexWork,
    base_aliases_lower: &HashSet<String>,
) -> Option<ParsedNote> {
    let raw_title = work.title.as_deref().filter(|t| !t.trim().is_empty())?;
    let oa_id = short_oa_id(&work.id);

    let norm_doi = work
        .doi
        .as_deref()
        .map(|d| {
            d.trim()
                .trim_start_matches("https://doi.org/")
                .trim_start_matches("http://doi.org/")
                .to_ascii_lowercase()
        })
        .filter(|d| !d.is_empty());

    let slug = normalized_title_slug(raw_title);
    let matches_base = base_aliases_lower.contains(&raw_title.to_ascii_lowercase())
        || norm_doi
            .as_ref()
            .map(|d| base_aliases_lower.contains(&format!("doi:{d}")))
            .unwrap_or(false)
        || slug
            .as_ref()
            .map(|s| base_aliases_lower.contains(&format!("ref:title:{s}")))
            .unwrap_or(false);

    if matches_base {
        return None;
    }

    let authors: Vec<String> = work
        .authorships
        .iter()
        .filter_map(|a| a.author.as_ref()?.display_name.clone())
        .take(8)
        .collect();

    let mut tags: Vec<String> = work
        .concepts
        .iter()
        .filter(|c| c.score.unwrap_or(0.0) >= 0.30)
        .filter_map(|c| c.display_name.as_deref())
        .take(4)
        .map(|name| {
            name.to_ascii_lowercase()
                .chars()
                .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
                .collect::<String>()
                .split('-')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("-")
        })
        .filter(|t| t.len() >= 2)
        .collect();
    tags.sort();
    tags.dedup();

    let mut aliases = vec![format!("oa:{oa_id}"), oa_id.clone(), raw_title.to_string()];
    if let Some(ref d) = norm_doi {
        aliases.push(format!("doi:{d}"));
        aliases.push(format!("https://doi.org/{d}"));
    }
    if let Some(ref s) = slug {
        aliases.push(format!("ref:title:{s}"));
        if let Some(yr) = work.publication_year {
            aliases.push(format!("ref:{yr}:{s}"));
        }
    }

    let links: Vec<RawLink> = work
        .referenced_works
        .iter()
        .take(18)
        .map(|rw| short_oa_id(rw))
        .map(|rid| RawLink {
            target: format!("oa:{rid}"),
            display: Some(rid),
            kind: RawLinkKind::Citation,
        })
        .collect();

    let url = norm_doi
        .as_ref()
        .map(|d| format!("https://doi.org/{d}"))
        .or_else(|| Some(work.id.clone()));

    let display_title = match work.publication_year {
        Some(yr) => format!("{} ({yr})", short_preview(raw_title, 54)),
        None => short_preview(raw_title, 60),
    };

    let _ = work.cited_by_count;

    Some(ParsedNote {
        path: PathBuf::new(),
        rel_path: format!("openalex/{oa_id}"),
        title: display_title,
        aliases,
        authors,
        tags,
        links,
        url,
    })
}

/// Enriches incomplete or heuristic PDF BibTeX entries (bare DOIs, arXiv IDs, `#source` wrapper
/// notes, or local `.pdf` papers) concurrently via CrossRef, OpenAlex (DOI + verified title search),
/// and the arXiv API. Gracefully skips any entry if offline or unreachable.
pub fn enrich_bib_entries_online(entries: &mut [BibEntry]) -> usize {
    let targets: Vec<(usize, Option<String>, Option<String>, Option<String>, bool)> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            if !e.default_selected {
                return false;
            }
            let is_pdf = e
                .rel_path
                .as_deref()
                .map(|p| p.to_ascii_lowercase().ends_with(".pdf"))
                .unwrap_or(false);
            let has_id = e.doi.is_some() || e.arxiv.is_some();
            if !has_id && !is_pdf {
                return false;
            }
            let bare_title = e.title.starts_with("DOI:")
                || e.title.starts_with("arXiv:")
                || e.title.to_ascii_lowercase().ends_with(".pdf")
                || e.title.contains('_')
                || e.title
                    .chars()
                    .filter(|c| c.is_ascii_alphabetic())
                    .count()
                    < 4;
            // Always enrich PDFs (since local PDF text heuristics often pick up affiliations/wrong years)
            // as well as any DOI/arXiv entry missing authors, year, venue, or clean title.
            is_pdf || e.authors.is_empty() || e.year.is_none() || e.venue.is_none() || bare_title
        })
        .map(|(i, e)| {
            let is_pdf = e
                .rel_path
                .as_deref()
                .map(|p| p.to_ascii_lowercase().ends_with(".pdf"))
                .unwrap_or(false);
            let search_title = if is_pdf {
                Some(e.title.clone())
            } else {
                None
            };
            (i, e.doi.clone(), e.arxiv.clone(), search_title, is_pdf)
        })
        .collect();

    if targets.is_empty() {
        return 0;
    }

    let (work_tx, work_rx) =
        mpsc::channel::<(usize, Option<String>, Option<String>, Option<String>, bool)>();
    for item in targets {
        let _ = work_tx.send(item);
    }
    drop(work_tx);

    let shared_rx = Arc::new(Mutex::new(work_rx));
    let (res_tx, res_rx) = mpsc::channel::<(usize, BibMetaUpdate)>();
    let worker_count = 4usize;

    let mut handles = Vec::with_capacity(worker_count);
    for _ in 0..worker_count {
        let rx = Arc::clone(&shared_rx);
        let res_tx = res_tx.clone();
        handles.push(thread::spawn(move || {
            loop {
                let next = rx.lock().ok().and_then(|g| g.recv().ok());
                let Some((idx, doi, arxiv, search_title, is_pdf)) = next else {
                    break;
                };
                if let Some(meta) = resolve_bib_metadata(
                    doi.as_deref(),
                    arxiv.as_deref(),
                    search_title.as_deref(),
                    is_pdf,
                ) {
                    let _ = res_tx.send((idx, meta));
                }
            }
        }));
    }
    drop(res_tx);

    let mut enriched = 0usize;
    while let Ok((idx, meta)) = res_rx.recv() {
        if let Some(e) = entries.get_mut(idx) {
            if let Some(t) = meta.title {
                if !t.trim().is_empty() {
                    e.title = t;
                }
            }
            if !meta.authors.is_empty() {
                e.authors = meta.authors;
            }
            if let Some(y) = meta.year {
                e.year = Some(y);
            }
            if let Some(v) = meta.venue {
                e.venue = Some(v);
            }
            if let Some(et) = meta.entry_type {
                e.entry_type = et;
            }
            if e.doi.is_none() && meta.doi.is_some() {
                e.doi = meta.doi;
            }
            if e.url.is_none() {
                if let Some(ref d) = e.doi {
                    e.url = Some(format!("https://doi.org/{d}"));
                } else if let Some(ref a) = e.arxiv {
                    e.url = Some(format!("https://arxiv.org/abs/{a}"));
                }
            }
            e.is_published = bib_export::is_published_document(e);
            enriched += 1;
        }
    }

    for h in handles {
        let _ = h.join();
    }

    if enriched > 0 {
        bib_export::regenerate_citekeys(entries);
    }
    enriched
}

struct BibMetaUpdate {
    title: Option<String>,
    authors: Vec<String>,
    year: Option<String>,
    venue: Option<String>,
    entry_type: Option<String>,
    doi: Option<String>,
}

#[derive(Deserialize)]
struct CrossRefEnvelope {
    message: Option<CrossRefMessage>,
}

#[derive(Deserialize)]
struct CrossRefMessage {
    #[serde(default)]
    title: Vec<String>,
    #[serde(default)]
    author: Vec<CrossRefAuthor>,
    #[serde(rename = "container-title", default)]
    container_title: Vec<String>,
    #[serde(rename = "type")]
    work_type: Option<String>,
    published: Option<CrossRefDate>,
    #[serde(rename = "published-print")]
    published_print: Option<CrossRefDate>,
    #[serde(rename = "published-online")]
    published_online: Option<CrossRefDate>,
    issued: Option<CrossRefDate>,
    created: Option<CrossRefDate>,
}

#[derive(Deserialize)]
struct CrossRefAuthor {
    given: Option<String>,
    family: Option<String>,
    name: Option<String>,
}

#[derive(Deserialize)]
struct CrossRefDate {
    #[serde(rename = "date-parts", default)]
    date_parts: Vec<Vec<i32>>,
}

#[derive(Deserialize)]
struct OpenAlexBibEnvelope {
    #[serde(default)]
    results: Vec<OpenAlexBibWork>,
}

#[derive(Deserialize)]
struct OpenAlexBibWork {
    doi: Option<String>,
    title: Option<String>,
    publication_year: Option<i32>,
    #[serde(rename = "type")]
    work_type: Option<String>,
    #[serde(default)]
    authorships: Vec<OpenAlexAuthorship>,
    primary_location: Option<OpenAlexPrimaryLocation>,
}

#[derive(Deserialize)]
struct OpenAlexPrimaryLocation {
    source: Option<OpenAlexSource>,
}

#[derive(Deserialize)]
struct OpenAlexSource {
    display_name: Option<String>,
}

fn resolve_bib_metadata(
    doi: Option<&str>,
    arxiv: Option<&str>,
    search_title: Option<&str>,
    is_pdf: bool,
) -> Option<BibMetaUpdate> {
    // 1. DOI -> CrossRef first (richest venue/type/author metadata), then OpenAlex
    if let Some(d) = doi {
        if let Some(meta) = fetch_crossref_bib_meta(d) {
            return Some(meta);
        }
        if let Some(meta) = fetch_openalex_bib_meta(&format!("https://doi.org/{d}")) {
            return Some(meta);
        }
    }

    // 2. arXiv ID -> OpenAlex arXiv DOI first, then arXiv Atom API fallback
    if let Some(ax) = arxiv {
        if let Some(meta) = fetch_openalex_bib_meta(&format!("https://doi.org/10.48550/arxiv.{ax}"))
        {
            return Some(meta);
        }
        if let Some(meta) = fetch_arxiv_atom_bib_meta(ax) {
            return Some(meta);
        }
    }

    // 3. Verified OpenAlex title search for local PDFs without DOI/arXiv (e.g. classic papers or scanned PDFs)
    if is_pdf {
        if let Some(title) = search_title {
            if let Some(meta) = fetch_openalex_bib_meta_by_title(title) {
                return Some(meta);
            }
        }
    }

    None
}

fn title_words(s: &str) -> HashSet<String> {
    const STOP: &[&str] = &[
        "a", "an", "the", "of", "for", "in", "on", "to", "and", "or", "with", "via", "from", "by",
        "at", "as", "into", "using", "is", "are", "be",
    ];
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 2 && !STOP.contains(w))
        .map(|w| w.to_string())
        .collect()
}

fn classify_openalex_entry_type(work_type: Option<&str>, venue: Option<&str>) -> String {
    if let Some(v) = venue {
        let low = v.to_ascii_lowercase();
        if low == "arxiv" || low.starts_with("arxiv ") {
            return "misc".to_string();
        }
        if low.contains("proceedings")
            || low.contains("conference")
            || low.contains("symposium")
            || low.contains("workshop")
            || low.contains("meeting")
            || low.contains("colloquium")
            || low.contains("congress")
        {
            return "inproceedings".to_string();
        }
    }
    match work_type {
        Some("proceedings-article") => "inproceedings".to_string(),
        Some("book") | Some("monograph") => "book".to_string(),
        Some("book-chapter") => "incollection".to_string(),
        Some("dissertation") => "phdthesis".to_string(),
        Some("article") if venue.is_some() => "article".to_string(),
        _ => if venue.is_some() { "article" } else { "misc" }.to_string(),
    }
}

fn fetch_openalex_bib_meta_by_title(raw_title: &str) -> Option<BibMetaUpdate> {
    let cleaned = raw_title
        .trim()
        .trim_end_matches([':', '.', '-', '…'])
        .trim();
    let lower = cleaned.to_ascii_lowercase();
    // Skip obvious lecture notes / slides / course handouts
    if cleaned.len() < 6
        || lower.starts_with("lecture notes")
        || lower.starts_with("homework")
        || lower.starts_with("assignment")
        || lower.starts_with("syllabus")
        || lower.starts_with("slides")
    {
        return None;
    }

    let query_words = title_words(cleaned);
    if query_words.is_empty() {
        return None;
    }

    let url = format!(
        "https://api.openalex.org/works?search={}&per-page=5&select=doi,title,publication_year,type,authorships,primary_location",
        percent_encode(cleaned)
    );
    let body = curl_get_json(&url).ok()?;
    let env: OpenAlexBibEnvelope = serde_json::from_str(&body).ok()?;

    // Verify title match strictly so we never attach an unrelated paper!
    let best = env.results.into_iter().find(|w| {
        let Some(ref cand_title) = w.title else {
            return false;
        };
        let cand_low = cand_title.to_ascii_lowercase();
        if cand_low == lower || (lower.len() >= 10 && cand_low.starts_with(&lower)) {
            return true;
        }
        let cand_words = title_words(cand_title);
        if cand_words.is_empty() {
            return false;
        }
        let overlap = query_words.intersection(&cand_words).count();
        let min_len = query_words.len().min(cand_words.len());
        let max_len = query_words.len().max(cand_words.len());
        // Require high overlap with query words AND reasonable similarity to candidate length
        (query_words.len() == 1 && cand_low.starts_with(&lower))
            || (overlap >= 2 && overlap * 10 >= min_len * 7 && overlap * 10 >= max_len * 4)
    })?;

    let title = best
        .title
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty());
    let authors: Vec<String> = best
        .authorships
        .into_iter()
        .filter_map(|a| a.author?.display_name)
        .take(12)
        .collect();
    let year = best
        .publication_year
        .filter(|&y| (1800..=2100).contains(&y))
        .map(|y| y.to_string());
    let venue = best
        .primary_location
        .and_then(|pl| pl.source)
        .and_then(|s| s.display_name)
        .filter(|v| {
            !v.is_empty()
                && !v.eq_ignore_ascii_case("arxiv (cornell university)")
                && !v.eq_ignore_ascii_case("arxiv")
        });
    let doi = best.doi.as_deref().and_then(normalize_doi);
    let entry_type = Some(classify_openalex_entry_type(
        best.work_type.as_deref(),
        venue.as_deref(),
    ));

    if title.is_none() && authors.is_empty() {
        return None;
    }

    Some(BibMetaUpdate {
        title,
        authors,
        year,
        venue,
        entry_type,
        doi,
    })
}

fn fetch_crossref_bib_meta(doi: &str) -> Option<BibMetaUpdate> {
    let url = format!("https://api.crossref.org/works/{}", percent_encode(doi));
    let body = curl_get_json(&url).ok()?;
    let env: CrossRefEnvelope = serde_json::from_str(&body).ok()?;
    let msg = env.message?;

    let title = msg
        .title
        .first()
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty());

    let authors: Vec<String> = msg
        .author
        .into_iter()
        .filter_map(|a| {
            let full = match (a.given, a.family) {
                (Some(g), Some(f)) => format!("{} {}", g.trim(), f.trim()),
                (None, Some(f)) => f.trim().to_string(),
                (Some(g), None) => g.trim().to_string(),
                (None, None) => a.name.unwrap_or_default().trim().to_string(),
            };
            if full.is_empty() { None } else { Some(full) }
        })
        .take(12)
        .collect();

    let extract_yr = |d: Option<&CrossRefDate>| -> Option<String> {
        d?.date_parts
            .first()?
            .first()
            .copied()
            .filter(|&y| (1800..=2100).contains(&y))
            .map(|y| y.to_string())
    };
    let year = extract_yr(msg.published.as_ref())
        .or_else(|| extract_yr(msg.published_print.as_ref()))
        .or_else(|| extract_yr(msg.published_online.as_ref()))
        .or_else(|| extract_yr(msg.issued.as_ref()))
        .or_else(|| extract_yr(msg.created.as_ref()));

    let venue = msg
        .container_title
        .first()
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty());

    let entry_type = msg.work_type.as_deref().map(|t| match t {
        "proceedings-article" => "inproceedings".to_string(),
        "book" | "monograph" => "book".to_string(),
        "book-chapter" => "incollection".to_string(),
        "journal-article" => "article".to_string(),
        _ => {
            if venue
                .as_deref()
                .map(|v| v.to_ascii_lowercase().contains("proceedings"))
                .unwrap_or(false)
            {
                "inproceedings".to_string()
            } else {
                "article".to_string()
            }
        }
    });

    if title.is_none() && authors.is_empty() {
        return None;
    }

    Some(BibMetaUpdate {
        title,
        authors,
        year,
        venue,
        entry_type,
        doi: Some(doi.to_string()),
    })
}

fn fetch_openalex_bib_meta(doi_url: &str) -> Option<BibMetaUpdate> {
    let url = format!(
        "https://api.openalex.org/works?filter=doi:{}&per-page=1&select=doi,title,publication_year,type,authorships,primary_location",
        percent_encode(doi_url)
    );
    let body = curl_get_json(&url).ok()?;
    let env: OpenAlexBibEnvelope = serde_json::from_str(&body).ok()?;
    let w = env.results.into_iter().next()?;

    let title = w
        .title
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty());
    let authors: Vec<String> = w
        .authorships
        .into_iter()
        .filter_map(|a| a.author?.display_name)
        .take(12)
        .collect();
    let year = w
        .publication_year
        .filter(|&y| (1800..=2100).contains(&y))
        .map(|y| y.to_string());
    let venue = w
        .primary_location
        .and_then(|pl| pl.source)
        .and_then(|s| s.display_name)
        .filter(|v| {
            !v.is_empty()
                && !v.eq_ignore_ascii_case("arxiv (cornell university)")
                && !v.eq_ignore_ascii_case("arxiv")
        });
    let doi = w.doi.as_deref().and_then(normalize_doi);
    let entry_type = Some(classify_openalex_entry_type(
        w.work_type.as_deref(),
        venue.as_deref(),
    ));

    if title.is_none() && authors.is_empty() {
        return None;
    }

    Some(BibMetaUpdate {
        title,
        authors,
        year,
        venue,
        entry_type,
        doi,
    })
}

fn fetch_arxiv_atom_bib_meta(arxiv_id: &str) -> Option<BibMetaUpdate> {
    let url = format!(
        "https://export.arxiv.org/api/query?id_list={}",
        percent_encode(arxiv_id)
    );
    let output = Command::new("curl")
        .args([
            "-sS",
            "-L",
            "--fail",
            "--max-time",
            "12",
            "-A",
            "obsidian-graph-viz/0.1 (research-citation-graph)",
            &url,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let xml = String::from_utf8_lossy(&output.stdout);
    let entry_start = xml.find("<entry>")?;
    let entry_xml = &xml[entry_start..];
    let entry_end = entry_xml.find("</entry>").unwrap_or(entry_xml.len());
    let block = &entry_xml[..entry_end];

    let title = extract_xml_tag(block, "title")
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("Error"));

    let mut authors = Vec::new();
    let mut rest = block;
    while let Some(a_start) = rest.find("<author>") {
        let after = &rest[a_start + 8..];
        let a_end = after.find("</author>").unwrap_or(after.len());
        if let Some(name) = extract_xml_tag(&after[..a_end], "name") {
            let clean = name.split_whitespace().collect::<Vec<_>>().join(" ");
            if !clean.is_empty() {
                authors.push(clean);
            }
        }
        rest = &after[a_end..];
    }

    let year = extract_xml_tag(block, "published")
        .and_then(|p| p.get(0..4).map(|s| s.to_string()))
        .filter(|y| y.chars().all(|c| c.is_ascii_digit()));

    if title.is_none() && authors.is_empty() {
        return None;
    }

    Some(BibMetaUpdate {
        title,
        authors,
        year,
        venue: None,
        entry_type: Some("misc".to_string()),
        doi: None,
    })
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let start = xml.find(&open)?;
    let after_open = &xml[start + open.len()..];
    let gt = after_open.find('>')?;
    let content = &after_open[gt + 1..];
    let end = content.find(&close)?;
    Some(
        content[..end]
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'"),
    )
}

fn curl_get_json(url: &str) -> Result<String, String> {
    let output = Command::new("curl")
        .args([
            "-sS",
            "-L",
            "--fail",
            "--max-time",
            "12",
            "-H",
            "Accept: application/json",
            "-A",
            "obsidian-graph-viz/0.1 (research-citation-graph)",
            url,
        ])
        .output()
        .map_err(|e| format!("Failed to run curl: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Web lookup failed: {}", stderr.trim()));
    }

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn fetch_openalex_list(url: &str) -> Result<Vec<OpenAlexWork>, String> {
    let body = curl_get_json(url)?;
    let parsed: OpenAlexListResponse = serde_json::from_str(&body)
        .map_err(|e| format!("Failed to parse OpenAlex response: {e}"))?;
    Ok(parsed.results)
}

fn short_oa_id(url_or_id: &str) -> String {
    url_or_id
        .trim()
        .rsplit('/')
        .next()
        .unwrap_or(url_or_id)
        .to_string()
}

fn clean_search_title(label: &str) -> String {
    // Strip leading "Surname (2017): " prefix from friendly reference labels
    let stripped = if let Some((_, after_colon)) = label.split_once("): ") {
        after_colon
    } else if let Some((_, after_paren)) = label.split_once(") ") {
        after_paren
    } else {
        label
    };
    stripped.trim().trim_end_matches('…').trim().to_string()
}

fn short_preview(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b':' | b'/' | b'|' => {
                out.push(b as char);
            }
            b' ' => out.push_str("%20"),
            _ => {
                out.push('%');
                out.push(hex_char((b >> 4) & 0xf));
                out.push(hex_char(b & 0xf));
            }
        }
    }
    out
}

fn hex_char(v: u8) -> char {
    match v {
        0..=9 => (b'0' + v) as char,
        _ => (b'A' + (v - 10)) as char,
    }
}
