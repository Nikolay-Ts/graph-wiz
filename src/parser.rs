#[cfg(feature = "cli")]
use anyhow::{Context, Result, bail};
use regex::Regex;
#[cfg(feature = "cli")]
use std::collections::BTreeSet;
use std::collections::HashSet;
#[cfg(feature = "cli")]
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
#[cfg(feature = "cli")]
use walkdir::WalkDir;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawLinkKind {
    WikiLink,
    NoteEmbed,
    PdfEmbed,
    MarkdownLink,
    ImageEmbed,
    ExternalUrl,
    Citation,
}

#[derive(Debug, Clone)]
pub struct RawLink {
    pub target: String,
    pub display: Option<String>,
    pub kind: RawLinkKind,
}

#[derive(Debug, Clone)]
pub struct ParsedNote {
    pub path: PathBuf,
    pub rel_path: String,
    pub title: String,
    pub aliases: Vec<String>,
    pub authors: Vec<String>,
    pub tags: Vec<String>,
    pub links: Vec<RawLink>,
    pub url: Option<String>,
}

#[cfg(feature = "cli")]
const IGNORED_DIRS: &[&str] = &[".git", ".obsidian", ".trash", "node_modules", "target"];

const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "avif", "ico", "tif", "tiff", "heic", "heif",
    "jfif",
];

pub fn is_image_target(target: &str) -> bool {
    let clean = target
        .split(['?', '#'])
        .next()
        .unwrap_or(target)
        .trim()
        .to_ascii_lowercase();
    if clean.starts_with("data:image/") {
        return true;
    }
    let fname = clean.rsplit(['/', '\\']).next().unwrap_or(&clean).trim();
    if fname.starts_with("pasted image") {
        return true;
    }
    if let Some(ext) = Path::new(&clean).extension().and_then(|e| e.to_str()) {
        return IMAGE_EXTENSIONS.contains(&ext);
    }
    false
}

pub fn is_pdf_target(target: &str) -> bool {
    let clean = target
        .split(['?', '#'])
        .next()
        .unwrap_or(target)
        .trim()
        .to_ascii_lowercase();
    Path::new(&clean)
        .extension()
        .and_then(|e| e.to_str())
        .map(|ext| ext == "pdf")
        .unwrap_or(false)
}

pub fn is_markdown_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown"))
        .unwrap_or(false)
}

#[cfg(feature = "cli")]
pub fn collect_markdown_files(inputs: &[PathBuf], dirs: &[PathBuf]) -> Result<(Vec<PathBuf>, PathBuf)> {
    let mut all_inputs: Vec<PathBuf> = Vec::new();
    all_inputs.extend(dirs.iter().cloned());
    all_inputs.extend(inputs.iter().cloned());

    if all_inputs.is_empty() {
        bail!("No input files or directories provided. Pass one or more .md files or directories.");
    }

    let mut seen = BTreeSet::new();

    for input in &all_inputs {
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
                let entry = entry.with_context(|| format!("Failed reading directory {}", input.display()))?;
                if entry.file_type().is_file() && is_markdown_file(entry.path()) {
                    let canon = fs::canonicalize(entry.path()).unwrap_or_else(|_| entry.path().to_path_buf());
                    seen.insert(canon);
                }
            }
        } else if input.is_file() {
            if is_markdown_file(input) {
                let canon = fs::canonicalize(input).unwrap_or_else(|_| input.to_path_buf());
                seen.insert(canon);
            } else {
                eprintln!("Skipping non-Markdown file: {}", input.display());
            }
        }
    }

    if seen.is_empty() {
        bail!("No Markdown (.md) files found in the provided inputs.");
    }

    let files: Vec<PathBuf> = seen.into_iter().collect();
    let root = compute_common_root(&files);
    Ok((files, root))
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

#[cfg(feature = "cli")]
pub fn parse_markdown_document(path: &Path, root: &Path) -> Result<ParsedNote> {
    let content = fs::read_to_string(path)
        .with_context(|| format!("Failed to read Markdown file {}", path.display()))?;

    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled")
        .to_string();

    let rel_path = path
        .strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");

    Ok(parse_markdown_content(&content, path.to_path_buf(), rel_path, title))
}

pub fn parse_markdown_content(
    content: &str,
    path: PathBuf,
    rel_path: String,
    title: String,
) -> ParsedNote {
    let (frontmatter, body) = split_frontmatter(content);
    let mut tags: Vec<String> = Vec::new();
    let mut aliases: Vec<String> = Vec::new();

    if let Some(fm) = frontmatter {
        parse_frontmatter(fm, &mut tags, &mut aliases);
    }

    let cleaned = strip_code_blocks_and_inline_code(body);

    let mut links = Vec::new();
    let mut seen_urls = HashSet::new();

    // 1. Parse Obsidian wikilinks: ![[...]] and [[...]]
    let wiki_re = wiki_link_regex();
    for cap in wiki_re.captures_iter(&cleaned) {
        let is_embed = cap.get(1).is_some();
        let inner = cap.get(2).map(|m| m.as_str()).unwrap_or("").trim();
        if inner.is_empty() {
            continue;
        }
        if let Some(link) = parse_wikilink_inner(inner, is_embed) {
            links.push(link);
        }
    }

    // Remove wikilinks before scanning standard markdown links & tags to avoid false matches
    let without_wiki = wiki_re.replace_all(&cleaned, " ");

    // 2. Parse standard Markdown links & images: ![alt](target) and [text](target)
    let md_re = md_link_regex();
    for cap in md_re.captures_iter(&without_wiki) {
        let is_image = cap.get(1).is_some();
        let alt_text = cap.get(2).map(|m| m.as_str().trim()).unwrap_or("");
        let raw_target = cap.get(3).map(|m| m.as_str().trim()).unwrap_or("");
        if raw_target.is_empty() {
            continue;
        }

        let target = clean_md_target(raw_target);
        if target.is_empty() || target.starts_with('#') || target.starts_with("mailto:") {
            continue;
        }

        let lower = target.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            let normalized_url = normalize_url(&target);
            seen_urls.insert(normalized_url.clone());
            if is_image || is_image_target(&target) {
                links.push(RawLink {
                    target: normalized_url,
                    display: non_empty(alt_text),
                    kind: RawLinkKind::ImageEmbed,
                });
            } else {
                links.push(RawLink {
                    target: normalized_url,
                    display: non_empty(alt_text),
                    kind: RawLinkKind::ExternalUrl,
                });
            }
        } else if is_image || is_image_target(&target) {
            let decoded = percent_decode(&target);
            links.push(RawLink {
                target: decoded,
                display: non_empty(alt_text),
                kind: RawLinkKind::ImageEmbed,
            });
        } else {
            let decoded = percent_decode(&target);
            let note_target = decoded.split('#').next().unwrap_or(&decoded).trim().to_string();
            if !note_target.is_empty() {
                links.push(RawLink {
                    target: note_target,
                    display: non_empty(alt_text),
                    kind: RawLinkKind::MarkdownLink,
                });
            }
        }
    }

    // Remove markdown links before scanning bare URLs & inline tags
    let without_md_links = md_re.replace_all(&without_wiki, " ");

    // 3. Parse bare URLs (http:// or https://)
    let url_re = bare_url_regex();
    for m in url_re.find_iter(&without_md_links) {
        let raw = m.as_str().trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '>', '\'', '"']);
        if raw.is_empty() {
            continue;
        }
        let normalized = normalize_url(raw);
        if seen_urls.insert(normalized.clone()) {
            let kind = if is_image_target(&normalized) {
                RawLinkKind::ImageEmbed
            } else {
                RawLinkKind::ExternalUrl
            };
            links.push(RawLink {
                target: normalized,
                display: None,
                kind,
            });
        }
    }

    // Remove bare URLs so URL #fragments don't get mistaken for tags
    let text_for_tags = url_re.replace_all(&without_md_links, " ");

    // 4. Parse inline Obsidian #tags
    let tag_re = inline_tag_regex();
    for cap in tag_re.captures_iter(&text_for_tags) {
        if let Some(m) = cap.get(1) {
            if let Some(normalized) = normalize_tag(m.as_str()) {
                tags.push(normalized);
            }
        }
    }

    ParsedNote {
        path,
        rel_path,
        title,
        aliases,
        authors: Vec::new(),
        tags,
        links,
        url: None,
    }
}

fn non_empty(s: &str) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn split_frontmatter(content: &str) -> (Option<&str>, &str) {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let Some(rest) = content.strip_prefix("---\n").or_else(|| content.strip_prefix("---\r\n")) else {
        return (None, content);
    };

    let mut offset = 0usize;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "..." {
            let fm = &rest[..offset];
            let body = &rest[offset + line.len()..];
            return (Some(fm), body);
        }
        offset += line.len();
    }

    (None, content)
}

fn parse_frontmatter(fm: &str, tags: &mut Vec<String>, aliases: &mut Vec<String>) {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ActiveList {
        None,
        Tags,
        Aliases,
    }

    let mut active = ActiveList::None;

    for line in fm.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        // Check for YAML list item under active key
        if (line.starts_with(' ') || line.starts_with('\t') || trimmed.starts_with("- "))
            && trimmed.starts_with('-')
            && active != ActiveList::None
        {
            let item = trimmed.trim_start_matches('-').trim();
            let item = trim_yaml_quotes(item);
            match active {
                ActiveList::Tags => {
                    if let Some(t) = normalize_tag(item) {
                        tags.push(t);
                    }
                }
                ActiveList::Aliases => {
                    if !item.is_empty() {
                        aliases.push(item.to_string());
                    }
                }
                ActiveList::None => {}
            }
            continue;
        }

        // New top-level YAML key
        if !line.starts_with(' ') && !line.starts_with('\t') {
            active = ActiveList::None;
            if let Some((key, val)) = trimmed.split_once(':') {
                let key = key.trim().to_ascii_lowercase();
                let val = val.trim();
                match key.as_str() {
                    "tags" | "tag" => {
                        if val.is_empty() {
                            active = ActiveList::Tags;
                        } else {
                            for item in split_inline_yaml_list(val) {
                                if let Some(t) = normalize_tag(item) {
                                    tags.push(t);
                                }
                            }
                        }
                    }
                    "aliases" | "alias" => {
                        if val.is_empty() {
                            active = ActiveList::Aliases;
                        } else {
                            for item in split_inline_yaml_list(val) {
                                let cleaned = trim_yaml_quotes(item);
                                if !cleaned.is_empty() {
                                    aliases.push(cleaned.to_string());
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

fn split_inline_yaml_list(val: &str) -> Vec<&str> {
    let trimmed = val.trim();
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        let inner = &trimmed[1..trimmed.len() - 1];
        inner
            .split(',')
            .map(|s| trim_yaml_quotes(s.trim()))
            .filter(|s| !s.is_empty())
            .collect()
    } else if trimmed.contains(',') {
        trimmed
            .split(',')
            .map(|s| trim_yaml_quotes(s.trim()))
            .filter(|s| !s.is_empty())
            .collect()
    } else {
        trimmed
            .split_whitespace()
            .map(trim_yaml_quotes)
            .filter(|s| !s.is_empty())
            .collect()
    }
}

fn trim_yaml_quotes(s: &str) -> &str {
    s.trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim()
}

fn normalize_tag(raw: &str) -> Option<String> {
    let trimmed = trim_yaml_quotes(raw).trim_start_matches('#').trim();
    if trimmed.is_empty() {
        return None;
    }
    // Reject pure hex colors like #ff00aa or #fff
    if (trimmed.len() == 3 || trimmed.len() == 6 || trimmed.len() == 8)
        && trimmed.chars().all(|c| c.is_ascii_hexdigit())
    {
        return None;
    }
    // Reject purely numeric tags
    if trimmed.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

fn strip_code_blocks_and_inline_code(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut in_fence: Option<char> = None;

    for line in body.lines() {
        let trimmed = line.trim_start();
        if let Some(fence_ch) = in_fence {
            if (fence_ch == '`' && trimmed.starts_with("```"))
                || (fence_ch == '~' && trimmed.starts_with("~~~"))
            {
                in_fence = None;
            }
            out.push('\n');
            continue;
        }

        if trimmed.starts_with("```") {
            in_fence = Some('`');
            out.push('\n');
            continue;
        }
        if trimmed.starts_with("~~~") {
            in_fence = Some('~');
            out.push('\n');
            continue;
        }

        // Strip inline code spans (`...`) on this line
        let mut chars = line.chars().peekable();
        let mut in_inline = false;
        while let Some(ch) = chars.next() {
            if ch == '`' {
                in_inline = !in_inline;
                out.push(' ');
            } else if in_inline {
                out.push(' ');
            } else {
                out.push(ch);
            }
        }
        out.push('\n');
    }

    out
}

fn parse_wikilink_inner(inner: &str, is_embed: bool) -> Option<RawLink> {
    // Handle escaped pipes \| inside tables
    let normalized = inner.replace("\\|", "|");
    let (target_and_heading, alias) = match normalized.split_once('|') {
        Some((left, right)) => (left.trim(), non_empty(right)),
        None => (normalized.trim(), None),
    };

    // Strip heading / block reference (#Heading or #^block)
    let target = target_and_heading
        .split('#')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();

    // Pure same-document heading link like [[#Heading]] has empty target -> skip self-anchor
    if target.is_empty() {
        return None;
    }

    let kind = if is_embed {
        if is_image_target(&target) {
            RawLinkKind::ImageEmbed
        } else if is_pdf_target(&target) {
            RawLinkKind::PdfEmbed
        } else {
            RawLinkKind::NoteEmbed
        }
    } else if is_image_target(&target) {
        RawLinkKind::ImageEmbed
    } else {
        RawLinkKind::WikiLink
    };

    Some(RawLink {
        target,
        display: alias,
        kind,
    })
}

fn clean_md_target(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('<') {
        if let Some(end) = trimmed.find('>') {
            return trimmed[1..end].trim().to_string();
        }
    }
    // Strip optional trailing Markdown link title: (target "title") or (target 'title')
    if let Some(idx) = trimmed.find(" \"").or_else(|| trimmed.find(" '")) {
        return trimmed[..idx].trim().to_string();
    }
    trimmed.to_string()
}

fn normalize_url(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_string()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn wiki_link_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(!)?\[\[([^\[\]\r\n]+)\]\]").unwrap())
}

fn md_link_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(!)?\[([^\]]*)\]\(([^)\r\n]+)\)").unwrap())
}

fn bare_url_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"https?://[^\s<>)\]"']+"#).unwrap())
}

fn inline_tag_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:^|[\s(,;:])#([A-Za-z][A-Za-z0-9_/-]*)").unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_obsidian_links_tags_images_and_urls() {
        let md = r#"---
tags: [Rust, systems-programming]
aliases:
  - Graph Engine
---
# Heading should not be a tag

Here is a [[Target Note]] and [[Folder/Another Note#Section|Custom Alias]].
Embedded image: ![[Pasted image 20261225.png|400]]
Embedded note: ![[Shared Source]]
Markdown link: [Read more](other%20note.md#intro)
Markdown image: ![diagram](assets/arch.svg)
External link: [Rust Lang](https://www.rust-lang.org/) and bare https://obsidian.md/features.

Inline tags: #rust #graphs/layout #2026 #ff00aa

```markdown
[[Ignored In Code]] #ignored_tag https://ignored.example.com
```
Inline code `[[Also Ignored]] #not_a_tag` end.
"#;

        let parsed = parse_markdown_content(
            md,
            PathBuf::from("test.md"),
            "test.md".to_string(),
            "test".to_string(),
        );

        assert_eq!(parsed.aliases, vec!["Graph Engine"]);
        assert!(parsed.tags.contains(&"rust".to_string()));
        assert!(parsed.tags.contains(&"systems-programming".to_string()));
        assert!(parsed.tags.contains(&"graphs/layout".to_string()));
        assert!(!parsed.tags.contains(&"ignored_tag".to_string()));
        assert!(!parsed.tags.contains(&"not_a_tag".to_string()));
        assert!(!parsed.tags.contains(&"ff00aa".to_string()));

        let targets: Vec<(&str, &RawLinkKind)> = parsed
            .links
            .iter()
            .map(|l| (l.target.as_str(), &l.kind))
            .collect();

        assert!(targets.contains(&("Target Note", &RawLinkKind::WikiLink)));
        assert!(targets.contains(&("Folder/Another Note", &RawLinkKind::WikiLink)));
        assert!(targets.contains(&("Pasted image 20261225.png", &RawLinkKind::ImageEmbed)));
        assert!(targets.contains(&("Shared Source", &RawLinkKind::NoteEmbed)));
        assert!(targets.contains(&("other note.md", &RawLinkKind::MarkdownLink)));
        assert!(targets.contains(&("assets/arch.svg", &RawLinkKind::ImageEmbed)));
        assert!(targets.contains(&("https://www.rust-lang.org", &RawLinkKind::ExternalUrl)));
        assert!(targets.contains(&("https://obsidian.md/features", &RawLinkKind::ExternalUrl)));
        assert!(!targets.iter().any(|(t, _)| t.contains("Ignored")));
    }
}
