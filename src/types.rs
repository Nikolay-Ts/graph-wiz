use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum))]
#[serde(rename_all = "lowercase")]
pub enum ColorMode {
    /// Color nodes and edges by their detected cluster and connection intensity
    #[default]
    Cluster,
    /// Color nodes on a heatmap based on total connection count (degree)
    Degree,
    /// Color nodes by document/reference type (Note/Paper, Common Source, Unresolved, Image, URL)
    Kind,
}
