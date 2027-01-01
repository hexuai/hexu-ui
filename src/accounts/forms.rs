//! Inputs and replies for the account editor. Only fields accepted by the selected RPC are sent.

use super::{AccountDialog, AccountTask};
use crate::plugins::SubscriptionAccount;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Editor {
    Add,
    Api,
    Azure,
    Bedrock,
    Vertex,
    Import,
    Homes,
    Migrate,
    Proxy,
    Sessions,
    Priority,
    Ceiling,
    Fast,
    Plan,
    Preferences,
    Backups,
    Activity,
    Preview,
    Family,
    HideCli,
    Fork,
    Details,
    Order,
}

#[derive(Clone, Default)]
pub struct Form {
    pub values: Value,
    pub result: Value,
    pub pending: Option<&'static str>,
    pub loaded: bool,
    pub choice: String,
    pub agent: Option<String>,
    pub sign_out: bool,
    pub archive: bool,
}

impl Editor {
    pub fn title(self) -> &'static str {
        match self {
            Self::Add => "Add account",
            Self::Api => "API credentials",
            Self::Azure => "Azure OpenAI",
            Self::Bedrock => "AWS Bedrock",
            Self::Vertex => "Vertex AI",
            Self::Import => "Import account folder",
            Self::Homes => "Account folders",
            Self::Migrate => "Move Claude launchers",
            Self::Proxy => "Account proxy",
            Self::Sessions => "Session folder",
            Self::Priority => "Routing priority",
            Self::Ceiling => "Quota maximum",
            Self::Fast => "Codex Fast mode",
            Self::Plan => "Billing and renewal",
            Self::Preferences => "Subscription settings",
            Self::Backups => "Registry backups",
            Self::Activity => "Routing activity",
            Self::Preview => "Preview routing",
            Self::Family => "Provider settings",
            Self::HideCli => "CLI logins",
            Self::Fork => "Continue in a new agent",
            Self::Details => "Account details",
            Self::Order => "Card order",
        }
    }

    pub fn initial(self, account: Option<&SubscriptionAccount>, family: &str) -> Value {
        let Some(a) = account else {
            return match self {
                Self::Vertex => json!({"region":"global","openCode":false}),
                Self::Bedrock => json!({"source":"host"}),
                Self::Preview => json!({"model":"","family":family}),
                Self::Api if family == "claude" => json!({"keyKind":"api_key"}),
                _ => json!({}),
            };
        };
        match self {
            Self::Api | Self::Bedrock | Self::Azure | Self::Vertex => {
                let data = match self {
                    Self::Bedrock => &a.bedrock,
                    Self::Azure => &a.azure,
                    Self::Vertex => &a.vertex,
                    _ => &a.api,
                };
                let mut fields = data.clone().unwrap_or(json!({}));
                if let Some(map) = fields.as_object_mut() {
                    map.retain(|key, value| {
                        !value.is_null()
                            && matches!(
                                key.as_str(),
                                "baseUrl"
                                    | "endpoint"
                                    | "project"
                                    | "region"
                                    | "openCode"
                                    | "model"
                                    | "models"
                                    | "source"
                                    | "profile"
                                    | "prices"
                            )
                            || family == "claude"
                                && matches!(
                                    key.as_str(),
                                    "keyKind"
                                        | "disableTelemetry"
                                        | "disableErrorReporting"
                                        | "disableNonessentialTraffic"
                                )
                    });
                }
                if self == Self::Vertex {
                    fields["label"] = json!(a.label);
                }
                fields
            }
            Self::Fast => json!({"until":a.codex_fast_until.as_deref().unwrap_or_default(),
                "zone":a.codex_fast_zone.as_deref().unwrap_or("UTC")}),
            Self::Priority => {
                json!({"priority":a.priority,"weight":a.weight.unwrap_or(1),"excludedModels":a.excluded_models})
            }
            Self::Sessions => json!({"shared":!a.sessions_shared.unwrap_or_default()}),
            Self::Plan => json!({"plan":a.plan_settings}),
            Self::Proxy => json!({"proxy":""}),
            _ => json!({}),
        }
    }
}

fn is_blank(value: &Value) -> bool {
    value.as_str().is_none_or(|text| text.trim().is_empty())
}

impl AccountDialog {
    pub fn preload(&self) -> Option<(&'static str, Value)> {
        match self.task {
            AccountTask::Remove if !matches!(self.family.as_str(), "claude" | "pi") => {
                Some(("subscriptions.accounts.held_conversations", json!({"accountId":self.account_id})))
            }
            AccountTask::Edit(Editor::Preferences) => Some(("settings.preferences.read", json!({}))),
            AccountTask::Edit(Editor::Order) => Some(("settings.tile-order.read", json!({}))),
            AccountTask::Edit(Editor::Backups) => Some(("subscriptions.backups.list", json!({}))),
            AccountTask::Edit(Editor::Activity) => Some(("subscriptions.activity", json!({"limit":100}))),
            AccountTask::Edit(Editor::Bedrock) if self.account_id.is_none() => {
                Some(("subscriptions.accounts.bedrock.region", json!({})))
            }
            _ => None,
        }
    }

    /// Whether a field is empty that the plugin asks for.
    pub fn is_incomplete(&self, editor: Editor) -> bool {
        let adding = self.account_id.is_none();
        let (values, plan) = (&self.form.values, &self.form.values["plan"]);
        let required: &[&str] = match editor {
            Editor::Api if adding => &["label", "key"],
            Editor::Azure if adding => &["label", "endpoint", "key"],
            Editor::Bedrock if adding => &["label", "region"],
            Editor::Vertex => &["label", "region"],
            Editor::Import => &["path"],
            Editor::Plan => return plan["kind"] == "renewal" && is_blank(&plan["date"]),
            _ => &[],
        };
        required.iter().any(|key| is_blank(&values[*key]))
    }

    pub fn editor_request(&self, editor: Editor) -> Option<(&'static str, Value)> {
        if matches!(editor, Editor::Backups | Editor::Family) && self.form.choice.is_empty() {
            return None;
        }
        let mut fields = self.form.values.clone();
        let adding = self.account_id.is_none();
        if let Some(id) = &self.account_id {
            fields["accountId"] = json!(id);
        }
        let method = match editor {
            Editor::Api if adding => {
                fields["family"] = json!(self.family);
                "subscriptions.accounts.api.add"
            }
            Editor::Api => "subscriptions.accounts.api.update",
            Editor::Azure if adding => "subscriptions.accounts.azure.add",
            Editor::Azure => "subscriptions.accounts.azure.update",
            Editor::Bedrock if adding => "subscriptions.accounts.bedrock.add",
            Editor::Bedrock => "subscriptions.accounts.bedrock.update",
            Editor::Vertex => {
                if self.family != "pi" && fields["openCode"] != true {
                    fields["model"] = Value::Null;
                }
                if let Some(model) = fields["model"].as_str() {
                    fields["model"] = json!(model.trim().trim_start_matches("google-vertex/"));
                }
                fields["family"] = json!(self.family);
                "subscriptions.accounts.vertex.save"
            }
            Editor::Import if self.family == "pi" => "subscriptions.accounts.pi.import",
            Editor::Import => "subscriptions.accounts.import",
            Editor::Homes if self.family == "pi" => "subscriptions.accounts.pi.homes",
            Editor::Homes => "subscriptions.accounts.homes",
            Editor::Migrate => "subscriptions.accounts.migrate-launchers",
            Editor::Proxy => {
                if self.form.choice == "clear" {
                    fields["proxy"] = json!("");
                }
                "subscriptions.accounts.proxy"
            }
            Editor::Sessions => "subscriptions.accounts.sessions",
            Editor::Priority => "subscriptions.accounts.priority",
            Editor::Ceiling => "subscriptions.accounts.quota-ceiling",
            Editor::Fast => "subscriptions.accounts.codex-fast-until",
            Editor::Plan => "subscriptions.plan",
            Editor::Preferences | Editor::Order => {
                let revision = self.form.result.get("revision")?;
                fields = json!({"revision":revision,"values":fields});
                if editor == Editor::Order { "settings.tile-order.write" } else { "settings.preferences.write" }
            }
            Editor::Backups => {
                fields = json!({"name":self.form.choice});
                "subscriptions.backups.restore"
            }
            Editor::Preview => "subscriptions.preview",
            Editor::Family => {
                fields = json!({"family":self.family,"action":self.form.choice});
                "subscriptions.accounts.family_action"
            }
            Editor::HideCli => "subscriptions.accounts.hide-cli-logins",
            Editor::Fork => "subscriptions.agents.fork",
            Editor::Activity | Editor::Add | Editor::Details => return None,
        };
        if let Some(map) = fields.as_object_mut() {
            if editor == Editor::Vertex && map.get("model").is_some_and(Value::is_null) {
                map.remove("model");
            }
            if editor == Editor::Bedrock {
                if map.get("source").and_then(Value::as_str) != Some("keys") {
                    for key in ["accessKeyId", "secretAccessKey", "sessionToken"] {
                        map.remove(key);
                    }
                }
                if map.get("source").and_then(Value::as_str) != Some("profile") {
                    map.remove("profile");
                }
            }
            map.retain(|key, value| {
                !matches!(
                    key.as_str(),
                    "key"
                        | "proxy"
                        | "model"
                        | "credentialsPath"
                        | "project"
                        | "unavailable"
                        | "accessKeyId"
                        | "secretAccessKey"
                        | "sessionToken"
                        | "profile"
                ) || value.as_str().is_none_or(|v| !v.trim().is_empty())
                    || matches!((editor, key.as_str()), (Editor::Proxy, "proxy") | (Editor::Preview, "model"))
            });
        }
        Some((method, fields))
    }

    pub fn receive(&mut self, method: &str, output: &Value) -> bool {
        if method.starts_with("settings.") {
            match output["status"].as_str() {
                Some("conflict") => {
                    self.error = Some("Settings changed elsewhere. Reopen to review the latest values.".into());
                    return true;
                }
                Some("invalid") => {
                    self.error = Some(output["error"].as_str().unwrap_or("Invalid settings").into());
                    return true;
                }
                _ => {}
            }
            if method.ends_with(".read") {
                if !output["values"].is_object() || !output["revision"].is_string() {
                    self.error = Some("The plugin did not return settings and a revision.".into());
                    return true;
                }
                self.form.values = output["values"].clone();
            }
        }
        if method == "subscriptions.accounts.bedrock.region" && output["region"].is_string() {
            self.form.values["region"] = output["region"].clone();
        }
        if self.preload().is_some_and(|(read, _)| method == read)
            || matches!(method, "subscriptions.preview" | "subscriptions.vertex")
        {
            self.form.result = output.clone();
            self.form.loaded = true;
            return true;
        }
        false
    }
}

pub(super) fn parse_rates(input: &mut Value) -> Result<(), &'static str> {
    fn parse(row: &mut Value) -> Result<(), &'static str> {
        for key in ["input", "output", "cachedInput", "cacheWrite", "usd"] {
            if let Some(raw) = row[key].as_str() {
                row[key] = if raw.trim().is_empty() {
                    Value::Null
                } else {
                    let number = raw
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|n| n.is_finite() && *n >= 0.0)
                        .ok_or("Enter nonnegative numbers for all prices and budgets.")?;
                    json!(number)
                };
            }
        }
        Ok(())
    }
    if let Some(plan) = input.get_mut("plan") {
        parse(plan)?;
    }
    if let Some(prices) = input.get_mut("prices").and_then(Value::as_object_mut) {
        for row in prices.values_mut() {
            parse(row)?;
        }
    }
    Ok(())
}
