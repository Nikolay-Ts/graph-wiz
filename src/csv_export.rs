use crate::graph::{KnowledgeGraph, NodeKind};
#[cfg(not(target_arch = "wasm32"))]
use anyhow::{Context, Result};
use std::fmt::Write as _;
#[cfg(not(target_arch = "wasm32"))]
use std::fs;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

/// Renders all nodes (papers, notes, common sources, URLs) and their citation/link
/// relationships as an RFC 4180 CSV spreadsheet suitable for Excel, Google Sheets,
/// pandas, or R.
pub fn render_csv_string(graph: &KnowledgeGraph) -> String {
    let mut out = String::with_capacity(graph.nodes.len() * 140 + 256);
    out.push_str(
        "id,title,kind,authors,cluster,top_tag,tags,in_degree,out_degree,total_degree,path_or_url,cites,cited_by\n",
    );

    let n = graph.nodes.len();
    let mut cites_list: Vec<Vec<&str>> = vec![Vec::new(); n];
    let mut cited_by_list: Vec<Vec<&str>> = vec![Vec::new(); n];

    for edge in &graph.edges {
        if edge.source < n && edge.target < n {
            let src_lbl = graph.nodes[edge.source].label.as_str();
            let dst_lbl = graph.nodes[edge.target].label.as_str();
            cites_list[edge.source].push(dst_lbl);
            cited_by_list[edge.target].push(src_lbl);
            if edge.bidirectional {
                cites_list[edge.target].push(src_lbl);
                cited_by_list[edge.source].push(dst_lbl);
            }
        }
    }

    for node in &graph.nodes {
        let kind_str = match node.kind {
            NodeKind::Note => {
                if graph.stats.research_mode {
                    "Paper"
                } else {
                    "Note"
                }
            }
            NodeKind::Citation => "Common Source",
            NodeKind::UnresolvedNote => "Unresolved",
            NodeKind::Image => "Image",
            NodeKind::Url => "URL",
        };

        let (cluster_name, top_tag) = graph
            .clusters
            .get(node.cluster_id)
            .map(|c| {
                (
                    c.display_label.as_str(),
                    c.top_tag.as_deref().unwrap_or(""),
                )
            })
            .unwrap_or(("", ""));

        let authors = node.authors.join("; ");
        let mut uniq_tags = node.tags.clone();
        uniq_tags.sort();
        uniq_tags.dedup();
        let tags = uniq_tags.join("; ");

        let loc = node
            .target_url
            .as_deref()
            .or_else(|| node.rel_path.as_deref())
            .unwrap_or("");

        let cites = cites_list[node.id].join("; ");
        let cited_by = cited_by_list[node.id].join("; ");

        let _ = writeln!(
            out,
            "{},{},{},{},{},{},{},{},{},{},{},{},{}",
            node.id,
            csv_escape(&node.label),
            csv_escape(kind_str),
            csv_escape(&authors),
            csv_escape(cluster_name),
            csv_escape(top_tag),
            csv_escape(&tags),
            node.in_degree,
            node.out_degree,
            node.degree,
            csv_escape(loc),
            csv_escape(&cites),
            csv_escape(&cited_by),
        );
    }

    out
}

#[cfg(not(target_arch = "wasm32"))]
pub fn export_csv(path: &Path, graph: &KnowledgeGraph) -> Result<()> {
    let csv = render_csv_string(graph);
    fs::write(path, csv).with_context(|| format!("Failed to write CSV to {}", path.display()))?;
    Ok(())
}

fn csv_escape(field: &str) -> String {
    // Guard against spreadsheet formula injection (CWE-1236)
    let safe: std::borrow::Cow<'_, str> = match field.chars().next() {
        Some('=' | '+' | '-' | '@' | '\t' | '\r') => std::borrow::Cow::Owned(format!("'{field}")),
        _ => std::borrow::Cow::Borrowed(field),
    };
    if safe.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{FilterConfig, RawVault};
    use crate::parser::parse_markdown_content;
    use std::path::PathBuf;

    #[test]
    fn exports_valid_csv_with_citations_and_metadata() {
        let notes = vec![
            parse_markdown_content(
                "#rust [[NoteB]]",
                PathBuf::from("NoteA.md"),
                "NoteA.md".into(),
                "NoteA".into(),
            ),
            parse_markdown_content(
                "#rust [[NoteA]]",
                PathBuf::from("NoteB.md"),
                "NoteB.md".into(),
                "NoteB".into(),
            ),
        ];
        let vault = RawVault::new(notes, PathBuf::from("."));
        let graph = vault.build_graph(&FilterConfig::default());
        let csv = render_csv_string(&graph);
        assert!(csv.starts_with("id,title,kind,authors,cluster,top_tag,tags,in_degree,out_degree,total_degree,path_or_url,cites,cited_by\n"));
        assert!(csv.contains("NoteA"));
        assert!(csv.contains("NoteB"));
    }
}
