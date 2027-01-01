use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    #[default]
    Desktop,
    CliJson,
    Toml,
    Editor,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Entry {
    pub index: usize,
    pub name: String,
    pub transport: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub status: String,
    pub preview_id: Option<String>,
    pub skipped: Option<usize>,
    #[serde(default)]
    pub entries: Vec<Entry>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Probe {
    pub status: String,
    pub details: Option<Discovery>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Discovery {
    pub tools: usize,
    pub resources: usize,
    pub templates: usize,
    pub truncated: bool,
}

#[derive(Clone, Debug)]
pub enum Reply {
    Preview(Preview),
    Probe(Probe),
    Failed,
}
