//! Randomized Distributed Systems Research Paper Showcase Graph.
//!
//! Generates an engaging, interactive multi-cluster research citation graph anchored
//! around landmark distributed systems papers, survey notes, shared foundational sources,
//! authors, and cross-topic bridges. Passing a different `seed` creates a fresh
//! randomized variation of papers, reading notes, and citation connections.

use crate::graph::RawVault;
use crate::parser::{ParsedNote, RawLink, RawLinkKind};
use std::path::PathBuf;

struct SeededRng(u64);

impl SeededRng {
    fn new(seed: u64) -> Self {
        let s = if seed == 0 { 0x9e37_79b9_7f4a_7c15 } else { seed };
        Self(s)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn chance(&mut self, numerator: u64, denominator: u64) -> bool {
        (self.next_u64() % denominator) < numerator
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        let idx = (self.next_u64() as usize) % items.len();
        &items[idx]
    }
}

struct PaperSeed {
    key: &'static str,
    title: &'static str,
    authors: &'static [&'static str],
    tags: &'static [&'static str],
    doi: &'static str,
    cites: &'static [&'static str],
    core: bool,
}

const FOUNDATIONAL_SOURCES: &[(&str, &str, &str)] = &[
    ("src:flp85", "Fischer, Lynch & Paterson (1985): Impossibility of Consensus", "10.1145/3149.214121"),
    ("src:lamport78", "Lamport (1978): Time, Clocks & Event Ordering", "10.1145/359545.359563"),
    ("src:pbft99", "Castro & Liskov (1999): Practical Byzantine Fault Tolerance", "10.1145/571637.571640"),
    ("src:paxos01", "Lamport (2001): Paxos Made Simple", "10.1145/503112.503114"),
    ("src:cap02", "Gilbert & Lynch (2002): Brewer's CAP Theorem", "10.1145/564585.564601"),
    ("src:lsm96", "O'Neil et al. (1996): The Log-Structured Merge-Tree", "10.1007/s002360050048"),
    ("src:herlihy90", "Herlihy & Wing (1990): Linearizability Correctness", "10.1145/78969.78972"),
    ("src:gfs03", "Ghemawat et al. (2003): The Google File System", "10.1145/945445.945450"),
    ("src:chubby06", "Burrows (2006): The Chubby Lock Service", "10.5555/1298455.1298487"),
];

const PAPERS: &[PaperSeed] = &[
    // Cluster 1: Consensus & BFT
    PaperSeed {
        key: "raft",
        title: "Raft: Understandable Consensus (2014)",
        authors: &["Diego Ongaro", "John Ousterhout"],
        tags: &["consensus", "usenix", "distributed-systems"],
        doi: "10.5555/2643634.2643666",
        cites: &["src:paxos01", "src:flp85", "src:lamport78", "vr"],
        core: true,
    },
    PaperSeed {
        key: "hotstuff",
        title: "HotStuff: Linear-View-Change BFT (2019)",
        authors: &["Maofan Yin", "Dahlia Malkhi", "Michael K. Reiter"],
        tags: &["consensus", "bft", "podc"],
        doi: "10.1145/3293611.3331591",
        cites: &["src:pbft99", "src:flp85", "src:paxos01", "tendermint"],
        core: true,
    },
    PaperSeed {
        key: "bullshark",
        title: "Bullshark: Practical DAG BFT (2022)",
        authors: &["Alexander Spiegelman", "Neil Giridharan", "Alberto Sonnino"],
        tags: &["consensus", "bft", "ccs"],
        doi: "10.1145/3548606.3559361",
        cites: &["hotstuff", "narwhal", "src:pbft99", "src:flp85"],
        core: true,
    },
    PaperSeed {
        key: "narwhal",
        title: "Narwhal & Tusk: DAG Mempool Consensus (2022)",
        authors: &["George Danezis", "Lefteris Kokoris-Kogias", "Alberto Sonnino"],
        tags: &["consensus", "bft", "eurosys"],
        doi: "10.1145/3492321.3519594",
        cites: &["hotstuff", "src:pbft99", "src:flp85"],
        core: true,
    },
    PaperSeed {
        key: "tendermint",
        title: "Tendermint: BFT State Machine Replication (2018)",
        authors: &["Ethan Buchman", "Jae Kwon", "Zarko Milosevic"],
        tags: &["consensus", "bft"],
        doi: "10.48550/arxiv.1807.04938",
        cites: &["src:pbft99", "src:paxos01", "src:flp85"],
        core: false,
    },
    PaperSeed {
        key: "vr",
        title: "Viewstamped Replication Revisited (2012)",
        authors: &["Barbara Liskov", "James Cowling"],
        tags: &["consensus", "replication"],
        doi: "10.1145/2168836.2168855",
        cites: &["src:paxos01", "src:pbft99", "src:lamport78"],
        core: false,
    },
    PaperSeed {
        key: "epaxos",
        title: "Egalitarian Paxos: Leaderless Replication (2013)",
        authors: &["Iulian Moraru", "David G. Andersen", "Michael Kaminsky"],
        tags: &["consensus", "sosp"],
        doi: "10.1145/2517349.2517350",
        cites: &["src:paxos01", "raft", "src:lamport78", "src:herlihy90"],
        core: false,
    },
    // Cluster 2: Distributed Storage & Databases
    PaperSeed {
        key: "spanner",
        title: "Spanner: Globally-Distributed Database (2012)",
        authors: &["James C. Corbett", "Jeffrey Dean", "Michael Epstein"],
        tags: &["distributed-storage", "osdi", "databases"],
        doi: "10.1145/2491245",
        cites: &["src:paxos01", "bigtable", "src:chubby06", "src:herlihy90", "src:lamport78"],
        core: true,
    },
    PaperSeed {
        key: "dynamo",
        title: "Dynamo: Highly Available Key-Value Store (2007)",
        authors: &["Giuseppe DeCandia", "Deniz Hastorun", "Werner Vogels"],
        tags: &["distributed-storage", "sosp", "databases"],
        doi: "10.1145/1294261.1294281",
        cites: &["src:cap02", "src:lamport78", "src:lsm96"],
        core: true,
    },
    PaperSeed {
        key: "bigtable",
        title: "Bigtable: Structured Data Storage (2006)",
        authors: &["Fay Chang", "Jeffrey Dean", "Sanjay Ghemawat"],
        tags: &["distributed-storage", "osdi", "databases"],
        doi: "10.1145/1365815.1365816",
        cites: &["src:gfs03", "src:chubby06", "src:lsm96"],
        core: true,
    },
    PaperSeed {
        key: "cockroach",
        title: "CockroachDB: Geo-Distributed SQL (2020)",
        authors: &["Rebecca Taft", "Irfan Sharif", "Peter Mattis"],
        tags: &["distributed-storage", "sigmod", "databases"],
        doi: "10.1145/3318464.3386134",
        cites: &["spanner", "raft", "src:lsm96", "src:herlihy90"],
        core: true,
    },
    PaperSeed {
        key: "foundationdb",
        title: "FoundationDB: Unbundled Transactional KVS (2021)",
        authors: &["Jingyu Zhou", "Meng Xu", "Alexander Shraer"],
        tags: &["distributed-storage", "sigmod", "databases"],
        doi: "10.1145/3448016.3457559",
        cites: &["spanner", "src:paxos01", "src:lsm96", "cockroach"],
        core: false,
    },
    PaperSeed {
        key: "rocksdb",
        title: "RocksDB: Compaction & Flash LSM Storage (2021)",
        authors: &["Siying Dong", "Andrew Kryczka", "Yanqin Jin"],
        tags: &["distributed-storage", "databases"],
        doi: "10.1145/3483840",
        cites: &["src:lsm96", "bigtable", "dynamo"],
        core: false,
    },
    // Cluster 3: Consistency & CRDTs
    PaperSeed {
        key: "crdts",
        title: "Conflict-Free Replicated Data Types (2011)",
        authors: &["Marc Shapiro", "Nuno Preguiça", "Carlos Baquero"],
        tags: &["consistency", "crdts"],
        doi: "10.1007/978-3-642-24550-3_29",
        cites: &["src:cap02", "src:lamport78", "dynamo"],
        core: true,
    },
    PaperSeed {
        key: "cops",
        title: "COPS: Causal+ Consistency at Geo-Scale (2011)",
        authors: &["Wyatt Lloyd", "Michael J. Freedman", "Michael Kaminsky"],
        tags: &["consistency", "sosp"],
        doi: "10.1145/2043556.2043593",
        cites: &["src:cap02", "src:lamport78", "dynamo", "crdts"],
        core: true,
    },
    PaperSeed {
        key: "calm",
        title: "Keeping CALM: When Consistency Is Free (2020)",
        authors: &["Joseph M. Hellerstein", "Peter Alvaro"],
        tags: &["consistency", "cacm"],
        doi: "10.1145/3369736",
        cites: &["src:cap02", "crdts", "src:herlihy90", "src:flp85"],
        core: true,
    },
    PaperSeed {
        key: "anna",
        title: "Anna: Lattice-Based Autoscaling KVS (2018)",
        authors: &["Chenggang Wu", "Jose Faleiro", "Joseph M. Hellerstein"],
        tags: &["consistency", "databases"],
        doi: "10.1109/ICDE.2018.00044",
        cites: &["crdts", "calm", "dynamo", "src:cap02"],
        core: false,
    },
    PaperSeed {
        key: "bayou",
        title: "Bayou: Weakly Connected Replication (1995)",
        authors: &["Douglas B. Terry", "Marvin M. Theimer", "Karin Petersen"],
        tags: &["consistency", "sosp"],
        doi: "10.1145/224056.224070",
        cites: &["src:lamport78", "crdts", "cops"],
        core: false,
    },
    // Cluster 4: Distributed Compute & Coordination
    PaperSeed {
        key: "mapreduce",
        title: "MapReduce: Large-Scale Data Processing (2004)",
        authors: &["Jeffrey Dean", "Sanjay Ghemawat"],
        tags: &["distributed-compute", "osdi"],
        doi: "10.1145/1327452.1327492",
        cites: &["src:gfs03", "bigtable"],
        core: true,
    },
    PaperSeed {
        key: "spark",
        title: "Resilient Distributed Datasets: Spark (2012)",
        authors: &["Matei Zaharia", "Mosharaf Chowdhury", "Ion Stoica"],
        tags: &["distributed-compute", "nsdi"],
        doi: "10.5555/2228298.2228301",
        cites: &["mapreduce", "src:gfs03", "naiad"],
        core: true,
    },
    PaperSeed {
        key: "zookeeper",
        title: "ZooKeeper: Wait-Free Coordination (2010)",
        authors: &["Patrick Hunt", "Mahadev Konar", "Flavio P. Junqueira"],
        tags: &["distributed-compute", "usenix"],
        doi: "10.5555/1855840.1855851",
        cites: &["src:chubby06", "src:paxos01", "src:herlihy90"],
        core: true,
    },
    PaperSeed {
        key: "ray",
        title: "Ray: Distributed Framework for AI (2018)",
        authors: &["Philipp Moritz", "Robert Nishihara", "Ion Stoica"],
        tags: &["distributed-compute", "osdi"],
        doi: "10.5555/3291168.3291210",
        cites: &["spark", "mapreduce", "src:gfs03"],
        core: true,
    },
    PaperSeed {
        key: "naiad",
        title: "Naiad: Timely Dataflow System (2013)",
        authors: &["Derek G. Murray", "Frank McSherry", "Rebecca Isaacs"],
        tags: &["distributed-compute", "sosp"],
        doi: "10.1145/2517349.2522738",
        cites: &["mapreduce", "src:lamport78", "spark"],
        core: false,
    },
];

const READING_NOTES: &[(&str, &str, &[&str], &[&str])] = &[
    (
        "note:bft-survey",
        "Reading Note: BFT Latency Tradeoffs",
        &["consensus", "bft"],
        &["hotstuff", "bullshark", "narwhal", "src:pbft99"],
    ),
    (
        "note:geo-tx",
        "Literature Note: TrueTime vs Hybrid Logical Clocks",
        &["distributed-storage", "consistency"],
        &["spanner", "cockroach", "src:lamport78", "cops"],
    ),
    (
        "note:coord-avoid",
        "Synthesis Note: Coordination Avoidance in Practice",
        &["consistency", "distributed-storage"],
        &["calm", "crdts", "dynamo", "anna"],
    ),
    (
        "note:dataflow",
        "Benchmark Note: Batch vs Timely Dataflow Engines",
        &["distributed-compute"],
        &["mapreduce", "spark", "ray", "naiad"],
    ),
    (
        "note:log-storage",
        "Architecture Note: Replicated Logs + LSM Engines",
        &["distributed-storage", "consensus"],
        &["raft", "cockroach", "foundationdb", "src:lsm96"],
    ),
];

/// Builds a randomized Distributed Systems research & literature vault seeded by `seed`.
pub fn generate_distributed_research_demo(seed: u64) -> RawVault {
    let mut rng = SeededRng::new(seed);
    let mut notes: Vec<ParsedNote> = Vec::new();
    let mut active_keys: Vec<&'static str> = Vec::new();

    // 1. Select all core papers + randomized subset of optional papers
    for paper in PAPERS {
        if paper.core || rng.chance(7, 10) {
            active_keys.push(paper.key);
        }
    }

    for paper in PAPERS {
        if !active_keys.contains(&paper.key) {
            continue;
        }
        let mut links: Vec<RawLink> = Vec::new();
        for &target in paper.cites {
            if let Some(src) = FOUNDATIONAL_SOURCES.iter().find(|(k, _, _)| *k == target) {
                links.push(RawLink {
                    target: format!("doi:{}", src.2),
                    display: Some(src.1.to_string()),
                    kind: RawLinkKind::Citation,
                });
            } else if active_keys.contains(&target) {
                links.push(RawLink {
                    target: target.to_string(),
                    display: None,
                    kind: RawLinkKind::Citation,
                });
            }
        }

        // Occasional randomized cross-citation to make each seed feel fresh and organic
        if rng.chance(1, 3) {
            let extra = rng.pick(FOUNDATIONAL_SOURCES);
            links.push(RawLink {
                target: format!("doi:{}", extra.2),
                display: Some(extra.1.to_string()),
                kind: RawLinkKind::Citation,
            });
        }

        notes.push(ParsedNote {
            path: PathBuf::new(),
            rel_path: format!("distributed-systems/{}.md", paper.key),
            title: paper.title.to_string(),
            aliases: vec![paper.key.to_string(), format!("doi:{}", paper.doi)],
            authors: paper.authors.iter().map(|s| s.to_string()).collect(),
            tags: paper.tags.iter().map(|s| s.to_string()).collect(),
            links,
            url: Some(format!("https://doi.org/{}", paper.doi)),
        });
    }

    // 2. Include a randomized selection of synthesis/literature notes bridging clusters
    for &(key, title, tags, refs) in READING_NOTES {
        if rng.chance(4, 5) {
            let mut links = Vec::new();
            for &r in refs {
                if let Some(src) = FOUNDATIONAL_SOURCES.iter().find(|(k, _, _)| *k == r) {
                    links.push(RawLink {
                        target: format!("doi:{}", src.2),
                        display: Some(src.1.to_string()),
                        kind: RawLinkKind::Citation,
                    });
                } else if active_keys.contains(&r) {
                    links.push(RawLink {
                        target: r.to_string(),
                        display: None,
                        kind: RawLinkKind::WikiLink,
                    });
                }
            }
            notes.push(ParsedNote {
                path: PathBuf::new(),
                rel_path: format!("notes/{key}.md"),
                title: title.to_string(),
                aliases: vec![key.to_string()],
                authors: vec!["Research Synthesis".to_string()],
                tags: tags.iter().map(|s| s.to_string()).collect(),
                links,
                url: None,
            });
        }
    }

    // 3. Add 2 randomized standalone orphan ideas so toggling orphans visibly works too
    let orphan_ideas = [
        ("orphan:q-consensus", "Scratchpad: Quantum Clock Sync Ideas", "consistency"),
        ("orphan:edge-mesh", "Draft Note: Zero-Trust Edge Mesh", "distributed-systems"),
        ("orphan:rdma-log", "Idea: RDMA-Backed Log Replication", "distributed-storage"),
    ];
    for &(key, title, tag) in orphan_ideas.iter().take(2) {
        if rng.chance(3, 4) {
            notes.push(ParsedNote {
                path: PathBuf::new(),
                rel_path: format!("scratch/{key}.md"),
                title: title.to_string(),
                aliases: vec![key.to_string()],
                authors: Vec::new(),
                tags: vec![tag.to_string()],
                links: Vec::new(),
                url: None,
            });
        }
    }

    RawVault::new(notes, PathBuf::from("demo-distributed-systems"))
}
