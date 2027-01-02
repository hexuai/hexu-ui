//! First-class Connectors built on Hexu's MCP and secret-reference substrate.
//!
//! Aligned with `hexu-connector-api` and stock Paseo MCP compatibility:
//! - Default safe posture: [`StartupMode::LazyOnDemand`] (zero subprocesses, zero
//!   timers, zero injected tokens until enabled/called) and [`AccessMode::ReadOnly`]
//!   unless the user explicitly opts into write access.
//! - Strict zero-plaintext secret boundary: persisted config stores only typed
//!   [`SecretRef`] values (`EnvVar`, `Keychain`, `DaemonSecret`) and redacted
//!   [`AuthState`] (`Disconnected`, `Configured`, `Expired`, `Error`). Raw tokens
//!   are never written to `config.json`, `session.json`, logs, or bug reports.
//! - Standard MCP compilation with optional additive `hexuConnector` metadata
//!   (`presetId`, `category`, `accessMode`, `startupMode`) so stock Paseo daemons
//!   run connectors natively via standard MCP while Hexu daemons unlock OAuth
//!   refresh, lazy-start lifecycle, and daemon-measured `ContextFootprint`.

use crate::icons::Icon;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// High-level category for organizing connectors in Settings and search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectorCategory {
    MailAndCalendar,
    FilesAndStorage,
    Knowledge,
    #[default]
    Engineering,
    Communication,
}

impl ConnectorCategory {
    pub const ALL: [Self; 5] = [
        Self::MailAndCalendar,
        Self::FilesAndStorage,
        Self::Knowledge,
        Self::Engineering,
        Self::Communication,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::MailAndCalendar => "Mail & Calendar",
            Self::FilesAndStorage => "Files & Storage",
            Self::Knowledge => "Knowledge",
            Self::Engineering => "Engineering",
            Self::Communication => "Communication",
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::MailAndCalendar => "mail-and-calendar",
            Self::FilesAndStorage => "files-and-storage",
            Self::Knowledge => "knowledge",
            Self::Engineering => "engineering",
            Self::Communication => "communication",
        }
    }
}

/// Filter selection for the Settings -> Connectors category pill bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConnectorFilter {
    #[default]
    All,
    Connected,
    Category(ConnectorCategory),
}

impl ConnectorFilter {
    pub const ALL_PILLS: [Self; 7] = [
        Self::All,
        Self::Connected,
        Self::Category(ConnectorCategory::MailAndCalendar),
        Self::Category(ConnectorCategory::FilesAndStorage),
        Self::Category(ConnectorCategory::Knowledge),
        Self::Category(ConnectorCategory::Engineering),
        Self::Category(ConnectorCategory::Communication),
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Connected => "Connected",
            Self::Category(cat) => cat.label(),
        }
    }
}

/// Safe startup lifecycle mode. Defaults to [`StartupMode::LazyOnDemand`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StartupMode {
    #[default]
    LazyOnDemand,
    AlwaysOn,
}

impl StartupMode {
    pub const fn is_lazy(self) -> bool {
        matches!(self, Self::LazyOnDemand)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::LazyOnDemand => "Lazy start",
            Self::AlwaysOn => "Always on",
        }
    }

    pub const fn wire_value(self) -> &'static str {
        match self {
            Self::LazyOnDemand => "lazyOnDemand",
            Self::AlwaysOn => "alwaysOn",
        }
    }
}

/// Permission posture for a connector. Defaults to [`AccessMode::ReadOnly`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AccessMode {
    #[default]
    ReadOnly,
    ReadWrite,
}

impl AccessMode {
    pub const fn is_read_only(self) -> bool {
        matches!(self, Self::ReadOnly)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "Read-only",
            Self::ReadWrite => "Read & write",
        }
    }

    pub const fn wire_value(self) -> &'static str {
        match self {
            Self::ReadOnly => "readOnly",
            Self::ReadWrite => "readWrite",
        }
    }
}

/// Non-secret reference to where a connector's credential lives.
///
/// Raw secrets are never represented in or serialized by this type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SecretRef {
    EnvVar { name: String },
    Keychain { service: String, account: String },
    DaemonSecret { key: String },
}

impl SecretRef {
    pub fn env_var(name: impl Into<String>) -> Self {
        Self::EnvVar { name: name.into() }
    }

    pub fn daemon_secret(connector_id: &str) -> Self {
        Self::DaemonSecret {
            key: format!("connector.{connector_id}"),
        }
    }

    pub fn keychain(connector_id: &str) -> Self {
        Self::Keychain {
            service: "hexu.connectors".to_owned(),
            account: connector_id.to_owned(),
        }
    }

    pub fn display_label(&self) -> String {
        match self {
            Self::EnvVar { name } => format!("env:{name}"),
            Self::Keychain { service, account } => format!("keychain:{service}/{account}"),
            Self::DaemonSecret { key } => format!("daemon:{key}"),
        }
    }

    pub fn env_var_name(&self) -> Option<&str> {
        match self {
            Self::EnvVar { name } if !name.trim().is_empty() => Some(name.as_str()),
            _ => None,
        }
    }
}

/// Redacted authentication state displayed in the UI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AuthState {
    #[default]
    Disconnected,
    Configured,
    Expired,
    Error,
}

impl AuthState {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Disconnected => "Disconnected",
            Self::Configured => "Configured",
            Self::Expired => "Expired",
            Self::Error => "Error",
        }
    }
}

/// Daemon-measured or catalog-estimated context footprint of a connector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextFootprint {
    pub tokens: u32,
    pub measured_by_daemon: bool,
}

/// Authentication and transport mechanism used by a connector.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AuthKind {
    OAuth,
    #[default]
    ApiToken,
    RemoteMcpUrl,
    LocalStdio,
}

impl AuthKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::OAuth => "OAuth",
            Self::ApiToken => "API token",
            Self::RemoteMcpUrl => "Remote MCP",
            Self::LocalStdio => "Local stdio",
        }
    }
}

/// Transport kind for user-created custom connectors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CustomTransport {
    #[default]
    RemoteMcpUrl,
    LocalStdio,
}

impl CustomTransport {
    pub const ALL: [Self; 2] = [Self::RemoteMcpUrl, Self::LocalStdio];

    pub const fn label(self) -> &'static str {
        match self {
            Self::RemoteMcpUrl => "Remote MCP URL",
            Self::LocalStdio => "Local command",
        }
    }

    pub const fn auth_kind(self) -> AuthKind {
        match self {
            Self::RemoteMcpUrl => AuthKind::RemoteMcpUrl,
            Self::LocalStdio => AuthKind::LocalStdio,
        }
    }
}

/// Whether a connector is exposed across all workspaces or restricted to one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
pub enum WorkspaceScope {
    #[default]
    AllWorkspaces,
    Workspace {
        workspace_id: String,
        #[serde(default)]
        workspace_name: String,
    },
}

impl WorkspaceScope {
    pub fn is_specific(&self) -> bool {
        matches!(self, Self::Workspace { .. })
    }

    pub fn label(&self) -> String {
        match self {
            Self::AllWorkspaces => "All workspaces".to_owned(),
            Self::Workspace { workspace_id, workspace_name } => {
                if workspace_name.trim().is_empty() {
                    format!("Workspace {workspace_id}")
                } else {
                    workspace_name.clone()
                }
            }
        }
    }
}

/// Live UI status badge for a connector card.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectorStatus {
    Connected,
    NeedsSetup,
    Disabled,
    Error,
}

impl ConnectorStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Connected => "Connected",
            Self::NeedsSetup => "Needs setup",
            Self::Disabled => "Disabled",
            Self::Error => "Error",
        }
    }
}

/// Declarative descriptor for a built-in connector in the curated catalog.
#[derive(Clone, Copy, Debug)]
pub struct ConnectorDescriptor {
    pub id: &'static str,
    pub name: &'static str,
    pub category: ConnectorCategory,
    pub summary: &'static str,
    pub icon: Icon,
    pub auth_kind: AuthKind,
    pub default_endpoint_or_command: &'static str,
    pub default_args: &'static [&'static str],
    pub default_env_var: &'static str,
    pub oauth_authorize_url: Option<&'static str>,
    pub scopes: &'static [&'static str],
    pub read_only_option: bool,
    pub lazy_start: bool,
    pub estimated_context_tokens: u32,
    pub docs_url: &'static str,
    pub onboarding_featured: bool,
    /// Hints used to match stock Paseo daemon `mcpServers` entries back to this preset.
    pub match_hints: &'static [&'static str],
}

/// Curated catalog of built-in connectors backed by standard MCP transports.
pub const CATALOG: &[ConnectorDescriptor] = &[
    // Mail & Calendar
    ConnectorDescriptor {
        id: "gmail",
        name: "Gmail",
        category: ConnectorCategory::MailAndCalendar,
        summary: "Search threads, read messages, and draft or send replies from your inbox.",
        icon: Icon::MessageSquare,
        auth_kind: AuthKind::OAuth,
        default_endpoint_or_command: "https://gmail.googleapis.com/mcp",
        default_args: &[],
        default_env_var: "GMAIL_OAUTH_TOKEN",
        oauth_authorize_url: Some("https://accounts.google.com/o/oauth2/v2/auth"),
        scopes: &["gmail.readonly", "gmail.compose", "gmail.send"],
        read_only_option: true,
        lazy_start: true,
        estimated_context_tokens: 1400,
        docs_url: "https://developers.google.com/gmail/api",
        onboarding_featured: true,
        match_hints: &["gmail.googleapis.com", "mcp-gmail", "server-gmail"],
    },
    ConnectorDescriptor {
        id: "google-calendar",
        name: "Google Calendar",
        category: ConnectorCategory::MailAndCalendar,
        summary: "Check availability, inspect upcoming meetings, and schedule calendar events.",
        icon: Icon::CalendarDays,
        auth_kind: AuthKind::OAuth,
        default_endpoint_or_command: "https://www.googleapis.com/calendar/v3/mcp",
        default_args: &[],
        default_env_var: "GOOGLE_CALENDAR_OAUTH_TOKEN",
        oauth_authorize_url: Some("https://accounts.google.com/o/oauth2/v2/auth"),
        scopes: &["calendar.readonly", "calendar.events"],
        read_only_option: true,
        lazy_start: true,
        estimated_context_tokens: 950,
        docs_url: "https://developers.google.com/calendar/api",
        onboarding_featured: true,
        match_hints: &["googleapis.com/calendar", "google-calendar", "gcal"],
    },
    ConnectorDescriptor {
        id: "outlook",
        name: "Outlook / Microsoft 365",
        category: ConnectorCategory::MailAndCalendar,
        summary: "Read Microsoft 365 email, manage calendar invites, and search contacts.",
        icon: Icon::CalendarDays,
        auth_kind: AuthKind::OAuth,
        default_endpoint_or_command: "https://graph.microsoft.com/mcp",
        default_args: &[],
        default_env_var: "MICROSOFT_GRAPH_TOKEN",
        oauth_authorize_url: Some("https://login.microsoftonline.com/common/oauth2/v2.0/authorize"),
        scopes: &["Mail.Read", "Mail.Send", "Calendars.ReadWrite"],
        read_only_option: true,
        lazy_start: true,
        estimated_context_tokens: 1500,
        docs_url: "https://learn.microsoft.com/en-us/graph/overview",
        onboarding_featured: false,
        match_hints: &["graph.microsoft.com", "outlook", "microsoft-365"],
    },
    // Files & Storage
    ConnectorDescriptor {
        id: "dropbox",
        name: "Dropbox",
        category: ConnectorCategory::FilesAndStorage,
        summary: "Browse folders, search shared documents, and read or upload project assets.",
        icon: Icon::Cloud,
        auth_kind: AuthKind::OAuth,
        default_endpoint_or_command: "https://api.dropboxapi.com/mcp",
        default_args: &[],
        default_env_var: "DROPBOX_ACCESS_TOKEN",
        oauth_authorize_url: Some("https://www.dropbox.com/oauth2/authorize"),
        scopes: &["files.metadata.read", "files.content.read", "files.content.write"],
        read_only_option: true,
        lazy_start: true,
        estimated_context_tokens: 1100,
        docs_url: "https://www.dropbox.com/developers/documentation",
        onboarding_featured: true,
        match_hints: &["dropboxapi.com", "dropbox"],
    },
    ConnectorDescriptor {
        id: "google-drive",
        name: "Google Drive",
        category: ConnectorCategory::FilesAndStorage,
        summary: "Search Drive files, read Docs and Sheets, and inspect shared team folders.",
        icon: Icon::HardDrive,
        auth_kind: AuthKind::OAuth,
        default_endpoint_or_command: "https://www.googleapis.com/drive/v3/mcp",
        default_args: &[],
        default_env_var: "GOOGLE_DRIVE_OAUTH_TOKEN",
        oauth_authorize_url: Some("https://accounts.google.com/o/oauth2/v2/auth"),
        scopes: &["drive.readonly", "drive.file"],
        read_only_option: true,
        lazy_start: true,
        estimated_context_tokens: 1350,
        docs_url: "https://developers.google.com/drive/api",
        onboarding_featured: true,
        match_hints: &["googleapis.com/drive", "server-gdrive", "gdrive"],
    },
    // Knowledge
    ConnectorDescriptor {
        id: "notion",
        name: "Notion",
        category: ConnectorCategory::Knowledge,
        summary: "Query databases, read team wikis, and create or update workspace pages.",
        icon: Icon::BookOpen,
        auth_kind: AuthKind::OAuth,
        default_endpoint_or_command: "https://mcp.notion.com/mcp",
        default_args: &[],
        default_env_var: "NOTION_TOKEN",
        oauth_authorize_url: Some("https://api.notion.com/v1/oauth/authorize"),
        scopes: &["read_content", "update_content", "insert_content"],
        read_only_option: true,
        lazy_start: true,
        estimated_context_tokens: 1650,
        docs_url: "https://developers.notion.com/docs/mcp",
        onboarding_featured: true,
        match_hints: &["mcp.notion.com", "notion-mcp"],
    },
    ConnectorDescriptor {
        id: "obsidian",
        name: "Obsidian / Local Vault",
        category: ConnectorCategory::Knowledge,
        summary: "Search local Markdown notes, backlinks, and daily logs inside an Obsidian vault.",
        icon: Icon::FolderOpen,
        auth_kind: AuthKind::LocalStdio,
        default_endpoint_or_command: "npx",
        default_args: &["-y", "@modelcontextprotocol/server-filesystem", "${OBSIDIAN_VAULT_PATH}"],
        default_env_var: "OBSIDIAN_VAULT_PATH",
        oauth_authorize_url: None,
        scopes: &["vault.read", "vault.write"],
        read_only_option: true,
        lazy_start: true,
        estimated_context_tokens: 750,
        docs_url: "https://modelcontextprotocol.io/docs",
        onboarding_featured: false,
        match_hints: &["obsidian", "OBSIDIAN_VAULT_PATH"],
    },
    ConnectorDescriptor {
        id: "confluence",
        name: "Confluence",
        category: ConnectorCategory::Knowledge,
        summary: "Search engineering runbooks, read spaces, and draft documentation pages.",
        icon: Icon::FileText,
        auth_kind: AuthKind::ApiToken,
        default_endpoint_or_command: "https://mcp.atlassian.com/v1/confluence/mcp",
        default_args: &[],
        default_env_var: "CONFLUENCE_API_TOKEN",
        oauth_authorize_url: None,
        scopes: &["read:confluence-content.all", "write:confluence-content"],
        read_only_option: true,
        lazy_start: true,
        estimated_context_tokens: 1450,
        docs_url: "https://developer.atlassian.com/cloud/confluence/rest/v2/",
        onboarding_featured: false,
        match_hints: &["atlassian.com/v1/confluence", "confluence"],
    },
    // Engineering
    ConnectorDescriptor {
        id: "github",
        name: "GitHub",
        category: ConnectorCategory::Engineering,
        summary: "Inspect repositories, review pull requests, triage issues, and check Actions runs.",
        icon: Icon::GitPullRequest,
        auth_kind: AuthKind::ApiToken,
        default_endpoint_or_command: "https://mcp.github.com/mcp",
        default_args: &[],
        default_env_var: "GITHUB_PERSONAL_ACCESS_TOKEN",
        oauth_authorize_url: None,
        scopes: &["repo", "read:org", "issues", "pull_requests"],
        read_only_option: true,
        lazy_start: true,
        estimated_context_tokens: 2200,
        docs_url: "https://github.com/github/github-mcp-server",
        onboarding_featured: true,
        match_hints: &["mcp.github.com", "github-mcp-server", "server-github"],
    },
    ConnectorDescriptor {
        id: "linear",
        name: "Linear",
        category: ConnectorCategory::Engineering,
        summary: "Search issues, update cycle status, read project specs, and file bug tickets.",
        icon: Icon::ListChecks,
        auth_kind: AuthKind::OAuth,
        default_endpoint_or_command: "https://mcp.linear.app/mcp",
        default_args: &[],
        default_env_var: "LINEAR_API_KEY",
        oauth_authorize_url: Some("https://linear.app/oauth/authorize"),
        scopes: &["read", "write", "issues:create"],
        read_only_option: true,
        lazy_start: true,
        estimated_context_tokens: 1300,
        docs_url: "https://linear.app/docs/mcp",
        onboarding_featured: true,
        match_hints: &["mcp.linear.app", "linear-mcp"],
    },
    ConnectorDescriptor {
        id: "jira",
        name: "Jira",
        category: ConnectorCategory::Engineering,
        summary: "Query sprints, update ticket transitions, and attach implementation notes.",
        icon: Icon::SquareKanban,
        auth_kind: AuthKind::ApiToken,
        default_endpoint_or_command: "https://mcp.atlassian.com/v1/jira/mcp",
        default_args: &[],
        default_env_var: "JIRA_API_TOKEN",
        oauth_authorize_url: None,
        scopes: &["read:jira-work", "write:jira-work"],
        read_only_option: true,
        lazy_start: true,
        estimated_context_tokens: 1600,
        docs_url: "https://developer.atlassian.com/cloud/jira/platform/",
        onboarding_featured: false,
        match_hints: &["atlassian.com/v1/jira", "jira-mcp"],
    },
    ConnectorDescriptor {
        id: "sentry",
        name: "Sentry",
        category: ConnectorCategory::Engineering,
        summary: "Inspect production stack traces, release regressions, and error frequency.",
        icon: Icon::Bug,
        auth_kind: AuthKind::ApiToken,
        default_endpoint_or_command: "https://mcp.sentry.dev/mcp",
        default_args: &[],
        default_env_var: "SENTRY_AUTH_TOKEN",
        oauth_authorize_url: None,
        scopes: &["event:read", "project:read", "org:read"],
        read_only_option: true,
        lazy_start: true,
        estimated_context_tokens: 1150,
        docs_url: "https://docs.sentry.io/",
        onboarding_featured: false,
        match_hints: &["mcp.sentry.dev", "sentry-mcp"],
    },
    ConnectorDescriptor {
        id: "postgres-sqlite",
        name: "Postgres / SQLite",
        category: ConnectorCategory::Engineering,
        summary: "Inspect database schemas and run read-safe SQL queries via local stdio MCP.",
        icon: Icon::Database,
        auth_kind: AuthKind::LocalStdio,
        default_endpoint_or_command: "npx",
        default_args: &["-y", "@modelcontextprotocol/server-postgres", "${DATABASE_URL}"],
        default_env_var: "DATABASE_URL",
        oauth_authorize_url: None,
        scopes: &["schema.read", "query.read"],
        read_only_option: true,
        lazy_start: true,
        estimated_context_tokens: 850,
        docs_url: "https://modelcontextprotocol.io/docs",
        onboarding_featured: false,
        match_hints: &["server-postgres", "server-sqlite", "DATABASE_URL"],
    },
    // Communication
    ConnectorDescriptor {
        id: "slack",
        name: "Slack",
        category: ConnectorCategory::Communication,
        summary: "Read channel history, search threads, and post team updates when asked.",
        icon: Icon::Users,
        auth_kind: AuthKind::OAuth,
        default_endpoint_or_command: "https://mcp.slack.com/mcp",
        default_args: &[],
        default_env_var: "SLACK_BOT_TOKEN",
        oauth_authorize_url: Some("https://slack.com/oauth/v2/authorize"),
        scopes: &["channels:history", "channels:read", "chat:write"],
        read_only_option: true,
        lazy_start: true,
        estimated_context_tokens: 1500,
        docs_url: "https://api.slack.com/",
        onboarding_featured: true,
        match_hints: &["mcp.slack.com", "server-slack", "slack-mcp"],
    },
    ConnectorDescriptor {
        id: "discord",
        name: "Discord",
        category: ConnectorCategory::Communication,
        summary: "Read server channels, search community threads, and send webhook or bot replies.",
        icon: Icon::MessageSquare,
        auth_kind: AuthKind::ApiToken,
        default_endpoint_or_command: "npx",
        default_args: &["-y", "mcp-discord"],
        default_env_var: "DISCORD_BOT_TOKEN",
        oauth_authorize_url: None,
        scopes: &["channels.read", "messages.read", "messages.send"],
        read_only_option: true,
        lazy_start: true,
        estimated_context_tokens: 950,
        docs_url: "https://discord.com/developers/docs/intro",
        onboarding_featured: false,
        match_hints: &["mcp-discord", "discord"],
    },
];

/// Looks up a built-in connector descriptor by its stable ID.
pub fn find_builtin(id: &str) -> Option<&'static ConnectorDescriptor> {
    CATALOG.iter().find(|item| item.id == id)
}

/// Popular built-in connectors highlighted during the onboarding wizard.
pub fn onboarding_presets() -> Vec<&'static ConnectorDescriptor> {
    CATALOG.iter().filter(|item| item.onboarding_featured).collect()
}

/// Matches an arbitrary daemon `mcpServers` entry back to a built-in catalog preset.
///
/// Works seamlessly with both Hexu daemons (via additive `hexuConnector.presetId`)
/// and stock Paseo daemons (via key, URL host, or stdio command/args heuristics).
pub fn match_daemon_server_to_preset(server_key: &str, server: &Value) -> Option<&'static ConnectorDescriptor> {
    if let Some(preset_id) = server
        .get("hexuConnector")
        .and_then(|meta| meta.get("presetId"))
        .and_then(Value::as_str)
        && let Some(desc) = find_builtin(preset_id)
    {
        return Some(desc);
    }
    let normalized_key = slugify_connector_id(server_key);
    if let Some(desc) = find_builtin(&normalized_key) {
        return Some(desc);
    }
    let url = server.get("url").and_then(Value::as_str).unwrap_or_default().to_ascii_lowercase();
    let command = server.get("command").and_then(Value::as_str).unwrap_or_default().to_ascii_lowercase();
    let args = server
        .get("args")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_lowercase()
        })
        .unwrap_or_default();
    let combined = format!("{url} {command} {args}");
    CATALOG.iter().find(|desc| {
        desc.match_hints
            .iter()
            .any(|hint| combined.contains(&hint.to_ascii_lowercase()))
    })
}

/// Reads an optional daemon-measured context token footprint from `hexuConnector.contextFootprint`.
fn daemon_measured_tokens(server: &Value) -> Option<u32> {
    let meta = server.get("hexuConnector")?;
    meta.get("contextFootprint")
        .and_then(|fp| fp.get("tokens").or(Some(fp)))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
}

/// Reads an optional redacted `AuthState` reported by a Hexu daemon.
fn daemon_auth_state(server: &Value) -> Option<AuthState> {
    let raw = server
        .get("hexuConnector")
        .and_then(|meta| meta.get("authState"))
        .and_then(Value::as_str)?;
    match raw {
        "configured" => Some(AuthState::Configured),
        "expired" => Some(AuthState::Expired),
        "error" => Some(AuthState::Error),
        "disconnected" => Some(AuthState::Disconnected),
        _ => None,
    }
}

/// Specification for a user-created custom connector.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomConnectorSpec {
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub category: ConnectorCategory,
    #[serde(default)]
    pub transport: CustomTransport,
    pub endpoint_or_command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub estimated_context_tokens: u32,
}

/// Persisted non-secret metadata and secret reference for a configured connector.
///
/// Defaults follow the safe posture: [`StartupMode::LazyOnDemand`] and [`AccessMode::ReadOnly`].
/// Raw tokens or passwords are never stored in this struct.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ConnectorEntry {
    pub id: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<CustomConnectorSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args_override: Option<Vec<String>>,
    /// Environment variable name used when resolving `${ENV_VAR}` references.
    #[serde(default)]
    pub env_var: String,
    /// Typed non-secret credential reference (env var, keychain, or daemon secret).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_ref: Option<SecretRef>,
    /// Redacted authentication state for UI display.
    #[serde(default)]
    pub auth_state: AuthState,
    /// Default safe posture: read-only unless write access is explicitly enabled.
    #[serde(default)]
    pub access_mode: AccessMode,
    /// Default safe posture: lazy on-demand startup (zero subprocesses until called).
    #[serde(default)]
    pub startup_mode: StartupMode,
    #[serde(default)]
    pub workspace_scope: WorkspaceScope,
    /// True when modified offline or during onboarding before daemon MCP sync.
    #[serde(default)]
    pub staged_for_sync: bool,
    /// Sanitized last error message (never holds raw credentials).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

impl Default for ConnectorEntry {
    fn default() -> Self {
        Self {
            id: String::new(),
            enabled: false,
            custom: None,
            endpoint_override: None,
            args_override: None,
            env_var: String::new(),
            secret_ref: None,
            auth_state: AuthState::Disconnected,
            access_mode: AccessMode::ReadOnly,
            startup_mode: StartupMode::LazyOnDemand,
            workspace_scope: WorkspaceScope::AllWorkspaces,
            staged_for_sync: false,
            last_error: None,
        }
    }
}

impl ConnectorEntry {
    /// Creates an onboarding-staged entry for a built-in connector in the default safe posture
    /// (`LazyOnDemand` + `ReadOnly`), ready for the user to finish auth later.
    pub fn staged_builtin(desc: &ConnectorDescriptor) -> Self {
        Self {
            id: desc.id.to_owned(),
            enabled: true,
            custom: None,
            endpoint_override: None,
            args_override: None,
            env_var: desc.default_env_var.to_owned(),
            secret_ref: None,
            auth_state: AuthState::Disconnected,
            access_mode: AccessMode::ReadOnly,
            startup_mode: StartupMode::LazyOnDemand,
            workspace_scope: WorkspaceScope::AllWorkspaces,
            staged_for_sync: true,
            last_error: None,
        }
    }

    pub fn category(&self) -> ConnectorCategory {
        if let Some(custom) = &self.custom {
            custom.category
        } else if let Some(desc) = find_builtin(&self.id) {
            desc.category
        } else {
            ConnectorCategory::Engineering
        }
    }

    pub fn auth_kind(&self) -> AuthKind {
        if let Some(custom) = &self.custom {
            custom.transport.auth_kind()
        } else if let Some(desc) = find_builtin(&self.id) {
            desc.auth_kind
        } else {
            AuthKind::RemoteMcpUrl
        }
    }

    pub fn effective_endpoint_or_command(&self) -> String {
        if let Some(override_val) = self.endpoint_override.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            override_val.to_owned()
        } else if let Some(custom) = &self.custom {
            custom.endpoint_or_command.clone()
        } else if let Some(desc) = find_builtin(&self.id) {
            desc.default_endpoint_or_command.to_owned()
        } else {
            String::new()
        }
    }

    pub fn effective_args(&self) -> Vec<String> {
        if let Some(args) = &self.args_override {
            args.clone()
        } else if let Some(custom) = &self.custom {
            custom.args.clone()
        } else if let Some(desc) = find_builtin(&self.id) {
            desc.default_args.iter().map(|s| (*s).to_owned()).collect()
        } else {
            Vec::new()
        }
    }

    pub fn effective_env_var(&self) -> String {
        if let Some(name) = self.secret_ref.as_ref().and_then(SecretRef::env_var_name) {
            return name.to_owned();
        }
        let trimmed = self.env_var.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
        find_builtin(&self.id)
            .map(|desc| desc.default_env_var.to_owned())
            .unwrap_or_default()
    }

    pub fn requires_credential(&self) -> bool {
        match self.auth_kind() {
            AuthKind::OAuth | AuthKind::ApiToken => true,
            AuthKind::RemoteMcpUrl | AuthKind::LocalStdio => false,
        }
    }

    pub fn is_credential_configured(&self) -> bool {
        self.auth_state == AuthState::Configured || self.secret_ref.is_some()
    }

    /// True if this connector has enough configuration to be compiled to daemon `mcpServers`.
    pub fn ready_for_daemon_sync(&self) -> bool {
        let endpoint = self.effective_endpoint_or_command();
        if endpoint.trim().is_empty() {
            return false;
        }
        if !self.enabled {
            return true;
        }
        !self.requires_credential() || self.is_credential_configured()
    }

    /// Computes the redacted [`AuthState`] considering any live daemon `mcpServers` entry.
    pub fn effective_auth_state(&self, daemon_server: Option<&Value>) -> AuthState {
        if self.last_error.as_deref().is_some_and(|err| !err.trim().is_empty()) {
            return AuthState::Error;
        }
        if let Some(state) = daemon_server.and_then(daemon_auth_state) {
            return state;
        }
        if self.auth_state != AuthState::Disconnected {
            return self.auth_state;
        }
        if daemon_server.is_some() || self.secret_ref.is_some() || !self.requires_credential() {
            AuthState::Configured
        } else {
            AuthState::Disconnected
        }
    }

    /// Computes the user-visible status badge given an optional matched daemon `mcpServers` entry.
    pub fn status(&self, daemon_server: Option<&Value>) -> ConnectorStatus {
        let auth = self.effective_auth_state(daemon_server);
        if auth == AuthState::Error
            || self.last_error.as_deref().is_some_and(|err| !err.trim().is_empty())
        {
            return ConnectorStatus::Error;
        }
        if !self.enabled {
            return ConnectorStatus::Disabled;
        }
        if auth == AuthState::Expired {
            return ConnectorStatus::NeedsSetup;
        }
        let daemon_enabled = daemon_server
            .is_some_and(|server| server.get("enabled").and_then(Value::as_bool).unwrap_or(true));
        if daemon_enabled {
            return ConnectorStatus::Connected;
        }
        if self.requires_credential() && !self.is_credential_configured() {
            return ConnectorStatus::NeedsSetup;
        }
        if self.effective_endpoint_or_command().trim().is_empty() {
            return ConnectorStatus::NeedsSetup;
        }
        ConnectorStatus::Connected
    }

    /// Compiles this connector into a standard daemon `mcpServers.<id>` object compatible
    /// with stock Paseo daemons, plus optional additive `hexuConnector` metadata.
    ///
    /// When `volatile_token` is provided (strictly in-memory during an active daemon save),
    /// it is forwarded solely inside the encrypted daemon RPC patch and never persisted
    /// to client config.
    pub fn to_daemon_mcp_server(&self, volatile_token: Option<&str>) -> Value {
        let endpoint = self.effective_endpoint_or_command();
        let env_var = self.effective_env_var();
        let mut server = Map::new();
        let is_stdio = matches!(self.auth_kind(), AuthKind::LocalStdio);

        if is_stdio {
            server.insert("type".to_owned(), json!("stdio"));
            server.insert("command".to_owned(), json!(endpoint));
            server.insert("args".to_owned(), json!(self.effective_args()));
        } else {
            server.insert("type".to_owned(), json!("http"));
            server.insert("url".to_owned(), json!(endpoint));
        }

        server.insert("enabled".to_owned(), json!(self.enabled));

        // Standard MCP env/header injection uses `${ENV_VAR}` references so stock Paseo daemons
        // can run natively without plaintext tokens on disk.
        if !env_var.is_empty() {
            let mut env_map = Map::new();
            if let Some(secret) = volatile_token.map(str::trim).filter(|s| !s.is_empty()) {
                env_map.insert(env_var.clone(), json!(secret));
            } else {
                env_map.insert(env_var.clone(), json!(format!("${{{env_var}}}")));
            }
            server.insert("env".to_owned(), Value::Object(env_map));

            if !is_stdio {
                let mut headers = Map::new();
                if let Some(secret) = volatile_token.map(str::trim).filter(|s| !s.is_empty()) {
                    headers.insert("Authorization".to_owned(), json!(format!("Bearer {secret}")));
                } else {
                    headers.insert("Authorization".to_owned(), json!(format!("Bearer ${{{env_var}}}")));
                }
                server.insert("headers".to_owned(), Value::Object(headers));
            }
        } else if !is_stdio
            && let Some(secret) = volatile_token.map(str::trim).filter(|s| !s.is_empty())
        {
            let mut headers = Map::new();
            headers.insert("Authorization".to_owned(), json!(format!("Bearer {secret}")));
            server.insert("headers".to_owned(), Value::Object(headers));
        }

        // Additive Hexu metadata (ignored safely by stock Paseo daemons, consumed by hexu-core).
        let mut hexu_meta = Map::new();
        if find_builtin(&self.id).is_some() {
            hexu_meta.insert("presetId".to_owned(), json!(self.id));
        }
        hexu_meta.insert("category".to_owned(), json!(self.category().slug()));
        hexu_meta.insert("accessMode".to_owned(), json!(self.access_mode.wire_value()));
        hexu_meta.insert("startupMode".to_owned(), json!(self.startup_mode.wire_value()));
        if let Some(secret_ref) = &self.secret_ref
            && let Ok(val) = serde_json::to_value(secret_ref)
        {
            hexu_meta.insert("secretRef".to_owned(), val);
        }
        if let WorkspaceScope::Workspace { workspace_id, .. } = &self.workspace_scope {
            hexu_meta.insert("workspaceId".to_owned(), json!(workspace_id));
        }
        server.insert("hexuConnector".to_owned(), Value::Object(hexu_meta));

        Value::Object(server)
    }
}

/// Unified view of either a built-in catalog connector or a custom connector.
#[derive(Clone, Debug)]
pub struct ResolvedConnector {
    pub id: String,
    pub name: String,
    pub category: ConnectorCategory,
    pub summary: String,
    pub icon: Icon,
    pub auth_kind: AuthKind,
    pub default_endpoint_or_command: String,
    pub default_args: Vec<String>,
    pub default_env_var: String,
    pub oauth_authorize_url: Option<String>,
    pub scopes: Vec<String>,
    pub read_only_option: bool,
    pub startup_mode: StartupMode,
    pub access_mode: AccessMode,
    pub footprint: ContextFootprint,
    pub docs_url: Option<String>,
    pub is_custom: bool,
    pub configured: Option<ConnectorEntry>,
    pub auth_state: AuthState,
    pub status: ConnectorStatus,
    /// True when matched from a stock Paseo daemon `mcpServers` entry without local config.
    pub matched_from_daemon: bool,
}

impl ResolvedConnector {
    pub fn matches_query(&self, query: &str) -> bool {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        let haystack = format!(
            "{} {} {} {} {} {}",
            self.id,
            self.name,
            self.summary,
            self.category.label(),
            self.auth_kind.label(),
            self.access_mode.label()
        )
        .to_ascii_lowercase();
        q.split_whitespace().all(|token| haystack.contains(token))
    }

    pub fn matches_filter(&self, filter: ConnectorFilter) -> bool {
        match filter {
            ConnectorFilter::All => true,
            ConnectorFilter::Connected => matches!(
                self.status,
                ConnectorStatus::Connected | ConnectorStatus::NeedsSetup | ConnectorStatus::Error
            ),
            ConnectorFilter::Category(cat) => self.category == cat,
        }
    }
}

/// Redacted, headless snapshot of a single connector's catalog, binding, and status.
///
/// Safe to serialize and read programmatically without an open UI window; exposes only
/// redacted [`AuthState`] and non-secret [`SecretRef`] bindings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorSnapshotItem {
    pub id: String,
    pub name: String,
    pub category: ConnectorCategory,
    pub auth_kind: AuthKind,
    pub status: ConnectorStatus,
    pub auth_state: AuthState,
    pub access_mode: AccessMode,
    pub startup_mode: StartupMode,
    pub workspace_scope: WorkspaceScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_ref: Option<SecretRef>,
    pub footprint: ContextFootprint,
    pub is_custom: bool,
    pub matched_from_daemon: bool,
    pub staged_for_sync: bool,
}

/// Redacted headless snapshot of all connectors and summary counters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorsSnapshot {
    pub connected_count: usize,
    pub estimated_context_tokens: u32,
    pub needs_setup_count: usize,
    pub staged_sync_count: usize,
    pub connectors: Vec<ConnectorSnapshotItem>,
}

/// Persisted Connectors configuration inside `AppConfig` (`~/.hexu/ui/config.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ConnectorsConfig {
    /// Configured built-in and custom connectors keyed by stable connector ID.
    #[serde(default)]
    pub entries: BTreeMap<String, ConnectorEntry>,
}

impl ConnectorsConfig {
    pub fn get(&self, id: &str) -> Option<&ConnectorEntry> {
        self.entries.get(id)
    }

    pub fn upsert(&mut self, mut entry: ConnectorEntry) {
        if let Some(err) = entry.last_error.take() {
            entry.last_error = Some(sanitize_text(&err));
        }
        // Defensively reject raw secret tokens in SecretRef fields.
        if let Some(secret_ref) = &entry.secret_ref {
            let suspicious = match secret_ref {
                SecretRef::EnvVar { name } => looks_like_raw_secret(name) || validate_env_var(name).is_err(),
                SecretRef::Keychain { service, account } => {
                    looks_like_raw_secret(service) || looks_like_raw_secret(account)
                }
                SecretRef::DaemonSecret { key } => looks_like_raw_secret(key),
            };
            if suspicious {
                entry.secret_ref = Some(SecretRef::daemon_secret(&entry.id));
            }
        }
        if looks_like_raw_secret(&entry.env_var) {
            entry.env_var.clear();
        }
        self.entries.insert(entry.id.clone(), entry);
    }

    pub fn disconnect(&mut self, id: &str) -> bool {
        self.entries.remove(id).is_some()
    }

    /// Resolves all built-in catalog items plus user-created custom connectors in stable order,
    /// matching stock Paseo or Hexu daemon `mcpServers` entries back to presets.
    pub fn resolved_list(
        &self,
        daemon_servers: Option<&BTreeMap<String, Value>>,
    ) -> Vec<ResolvedConnector> {
        let mut matched_by_preset: BTreeMap<&str, &Value> = BTreeMap::new();
        if let Some(servers) = daemon_servers {
            for (key, value) in servers {
                if let Some(desc) = match_daemon_server_to_preset(key, value) {
                    matched_by_preset.entry(desc.id).or_insert(value);
                }
            }
        }

        let mut items = Vec::with_capacity(CATALOG.len() + self.entries.len());
        for desc in CATALOG {
            let configured = self.entries.get(desc.id).cloned();
            let daemon_server = daemon_servers
                .and_then(|map| map.get(desc.id))
                .or_else(|| matched_by_preset.get(desc.id).copied());
            let (status, auth_state, matched_from_daemon) = match &configured {
                Some(entry) => (
                    entry.status(daemon_server),
                    entry.effective_auth_state(daemon_server),
                    false,
                ),
                None => {
                    if let Some(server) = daemon_server {
                        let enabled = server.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                        let auth = daemon_auth_state(server).unwrap_or(AuthState::Configured);
                        let status = if auth == AuthState::Error {
                            ConnectorStatus::Error
                        } else if !enabled {
                            ConnectorStatus::Disabled
                        } else if auth == AuthState::Expired {
                            ConnectorStatus::NeedsSetup
                        } else {
                            ConnectorStatus::Connected
                        };
                        (status, auth, true)
                    } else {
                        (ConnectorStatus::Disabled, AuthState::Disconnected, false)
                    }
                }
            };
            let startup_mode = configured
                .as_ref()
                .map_or(StartupMode::LazyOnDemand, |entry| entry.startup_mode);
            let access_mode = configured
                .as_ref()
                .map_or(AccessMode::ReadOnly, |entry| entry.access_mode);
            let footprint = match daemon_server.and_then(daemon_measured_tokens) {
                Some(tokens) => ContextFootprint { tokens, measured_by_daemon: true },
                None => ContextFootprint {
                    tokens: desc.estimated_context_tokens,
                    measured_by_daemon: false,
                },
            };

            items.push(ResolvedConnector {
                id: desc.id.to_owned(),
                name: desc.name.to_owned(),
                category: desc.category,
                summary: desc.summary.to_owned(),
                icon: desc.icon,
                auth_kind: desc.auth_kind,
                default_endpoint_or_command: desc.default_endpoint_or_command.to_owned(),
                default_args: desc.default_args.iter().map(|s| (*s).to_owned()).collect(),
                default_env_var: desc.default_env_var.to_owned(),
                oauth_authorize_url: desc.oauth_authorize_url.map(str::to_owned),
                scopes: desc.scopes.iter().map(|s| (*s).to_owned()).collect(),
                read_only_option: desc.read_only_option,
                startup_mode,
                access_mode,
                footprint,
                docs_url: Some(desc.docs_url.to_owned()),
                is_custom: false,
                configured,
                auth_state,
                status,
                matched_from_daemon,
            });
        }

        for entry in self.entries.values() {
            let Some(custom) = &entry.custom else {
                continue;
            };
            if find_builtin(&entry.id).is_some() {
                continue;
            }
            let daemon_server = daemon_servers.and_then(|map| map.get(&entry.id));
            let status = entry.status(daemon_server);
            let auth_state = entry.effective_auth_state(daemon_server);
            let default_tokens = if custom.estimated_context_tokens > 0 {
                custom.estimated_context_tokens
            } else {
                900
            };
            let footprint = match daemon_server.and_then(daemon_measured_tokens) {
                Some(tokens) => ContextFootprint { tokens, measured_by_daemon: true },
                None => ContextFootprint {
                    tokens: default_tokens,
                    measured_by_daemon: false,
                },
            };
            items.push(ResolvedConnector {
                id: entry.id.clone(),
                name: custom.name.clone(),
                category: custom.category,
                summary: if custom.summary.trim().is_empty() {
                    format!("Custom {} connector.", custom.transport.label())
                } else {
                    custom.summary.clone()
                },
                icon: match custom.transport {
                    CustomTransport::RemoteMcpUrl => Icon::Globe,
                    CustomTransport::LocalStdio => Icon::SquareTerminal,
                },
                auth_kind: custom.transport.auth_kind(),
                default_endpoint_or_command: custom.endpoint_or_command.clone(),
                default_args: custom.args.clone(),
                default_env_var: entry.env_var.clone(),
                oauth_authorize_url: None,
                scopes: Vec::new(),
                read_only_option: true,
                startup_mode: entry.startup_mode,
                access_mode: entry.access_mode,
                footprint,
                docs_url: None,
                is_custom: true,
                configured: Some(entry.clone()),
                auth_state,
                status,
                matched_from_daemon: false,
            });
        }

        items
    }

    /// Builds a redacted, JSON-serializable snapshot of connector catalog, bindings, and
    /// status directly from persisted config and daemon MCP state without any UI window.
    pub fn headless_snapshot(
        &self,
        daemon_servers: Option<&BTreeMap<String, Value>>,
    ) -> ConnectorsSnapshot {
        let (connected_count, estimated_context_tokens, needs_setup_count) =
            self.summary_stats(daemon_servers);
        let staged_sync_count = self.staged_sync_count();
        let connectors = self
            .resolved_list(daemon_servers)
            .into_iter()
            .map(|item| {
                let (workspace_scope, secret_ref, staged_for_sync) = match item.configured {
                    Some(entry) => (entry.workspace_scope, entry.secret_ref, entry.staged_for_sync),
                    None => (WorkspaceScope::AllWorkspaces, None, false),
                };
                ConnectorSnapshotItem {
                    id: item.id,
                    name: item.name,
                    category: item.category,
                    auth_kind: item.auth_kind,
                    status: item.status,
                    auth_state: item.auth_state,
                    access_mode: item.access_mode,
                    startup_mode: item.startup_mode,
                    workspace_scope,
                    secret_ref,
                    footprint: item.footprint,
                    is_custom: item.is_custom,
                    matched_from_daemon: item.matched_from_daemon,
                    staged_for_sync,
                }
            })
            .collect();
        ConnectorsSnapshot {
            connected_count,
            estimated_context_tokens,
            needs_setup_count,
            staged_sync_count,
            connectors,
        }
    }

    /// Counts connected connectors, their total context tokens, and how many still need setup.
    pub fn summary_stats(
        &self,
        daemon_servers: Option<&BTreeMap<String, Value>>,
    ) -> (usize, u32, usize) {
        let mut connected = 0usize;
        let mut est_tokens = 0u32;
        let mut needs_setup = 0usize;
        for item in self.resolved_list(daemon_servers) {
            match item.status {
                ConnectorStatus::Connected => {
                    connected += 1;
                    est_tokens = est_tokens.saturating_add(item.footprint.tokens);
                }
                ConnectorStatus::NeedsSetup => {
                    needs_setup += 1;
                }
                ConnectorStatus::Disabled | ConnectorStatus::Error => {}
            }
        }
        (connected, est_tokens, needs_setup)
    }

    /// Number of connectors waiting to be synced to the daemon once connected.
    pub fn staged_sync_count(&self) -> usize {
        self.entries
            .values()
            .filter(|entry| entry.staged_for_sync && entry.ready_for_daemon_sync())
            .count()
    }

    /// Builds a `SetDaemonConfig` patch for a single connector save or toggle.
    pub fn mcp_upsert_patch(&self, id: &str, volatile_token: Option<&str>) -> Option<Value> {
        let entry = self.entries.get(id)?;
        Some(json!({
            "mcpServers": {
                id: entry.to_daemon_mcp_server(volatile_token)
            }
        }))
    }

    /// Builds a `SetDaemonConfig` patch that removes a connector from daemon `mcpServers`.
    pub fn mcp_remove_patch(id: &str) -> Value {
        json!({
            "mcpServers": {
                id: Value::Null
            }
        })
    }

    /// Builds a single batched `SetDaemonConfig` patch for all connectors currently staged for sync,
    /// and clears their `staged_for_sync` flags.
    pub fn take_staged_sync_patch(&mut self, volatile_tokens: &mut BTreeMap<String, String>) -> Option<Value> {
        let mut servers = Map::new();
        for entry in self.entries.values_mut() {
            if entry.staged_for_sync && entry.ready_for_daemon_sync() {
                let token = volatile_tokens.remove(&entry.id);
                servers.insert(
                    entry.id.clone(),
                    entry.to_daemon_mcp_server(token.as_deref()),
                );
                entry.staged_for_sync = false;
            }
        }
        if servers.is_empty() {
            None
        } else {
            Some(json!({ "mcpServers": Value::Object(servers) }))
        }
    }

    /// Marks any locally staged connector as synced when confirmed in daemon `mcpServers`.
    pub fn reconcile_from_daemon(&mut self, daemon_servers: &BTreeMap<String, Value>) {
        for (id, entry) in &mut self.entries {
            let matched = daemon_servers.contains_key(id)
                || daemon_servers.iter().any(|(key, val)| {
                    match_daemon_server_to_preset(key, val).is_some_and(|desc| desc.id == id)
                });
            if matched && entry.staged_for_sync {
                entry.staged_for_sync = false;
            }
        }
    }

    /// Stages onboarding connector selections without disturbing already-configured connectors.
    pub fn apply_onboarding_selection(&mut self, selected_ids: &[String]) {
        for id in selected_ids {
            if self.entries.contains_key(id) {
                continue;
            }
            if let Some(desc) = find_builtin(id) {
                self.entries.insert(desc.id.to_owned(), ConnectorEntry::staged_builtin(desc));
            }
        }
    }
}

/// Formats an estimated context token count compactly (for example `~1.4k` or `~850`).
pub fn format_token_estimate(tokens: u32) -> String {
    if tokens >= 1000 {
        format!("~{:.1}k", tokens as f32 / 1000.0)
    } else {
        format!("~{tokens}")
    }
}

/// Standard local OAuth callback URI shown in the Connect dialog for OAuth connectors.
pub fn oauth_callback_url(connector_id: &str) -> String {
    format!("http://127.0.0.1:6767/oauth/connectors/{connector_id}/callback")
}

/// Converts a custom connector display name into a safe, stable slug ID.
pub fn slugify_connector_id(name: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !slug.is_empty() && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

/// Validates an environment variable name (ASCII letters, digits, underscores).
pub fn validate_env_var(name: &str) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let mut chars = trimmed.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    let rest_ok = chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if first_ok && rest_ok {
        Ok(())
    } else {
        Err("Env var name must start with a letter or underscore and use only A-Z, 0-9, or _.".to_owned())
    }
}

/// Validates a remote MCP endpoint URL.
pub fn validate_remote_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter a remote MCP URL (for example https://mcp.example.com/mcp).".to_owned());
    }
    let is_https = trimmed.starts_with("https://");
    let is_local_http = trimmed.starts_with("http://localhost")
        || trimmed.starts_with("http://127.0.0.1")
        || trimmed.starts_with("http://[::1]");
    if !is_https && !is_local_http {
        return Err("Remote MCP URL must use https:// (or http://localhost for local servers).".to_owned());
    }
    let after_scheme = trimmed.split_once("://").map_or("", |(_, rest)| rest);
    if after_scheme.is_empty() || after_scheme.starts_with('/') || after_scheme.contains(char::is_whitespace) {
        return Err("Enter a valid URL with a hostname and no spaces.".to_owned());
    }
    Ok(trimmed.to_owned())
}

/// Parses command arguments from a whitespace-separated input line, respecting simple quotes.
pub fn parse_command_args(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for ch in raw.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => current.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            None => current.push(ch),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

/// Validates a custom connector form submission and builds a [`ConnectorEntry`].
pub struct CustomConnectorDraft {
    pub name: String,
    pub summary: String,
    pub category: ConnectorCategory,
    pub transport: CustomTransport,
    pub endpoint_or_command: String,
    pub args_text: String,
    pub env_var: String,
    pub startup_mode: StartupMode,
    pub access_mode: AccessMode,
}

impl Default for CustomConnectorDraft {
    fn default() -> Self {
        Self {
            name: String::new(),
            summary: String::new(),
            category: ConnectorCategory::Engineering,
            transport: CustomTransport::RemoteMcpUrl,
            endpoint_or_command: String::new(),
            args_text: String::new(),
            env_var: String::new(),
            startup_mode: StartupMode::LazyOnDemand,
            access_mode: AccessMode::ReadOnly,
        }
    }
}

pub fn validate_custom_connector(
    draft: &CustomConnectorDraft,
    existing: &ConnectorsConfig,
    has_volatile_token: bool,
) -> Result<ConnectorEntry, String> {
    let name = draft.name.trim();
    if name.is_empty() {
        return Err("Enter a name for this connector.".to_owned());
    }
    let id = slugify_connector_id(name);
    if id.is_empty() {
        return Err("Connector name must contain at least one letter or digit.".to_owned());
    }
    if find_builtin(&id).is_some() || existing.entries.contains_key(&id) {
        return Err(format!("A connector with ID '{id}' already exists. Choose a different name."));
    }
    let env_var = draft.env_var.trim();
    validate_env_var(env_var)?;

    let (endpoint_or_command, args) = match draft.transport {
        CustomTransport::RemoteMcpUrl => {
            let url = validate_remote_url(&draft.endpoint_or_command)?;
            (url, Vec::new())
        }
        CustomTransport::LocalStdio => {
            let cmd = draft.endpoint_or_command.trim();
            if cmd.is_empty() {
                return Err("Enter a local command to launch this MCP server.".to_owned());
            }
            if cmd.contains('\n') || cmd.contains('\r') {
                return Err("Command must be a single line.".to_owned());
            }
            (cmd.to_owned(), parse_command_args(&draft.args_text))
        }
    };

    let secret_ref = if has_volatile_token {
        Some(SecretRef::daemon_secret(&id))
    } else if !env_var.is_empty() {
        Some(SecretRef::env_var(env_var))
    } else {
        None
    };

    Ok(ConnectorEntry {
        id,
        enabled: true,
        custom: Some(CustomConnectorSpec {
            name: name.to_owned(),
            summary: draft.summary.trim().to_owned(),
            category: draft.category,
            transport: draft.transport,
            endpoint_or_command,
            args,
            estimated_context_tokens: 900,
        }),
        endpoint_override: None,
        args_override: None,
        env_var: env_var.to_owned(),
        secret_ref,
        auth_state: AuthState::Configured,
        access_mode: draft.access_mode,
        startup_mode: draft.startup_mode,
        workspace_scope: WorkspaceScope::AllWorkspaces,
        staged_for_sync: true,
        last_error: None,
    })
}

/// Validates a connector's active configuration prior to saving or testing.
pub fn validate_connection_draft(
    auth_kind: AuthKind,
    endpoint_or_command: &str,
    env_var: &str,
    has_token_or_saved: bool,
) -> Result<(), String> {
    validate_env_var(env_var)?;
    match auth_kind {
        AuthKind::OAuth | AuthKind::ApiToken | AuthKind::RemoteMcpUrl => {
            validate_remote_url(endpoint_or_command)?;
        }
        AuthKind::LocalStdio => {
            if endpoint_or_command.trim().is_empty() {
                return Err("Enter a command for this local stdio connector.".to_owned());
            }
        }
    }
    if matches!(auth_kind, AuthKind::OAuth | AuthKind::ApiToken)
        && !has_token_or_saved
        && env_var.trim().is_empty()
    {
        return Err("Provide an environment variable reference or paste a masked token.".to_owned());
    }
    Ok(())
}

/// Returns true if `value` resembles a raw credential rather than a safe [`SecretRef`].
pub fn looks_like_raw_secret(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return false;
    }
    if crate::secret_mask::mask(trimmed).is_some() {
        return true;
    }
    const EXTRA_PREFIXES: &[&str] = &[
        "ntn_", "secret_", "lin_api_", "sntrys_", "sl.", "ya29.", "ATATT", "Bearer ",
    ];
    EXTRA_PREFIXES.iter().any(|prefix| trimmed.starts_with(prefix))
}

/// Sanitizes error or status text so raw credentials never appear in UI notices or logs.
pub fn sanitize_text(text: &str) -> String {
    let masked = crate::secret_mask::mask(text).unwrap_or_else(|| text.to_owned());
    let mut out = String::with_capacity(masked.len());
    for word in masked.split_inclusive(char::is_whitespace) {
        let trimmed = word.trim_end();
        let trailing = &word[trimmed.len()..];
        let clean_token = trimmed.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';'));
        if looks_like_raw_secret(clean_token)
            && !clean_token.starts_with("env:")
            && !clean_token.starts_with("daemon:")
            && !clean_token.starts_with("keychain:")
        {
            out.push_str("••••••••");
            out.push_str(trailing);
        } else {
            out.push_str(word);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_covers_all_required_categories_and_connectors() {
        for required_id in [
            "gmail",
            "google-calendar",
            "outlook",
            "dropbox",
            "google-drive",
            "notion",
            "obsidian",
            "confluence",
            "github",
            "linear",
            "jira",
            "sentry",
            "postgres-sqlite",
            "slack",
            "discord",
        ] {
            let desc = find_builtin(required_id).unwrap_or_else(|| panic!("missing {required_id}"));
            assert!(!desc.name.is_empty());
            assert!(!desc.summary.is_empty());
            assert!(desc.estimated_context_tokens > 0);
            assert!(desc.docs_url.starts_with("https://"));
        }
        for category in ConnectorCategory::ALL {
            assert!(
                CATALOG.iter().any(|c| c.category == category),
                "no connector in {category:?}"
            );
        }
        let featured: Vec<&str> = onboarding_presets().into_iter().map(|c| c.id).collect();
        for id in ["gmail", "dropbox", "google-calendar", "google-drive", "github", "slack", "notion", "linear"] {
            assert!(featured.contains(&id), "missing onboarding preset {id}");
        }
    }

    #[test]
    fn default_posture_is_lazy_on_demand_and_read_only() {
        let entry = ConnectorEntry::staged_builtin(find_builtin("github").unwrap());
        assert_eq!(entry.startup_mode, StartupMode::LazyOnDemand);
        assert_eq!(entry.access_mode, AccessMode::ReadOnly);
        assert_eq!(entry.auth_state, AuthState::Disconnected);

        let custom = CustomConnectorDraft::default();
        assert_eq!(custom.startup_mode, StartupMode::LazyOnDemand);
        assert_eq!(custom.access_mode, AccessMode::ReadOnly);
    }

    #[test]
    fn search_and_category_filtering_work() {
        let mut cfg = ConnectorsConfig::default();
        cfg.upsert(ConnectorEntry {
            id: "github".into(),
            enabled: true,
            env_var: "GITHUB_PERSONAL_ACCESS_TOKEN".into(),
            secret_ref: Some(SecretRef::env_var("GITHUB_PERSONAL_ACCESS_TOKEN")),
            auth_state: AuthState::Configured,
            ..Default::default()
        });
        let items = cfg.resolved_list(None);

        let eng: Vec<_> = items
            .iter()
            .filter(|i| i.matches_filter(ConnectorFilter::Category(ConnectorCategory::Engineering)))
            .collect();
        assert!(eng.iter().any(|i| i.id == "github"));
        assert!(eng.iter().any(|i| i.id == "linear"));
        assert!(!eng.iter().any(|i| i.id == "gmail"));

        let connected: Vec<_> = items
            .iter()
            .filter(|i| i.matches_filter(ConnectorFilter::Connected))
            .collect();
        assert_eq!(connected.len(), 1);
        assert_eq!(connected[0].id, "github");

        let query_hits: Vec<_> = items
            .iter()
            .filter(|i| i.matches_query("calendar meetings"))
            .collect();
        assert_eq!(query_hits.len(), 1);
        assert_eq!(query_hits[0].id, "google-calendar");
    }

    #[test]
    fn persisted_config_never_stores_raw_secrets() {
        let mut cfg = ConnectorsConfig::default();
        let raw_token = "ghp_012345678901234567890123456789012345";
        cfg.upsert(ConnectorEntry {
            id: "github".into(),
            enabled: true,
            env_var: raw_token.to_owned(),
            secret_ref: Some(SecretRef::env_var(raw_token)),
            auth_state: AuthState::Configured,
            last_error: Some(format!("Auth failed for {raw_token}")),
            ..Default::default()
        });

        let serialized = serde_json::to_string(&cfg).unwrap();
        assert!(!serialized.contains(raw_token), "raw token leaked: {serialized}");
        assert!(serialized.contains("connector.github"));
        let entry = cfg.get("github").unwrap();
        assert!(!entry.last_error.as_deref().unwrap().contains(raw_token));
        assert!(entry.env_var.is_empty());
    }

    #[test]
    fn mcp_server_patch_emits_standard_mcp_plus_additive_hexu_connector_metadata() {
        let mut cfg = ConnectorsConfig::default();
        cfg.upsert(ConnectorEntry {
            id: "github".into(),
            enabled: true,
            env_var: "GITHUB_PERSONAL_ACCESS_TOKEN".into(),
            secret_ref: Some(SecretRef::env_var("GITHUB_PERSONAL_ACCESS_TOKEN")),
            auth_state: AuthState::Configured,
            access_mode: AccessMode::ReadOnly,
            startup_mode: StartupMode::LazyOnDemand,
            workspace_scope: WorkspaceScope::Workspace {
                workspace_id: "ws-1".into(),
                workspace_name: "Core".into(),
            },
            ..Default::default()
        });
        let patch = cfg.mcp_upsert_patch("github", None).unwrap();
        let srv = &patch["mcpServers"]["github"];
        assert_eq!(srv["type"], "http");
        assert_eq!(srv["url"], "https://mcp.github.com/mcp");
        assert_eq!(srv["enabled"], true);
        assert_eq!(srv["headers"]["Authorization"], "Bearer ${GITHUB_PERSONAL_ACCESS_TOKEN}");
        assert_eq!(srv["hexuConnector"]["presetId"], "github");
        assert_eq!(srv["hexuConnector"]["category"], "engineering");
        assert_eq!(srv["hexuConnector"]["accessMode"], "readOnly");
        assert_eq!(srv["hexuConnector"]["startupMode"], "lazyOnDemand");
        assert_eq!(srv["hexuConnector"]["workspaceId"], "ws-1");

        let remove = ConnectorsConfig::mcp_remove_patch("github");
        assert!(remove["mcpServers"]["github"].is_null());
    }

    #[test]
    fn stock_paseo_daemon_mcp_servers_match_back_to_catalog_presets() {
        let mut daemon_servers = BTreeMap::new();
        daemon_servers.insert(
            "my-gh-mcp".to_owned(),
            json!({
                "type": "http",
                "url": "https://mcp.github.com/mcp",
                "enabled": true
            }),
        );
        daemon_servers.insert(
            "notion-prod".to_owned(),
            json!({
                "type": "http",
                "url": "https://mcp.notion.com/mcp",
                "enabled": true,
                "hexuConnector": {
                    "presetId": "notion",
                    "contextFootprint": { "tokens": 1820 },
                    "authState": "configured"
                }
            }),
        );

        let cfg = ConnectorsConfig::default();
        let list = cfg.resolved_list(Some(&daemon_servers));

        let gh = list.iter().find(|c| c.id == "github").unwrap();
        assert_eq!(gh.status, ConnectorStatus::Connected);
        assert!(gh.matched_from_daemon);
        assert!(!gh.footprint.measured_by_daemon);

        let notion = list.iter().find(|c| c.id == "notion").unwrap();
        assert_eq!(notion.status, ConnectorStatus::Connected);
        assert_eq!(notion.footprint.tokens, 1820);
        assert!(notion.footprint.measured_by_daemon);
    }

    #[test]
    fn custom_connector_validation_enforces_name_url_command_and_duplicates() {
        let mut cfg = ConnectorsConfig::default();
        let mut draft = CustomConnectorDraft::default();
        assert!(validate_custom_connector(&draft, &cfg, false).is_err());

        draft.name = "GitHub".into();
        draft.endpoint_or_command = "https://mcp.example.com".into();
        assert!(validate_custom_connector(&draft, &cfg, false).is_err(), "cannot collide with builtin");

        draft.name = "Acme Internal".into();
        draft.endpoint_or_command = "http://evil.example.com/mcp".into();
        assert!(validate_custom_connector(&draft, &cfg, false).is_err(), "reject insecure non-local http");

        draft.endpoint_or_command = "https://mcp.acme.internal/sse".into();
        draft.env_var = "bad var".into();
        assert!(validate_custom_connector(&draft, &cfg, false).is_err());

        draft.env_var = "ACME_MCP_TOKEN".into();
        let entry = validate_custom_connector(&draft, &cfg, false).unwrap();
        assert_eq!(entry.id, "acme-internal");
        assert_eq!(entry.secret_ref, Some(SecretRef::env_var("ACME_MCP_TOKEN")));
        assert_eq!(entry.access_mode, AccessMode::ReadOnly);
        assert_eq!(entry.startup_mode, StartupMode::LazyOnDemand);
        cfg.upsert(entry);

        // Duplicate custom connector ID is rejected.
        assert!(validate_custom_connector(&draft, &cfg, false).is_err());

        // Local stdio custom connector parses args cleanly.
        let stdio = CustomConnectorDraft {
            name: "Local Docs".into(),
            summary: "Reads local markdown".into(),
            category: ConnectorCategory::Knowledge,
            transport: CustomTransport::LocalStdio,
            endpoint_or_command: "npx".into(),
            args_text: "-y my-mcp-server \"/path with space\"".into(),
            env_var: String::new(),
            startup_mode: StartupMode::LazyOnDemand,
            access_mode: AccessMode::ReadOnly,
        };
        let entry = validate_custom_connector(&stdio, &cfg, false).unwrap();
        assert_eq!(entry.id, "local-docs");
        assert_eq!(entry.effective_args(), vec!["-y", "my-mcp-server", "/path with space"]);
    }

    #[test]
    fn onboarding_selection_stages_without_overwriting_configured() {
        let mut cfg = ConnectorsConfig::default();
        cfg.upsert(ConnectorEntry {
            id: "github".into(),
            enabled: true,
            env_var: "GITHUB_PERSONAL_ACCESS_TOKEN".into(),
            secret_ref: Some(SecretRef::env_var("GITHUB_PERSONAL_ACCESS_TOKEN")),
            auth_state: AuthState::Configured,
            staged_for_sync: false,
            ..Default::default()
        });
        cfg.apply_onboarding_selection(&["github".into(), "notion".into(), "gmail".into()]);
        assert_eq!(cfg.get("github").unwrap().auth_state, AuthState::Configured);
        assert!(!cfg.get("github").unwrap().staged_for_sync);

        let notion = cfg.get("notion").unwrap();
        assert!(notion.enabled);
        assert_eq!(notion.auth_state, AuthState::Disconnected);
        assert_eq!(notion.access_mode, AccessMode::ReadOnly);
        assert_eq!(notion.startup_mode, StartupMode::LazyOnDemand);
        assert_eq!(notion.status(None), ConnectorStatus::NeedsSetup);
    }

    #[test]
    fn sanitize_text_masks_known_secret_prefixes() {
        let raw = "Error: invalid key ntn_1234567890abcdef and xoxb-1111111111-2222222222-3333333333";
        let clean = sanitize_text(raw);
        assert!(!clean.contains("ntn_1234567890abcdef"));
        assert!(!clean.contains("xoxb-1111111111-2222222222-3333333333"));
    }

    #[test]
    fn headless_snapshot_reads_daemon_and_config_state_with_strict_redaction() {
        let mut cfg = ConnectorsConfig::default();
        let raw_secret = "ghp_999999999988888888887777777777666666";
        cfg.upsert(ConnectorEntry {
            id: "github".into(),
            enabled: true,
            env_var: "GITHUB_PERSONAL_ACCESS_TOKEN".into(),
            secret_ref: Some(SecretRef::env_var("GITHUB_PERSONAL_ACCESS_TOKEN")),
            auth_state: AuthState::Configured,
            ..Default::default()
        });
        let mut daemon_servers = BTreeMap::new();
        daemon_servers.insert(
            "github".into(),
            json!({
                "type": "http",
                "url": "https://mcp.github.com/mcp",
                "enabled": true,
                "headers": { "Authorization": format!("Bearer {raw_secret}") },
                "hexuConnector": {
                    "presetId": "github",
                    "authState": "configured",
                    "contextFootprint": { "tokens": 2150 }
                }
            }),
        );
        daemon_servers.insert(
            "stock-slack".into(),
            json!({
                "type": "http",
                "url": "https://mcp.slack.com/mcp",
                "enabled": true
            }),
        );

        let snap = cfg.headless_snapshot(Some(&daemon_servers));
        assert_eq!(snap.connected_count, 2);
        assert_eq!(snap.estimated_context_tokens, 2150 + 1500);
        let serialized = serde_json::to_string(&snap).unwrap();
        assert!(!serialized.contains(raw_secret), "raw daemon secret must never appear in headless snapshot");
        let gh = snap.connectors.iter().find(|c| c.id == "github").unwrap();
        assert_eq!(gh.auth_state, AuthState::Configured);
        assert_eq!(gh.status, ConnectorStatus::Connected);
        assert_eq!(gh.secret_ref, Some(SecretRef::env_var("GITHUB_PERSONAL_ACCESS_TOKEN")));
        let slack = snap.connectors.iter().find(|c| c.id == "slack").unwrap();
        assert!(slack.matched_from_daemon);
        assert_eq!(slack.status, ConnectorStatus::Connected);
    }
}
