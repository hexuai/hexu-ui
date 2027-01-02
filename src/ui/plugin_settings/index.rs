use super::*;
use crate::plugins::{
    Listing, Metadata,
    inspection::{Local, Revision},
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) enum Filter {
    #[default]
    All,
    Installed,
    Updates,
    Discover,
    Builtin,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Sort {
    #[default]
    Default,
    ContextSize,
}

#[derive(Clone, Copy)]
pub(super) enum Item {
    Installed(usize),
    Builtin(&'static BuiltinUi),
    Discover(usize),
}

pub(super) struct Row {
    pub item: Item,
    pub listing: Option<usize>,
    pub catalog: Option<usize>,
    pub source: String,
    pub version: String,
    pub update: bool,
}

impl Row {
    pub fn entry<'a>(&self, view: PluginsView<'a>) -> Entry<'a> {
        match self.item {
            Item::Installed(i) => {
                let mut entry = Entry::installed(&view.plugins[i]);
                entry.has_code = view.gallery.files.entries.get(entry.id).is_some_and(|local| local.code);
                entry
            }
            Item::Builtin(ui) => Entry::standalone(ui),
            Item::Discover(i) => {
                let listing = &view.gallery.listings.as_ref().unwrap()[i];
                Entry {
                    id: &listing.id,
                    title: &listing.name,
                    builtin: None,
                    plugin: None,
                    has_code: false,
                }
            }
        }
    }

    pub fn context_stats<'a>(&self, view: PluginsView<'a>) -> Option<&'a ContextStats> {
        match self.item {
            Item::Installed(i) => {
                let plugin = &view.plugins[i];
                plugin.context_stats.as_ref().or_else(|| {
                    let catalog = view.catalog.get(self.catalog?)?;
                    plugin.enabled.then_some(catalog.context_stats.as_ref()).flatten()
                })
            }
            _ => None,
        }
    }

    pub fn listing<'a>(&self, view: PluginsView<'a>) -> Option<&'a Listing> {
        view.gallery.listings.as_ref()?.get(self.listing?)
    }
}

#[derive(Default)]
pub(super) struct ContextSummary {
    pub tokens: u64,
    pub bytes: u64,
    pub prompt: u64,
    pub schemas: u64,
    pub known: usize,
    pub static_only: usize,
}

impl ContextSummary {
    fn add(&mut self, stats: &ContextStats) {
        self.tokens += stats.total_tokens;
        self.bytes += stats.total_bytes;
        self.prompt += stats.system_prompt_tokens;
        self.schemas += stats.tool_schema_tokens;
        self.known += 1;
        self.static_only += usize::from(stats.measured_agents == 0);
    }
}

pub(super) struct Index {
    pub context: ContextSummary,
    pub sort: Sort,
    pub revision: Revision,
    pub filter: Filter,
    pub query: String,
    pub installed: usize,
    pub enabled: usize,
    pub updates: usize,
    pub actionable: usize,
    pub with_code: usize,
    pub rows: Vec<Row>,
    pub positions: HashMap<String, usize>,
}

fn registry<'a>(plugin: &'a PluginListItem, local: Option<&'a Local>) -> Option<&'a str> {
    let identity = plugin
        .installation
        .as_ref()
        .map(|i| &i.identity)
        .or_else(|| local?.source.as_ref())?;
    Some(&identity.registry.as_ref()?.id)
}

fn provenance(plugin: &PluginListItem, local: Option<&Local>) -> String {
    let identity = plugin
        .installation
        .as_ref()
        .map(|i| &i.identity)
        .or_else(|| local?.source.as_ref());
    if let Some(id) = registry(plugin, local) {
        return format!("Registry · {id}");
    }
    if let Some(remote) = identity.and_then(|i| i.remote.as_ref()).or(plugin.remote.as_ref()) {
        let clean = remote
            .split(['?', '#'])
            .next()
            .unwrap_or_default()
            .trim_end_matches('/')
            .trim_end_matches(".git");
        let name = clean.rsplit(['/', ':']).take(2).collect::<Vec<_>>();
        return match name.as_slice() {
            [repo, owner] if !owner.contains('@') => format!("Git: {owner}/{repo}"),
            _ => "Git".into(),
        };
    }
    if identity.is_some_and(|i| i.kind == "npm") || plugin.npm.is_object() {
        let name = identity
            .and_then(|i| i.package_name.as_deref())
            .or(plugin.npm["packageName"].as_str());
        return name.map_or("npm".into(), |name| format!("npm: {name}"));
    }
    if plugin.source.as_deref() == Some("git") || identity.is_some_and(|i| i.kind == "git") {
        return "Git".into();
    }
    if local.is_some_and(|local| local.bundled) || plugin.source.as_deref() == Some("bundled") {
        return "Bundled with hexu".into();
    }
    if plugin.source.as_deref() == Some("builtin") {
        return "Built-in".into();
    }
    let path = identity.and_then(|i| i.path.as_deref()).unwrap_or(&plugin.path);
    if path.is_empty() {
        return "Source unknown".into();
    }
    format!("Local directory: {path}")
}

fn revision(value: &str) -> String {
    if value.len() >= 40 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
        value[..8].to_owned()
    } else if semver(value).is_some() {
        format!("v{}", value.trim_start_matches('v'))
    } else {
        value.to_owned()
    }
}

fn semver(version: &str) -> Option<semver::Version> {
    semver::Version::parse(version.strip_prefix('v').unwrap_or(version)).ok()
}

fn versions(
    plugin: &PluginListItem,
    local: Option<&Local>,
    preview: Option<&Value>,
    listing: Option<&Listing>,
    catalog: Option<&Metadata>,
    source: &str,
) -> (String, bool) {
    let current = plugin.revision(local);
    let label = |state: &str| {
        (
            current.map_or_else(|| state.to_owned(), |v| format!("{} · {state}", revision(v))),
            false,
        )
    };
    let update = |from: &str, to: &str| {
        (
            format!("Update available ({} → {})", revision(from), revision(to)),
            true,
        )
    };
    if let Some(item) = preview {
        let expected = item["proposal"]["expected"]["revision"]
            .as_str()
            .or(item["current"]["currentRevision"].as_str());
        if expected.is_none() || current.is_none() || expected == current {
            match item["outcome"].as_str() {
                Some("update") => {
                    let target = &item["target"];
                    if let (Some(from), Some(to)) = (
                        expected.or(current),
                        target["version"].as_str().or(target["commit"].as_str()),
                    ) {
                        return update(from, to);
                    }
                }
                Some("installed-newer") => return label("Newer than registry"),
                Some("current") => return label("Up to date"),
                Some("error") => return label("Update check failed"),
                _ => (),
            }
        }
    }
    let available = plugin
        .metadata
        .available_version
        .as_deref()
        .or_else(|| catalog?.available_version.as_deref())
        .or_else(|| catalog?.version.as_deref())
        .or_else(|| listing?.artifact["version"].as_str())
        .or_else(|| listing?.artifact["tag"].as_str())
        .or_else(|| listing?.metadata.version.as_deref());
    if let (Some(from), Some(to)) = (current, available)
        && let (Some(a), Some(b)) = (semver(from), semver(to))
    {
        return match a.cmp_precedence(&b) {
            std::cmp::Ordering::Less => update(from, to),
            std::cmp::Ordering::Equal => label("Up to date"),
            std::cmp::Ordering::Greater => label("Newer than catalog"),
        };
    }
    if source.starts_with("Local directory") {
        return label("Local checkout");
    }
    if source.starts_with("Bundled") {
        return label("Updates with hexu");
    }
    (current.map(revision).unwrap_or_default(), false)
}

impl Index {
    pub fn build(view: PluginsView<'_>, filter: Filter, query: &str, sort: Sort) -> Self {
        let gallery = view.gallery;
        let listings = gallery.listings.as_deref().unwrap_or_default();
        let by_id: HashMap<_, _> = listings.iter().enumerate().map(|(i, l)| (l.id.as_str(), i)).collect();
        let catalog: HashMap<_, _> = view
            .catalog
            .iter()
            .enumerate()
            .map(|(i, c)| (c.id.as_str(), i))
            .collect();
        let mut installed = HashSet::new();
        let mut registered = HashSet::new();
        let mut index = Self {
            revision: gallery.revision,
            context: ContextSummary::default(),
            sort,
            filter,
            query: query.to_owned(),
            installed: view.plugins.len(),
            enabled: 0,
            updates: 0,
            actionable: 0,
            with_code: 0,
            rows: Vec::new(),
            positions: HashMap::new(),
        };
        let query = query.trim().to_lowercase();
        let matches = |entry: &Entry<'_>, source: &str| {
            query.is_empty()
                || entry.matches(&query)
                || source.to_lowercase().contains(&query)
                || entry
                    .plugin
                    .and_then(|p| p.description.as_ref())
                    .is_some_and(|s| s.to_lowercase().contains(&query))
                || entry
                    .builtin
                    .is_some_and(|ui| ui.summary.to_lowercase().contains(&query))
        };
        for (i, plugin) in view.plugins.iter().enumerate() {
            let entry = Entry::installed(plugin);
            let local = gallery.files.entries.get(entry.id);
            let first = installed.insert(entry.id);
            index.enabled += usize::from(plugin.enabled);
            index.with_code += usize::from(plugin.enabled && local.is_some_and(|l| l.code));
            let listing = registry(plugin, local).and_then(|id| by_id.get(id)).copied();
            if let Some(i) = listing {
                registered.insert(i);
            }
            let catalog = catalog.get(entry.id).copied();
            if first && plugin.enabled
                && let Some(stats) = plugin.context_stats.as_ref()
                    .or_else(|| view.catalog.get(catalog?).and_then(|entry| entry.context_stats.as_ref()))
            {
                index.context.add(stats);
            }
            let source = provenance(plugin, local);
            let (version, update) = versions(
                plugin,
                local,
                gallery.previews.get(entry.id),
                listing.map(|i| &listings[i]),
                catalog.map(|i| &view.catalog[i].metadata),
                &source,
            );
            index.updates += usize::from(update);
            index.actionable += usize::from(first && update && gallery.proposal(plugin).is_some());
            if match filter {
                Filter::All | Filter::Installed => true,
                Filter::Builtin => {
                    entry.builtin.is_some() || entry.id == crate::cua::PLUGIN || source == "Built-in"
                }
                Filter::Updates => update,
                Filter::Discover => listing.is_some(),
            } && (matches(&entry, &source) || listing.is_some_and(|i| listings[i].matches(&query)))
            {
                index.rows.push(Row {
                    item: Item::Installed(i),
                    listing,
                    catalog,
                    source,
                    version,
                    update,
                });
            }
        }
        index.rows.sort_by_cached_key(|row| {
            let entry = row.entry(view);
            let bytes = match sort {
                Sort::Default => None,
                Sort::ContextSize => row.context_stats(view).map(|stats| stats.total_bytes),
            };
            (
                std::cmp::Reverse(bytes),
                entry.plugin.and_then(failure).is_none(),
                !row.update,
                entry.title.to_lowercase(),
            )
        });
        if matches!(filter, Filter::All | Filter::Builtin) {
            for ui in BUILTIN_UIS {
                if ui.standalone
                    && (cfg!(hexu_ui_ghostty) || ui.id != "quick-terminal")
                    && !installed.contains(ui.id)
                    && !crate::plugins::legacy_plugin_id(ui.id)
                        .is_some_and(|legacy| installed.contains(legacy))
                    && matches(&Entry::standalone(ui), "Built-in")
                {
                    index.rows.push(Row {
                        item: Item::Builtin(ui),
                        source: "Built-in".into(),
                        listing: None,
                        catalog: None,
                        version: String::new(),
                        update: false,
                    });
                }
            }
        }
        if matches!(filter, Filter::All | Filter::Discover) {
            for (i, listing) in listings.iter().enumerate() {
                if !registered.contains(&i) && listing.matches(&query) {
                    index.rows.push(Row {
                        item: Item::Discover(i),
                        listing: Some(i),
                        catalog: None,
                        source: format!("Registry · {}", listing.id),
                        version: String::new(),
                        update: false,
                    });
                }
            }
        }
        index.positions = index
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.entry(view).id.to_owned(), i))
            .collect();
        index
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn plugin(value: Value) -> PluginListItem {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn source_prefers_managed_identity_over_install_path_and_marker() {
        let local = Local {
            bundled: true,
            ..Default::default()
        };
        let directory = plugin(
            json!({"path":"/plugins/demo","installation":{"identity":{"kind":"directory","path":"/plugins/demo"}}}),
        );
        assert_eq!(provenance(&directory, None), "Local directory: /plugins/demo");
        assert_eq!(provenance(&directory, Some(&local)), "Bundled with hexu");
        for remote in [
            "git@github.com:owner/repo.git",
            "https://user:token@host/owner/repo.git?token=secret",
        ] {
            let git = plugin(json!({"remote":remote,"path":"/plugins/demo"}));
            assert_eq!(provenance(&git, Some(&local)), "Git: owner/repo");
        }
        let registered = plugin(
            json!({"installation":{"identity":{"kind":"git","registry":{"id":"studio/tool"},"remote":"git@host:a/b"}}}),
        );
        assert_eq!(provenance(&registered, Some(&local)), "Registry · studio/tool");
        assert_eq!(provenance(&plugin(json!({})), None), "Source unknown");
    }

    #[test]
    fn version_comparison_obeys_semver_and_never_orders_hashes() {
        for (from, to, update) in [
            ("1.9.9", "v1.10.0", true),
            ("1.0.0-rc.2", "1.0.0-rc.10", true),
            ("1.0.0", "1.0.0-rc.1", false),
            ("1.0.0+build", "1.0.0", false),
            ("2.0.0", "1.9.9", false),
            ("aa123", "bb456", false),
            ("", "3.0.0", false),
        ] {
            let plugin = plugin(json!({"version":from}));
            let catalog = Metadata {
                version: Some(to.into()),
                ..Default::default()
            };
            let (label, available) = versions(&plugin, None, None, None, Some(&catalog), "Registry");
            assert_eq!(available, update, "{label}");
            if update {
                assert!(label.starts_with("Update available (v"));
            }
        }
        let item = plugin(json!({"version":"2.0.0"}));
        assert_eq!(
            versions(&item, None, None, None, None, "Local directory: test").0,
            "v2.0.0 · Local checkout"
        );
    }

    #[test]
    fn git_preview_requires_current_revision_and_updates_the_badge() {
        let hash = "a".repeat(40);
        let plugin = plugin(json!({"commit":hash}));
        let mut preview =
            json!({"outcome":"update","current":{"currentRevision":hash},"target":{"commit":"b".repeat(40)}});
        assert_eq!(
            versions(&plugin, None, Some(&preview), None, None, "Git").0,
            "Update available (aaaaaaaa → bbbbbbbb)"
        );
        preview["current"]["currentRevision"] = json!("other");
        assert!(!versions(&plugin, None, Some(&preview), None, None, "Git").1);
    }

    #[test]
    fn filters_merge_registry_identity_and_search_author_capability_and_source() {
        let plugins = [
            plugin(json!({"id":"demo","name":"Custom","version":"1.0.0","enabled":true,
                "installation":{"identity":{"registry":{"id":"a/tool"}}}})),
            plugin(json!({"id":"paseo-alias","path":"/work/checkout"})),
        ];
        let mut gallery = crate::plugins::Gallery::default();
        gallery.listings = Some(
            serde_json::from_value(json!([
                {"id":"a/tool","name":"Tool","artifact":{"version":"1.2.0"},"author":{"name":"Pat"}},
                {"id":"b/tool","name":"Other","categories":["build"]}
            ]))
            .unwrap(),
        );
        let logs = HashMap::new();
        let view = PluginsView {
            connected: true,
            manager_install: None, repo_host: None, workspace_folder: None,
            gallery: &gallery,
            features: Default::default(),
            plugins: &plugins,
            catalog: &[],
            logs: &logs,
            aot: &Default::default(), storage: None,
        };
        let build = |filter, query| Index::build(view, filter, query, Sort::Default);
        let all = build(Filter::All, "");
        assert_eq!((all.installed, all.enabled, all.updates), (2, 1, 1));
        assert!(!all.positions.contains_key("a/tool"));
        assert!(all.positions.contains_key("b/tool"));
        assert_eq!(build(Filter::Installed, "").rows.len(), 2);
        assert_eq!(build(Filter::Installed, " CHECKOUT ").rows.len(), 1);
        assert_eq!(build(Filter::Discover, "").rows.len(), 2);
        assert_eq!(build(Filter::Discover, "BUILD").rows.len(), 1);
        assert_eq!(build(Filter::Updates, "Pat").rows.len(), 1);
        assert_eq!(build(Filter::Builtin, "slash commands").rows.len(), 1);
        assert!(build(Filter::Builtin, "Custom").rows.is_empty());
        let mut browse = Browse::default();
        let first = browse.index(view);
        assert!(std::sync::Arc::ptr_eq(&first, &browse.index(view)));
        browse.query = "b/tool".into();
        assert_eq!(browse.index(view).rows.len(), 1);
        browse.filter = Filter::Updates;
        assert!(browse.index(view).rows.is_empty());
        let old = browse.index(view);
        let other = crate::plugins::Gallery::default();
        let next = browse.index(PluginsView {
            gallery: &other,
            ..view
        });
        assert!(!std::sync::Arc::ptr_eq(&old, &next));
    }
}
