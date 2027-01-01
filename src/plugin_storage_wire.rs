use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Settings,
    Data,
    #[serde(other)]
    Unknown,
}

impl Scope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Settings => "Settings",
            Self::Data => "Data",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Operation {
    List,
    Preview {
        scope: Scope,
        path: String,
    },
    Delete {
        scope: Scope,
        path: String,
    },
    Clear {
        scope: Scope,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Roots {
    #[serde(default)]
    pub settings: String,
    #[serde(default)]
    pub data: String,
}

impl Roots {
    pub fn get(&self, scope: Scope) -> &str {
        match scope {
            Scope::Settings => &self.settings,
            Scope::Data => &self.data,
            Scope::Unknown => "",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub scope: Scope,
    pub path: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub modified_at: String,
    #[serde(default)]
    pub directory: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Output {
    List {
        #[serde(default)]
        roots: Roots,
        #[serde(default)]
        entries: Vec<Entry>,
        #[serde(default)]
        total_bytes: u64,
        #[serde(default)]
        truncated: bool,
    },
    Preview {
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        binary: bool,
        #[serde(default)]
        truncated: bool,
    },
    Changed {
        #[serde(default)]
        backup_path: String,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reply {
    pub request_id: String,
    pub plugin_id: String,
    pub result: Option<Output>,
    pub error: Option<String>,
}

pub fn request(request_id: &str, plugin_id: &str, operation: &Operation) -> String {
    super::wrap_session(json!({
        "type": "plugin.storage.manage.request",
        "requestId": request_id,
        "pluginId": plugin_id,
        "operation": operation,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plugin_storage_wire_round_trip() {
        let operation = Operation::Preview {
            scope: Scope::Data,
            path: "cache/info.json".into(),
        };
        let frame: serde_json::Value = serde_json::from_str(&request("request", "demo", &operation)).unwrap();
        assert_eq!(frame["message"]["type"], "plugin.storage.manage.request");
        assert_eq!(frame["message"]["pluginId"], "demo");
        let encoded = frame["message"]["operation"].clone();
        assert_eq!(
            encoded,
            json!({"kind": "preview", "scope": "data", "path": "cache/info.json"})
        );
        assert_eq!(serde_json::from_value::<Operation>(encoded).unwrap(), operation);
        let reply: Reply = serde_json::from_value(json!({
            "requestId": "request", "pluginId": "demo", "result": {
                "kind": "list", "totalBytes": 12,
                "entries": [{"scope": "future", "path": "file"}],
            }
        }))
        .unwrap();
        let Some(Output::List {
            total_bytes: 12,
            entries,
            ..
        }) = reply.result
        else {
            panic!("expected listing");
        };
        assert_eq!(entries[0].scope, Scope::Unknown);
        assert_eq!(
            serde_json::from_value::<Output>(json!({"kind":"future"})).unwrap(),
            Output::Unknown,
        );
    }
}
