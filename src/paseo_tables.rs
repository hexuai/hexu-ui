//! Where the daemon's database keeps agents and workspaces.
//!
//! Readers query the views `paseo_agents (id, record, workspace_id)`,
//! `paseo_sessions (handle, provider, previous, agent_id, record)` and
//! `paseo_workspaces (id, cwd, record)`, never the tables behind them.
//!
//! Paseo 0.23.0-tp copies the previous build's tables into its own once and leaves them behind,
//! frozen.

use rusqlite::{Connection, OptionalExtension};

#[derive(Clone, Copy)]
enum Tables {
    Current,
    Previous,
    Neither,
}

/// The names are fixed: they are spliced into SQL.
fn choose(
    db: &Connection,
    current: &'static str,
    meta: &'static str,
    previous: &'static str,
    state: &'static str,
) -> rusqlite::Result<Tables> {
    let has_table = |name: &str| {
        has_row(
            db,
            &format!("SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = '{name}'"),
        )
    };
    if has_table(current)? {
        // The daemon imports the previous table only if that has its state row. Until the import
        // is marked as done, the previous table is the one with the records.
        let imported = has_row(
            db,
            &format!("SELECT 1 FROM {meta} WHERE key = 'previous_fork_import_v1'"),
        )?;
        if imported || !(has_table(state)? && has_row(db, &format!("SELECT 1 FROM {state}"))?) {
            return Ok(Tables::Current);
        }
    }
    Ok(if has_table(previous)? {
        Tables::Previous
    } else {
        Tables::Neither
    })
}

fn has_row(db: &Connection, query: &str) -> rusqlite::Result<bool> {
    Ok(db.query_row(query, [], |_| Ok(())).optional()?.is_some())
}

/// Makes the views for this connection. Agents and workspaces are chosen separately.
pub(crate) fn create_views(db: &Connection) -> rusqlite::Result<()> {
    let agents = choose(
        db,
        "agents",
        "agent_storage_meta",
        "agent_catalog_records",
        "agent_catalog_state",
    )?;
    db.execute_batch(match agents {
        Tables::Current => {
            "CREATE TEMP VIEW paseo_agents AS
                 SELECT id, record_json AS record, coalesce(workspace_id, '') AS workspace_id
                 FROM agents;
             CREATE TEMP VIEW paseo_sessions AS
                 SELECT h.session_id AS handle, h.provider, 1 - h.is_current AS previous,
                        a.id AS agent_id, a.record_json AS record
                 FROM agent_provider_sessions h JOIN agents a ON a.id = h.agent_id;"
        }
        Tables::Previous => {
            "CREATE TEMP VIEW paseo_agents AS
                 SELECT id, record, workspace_id FROM agent_catalog_records;
             CREATE TEMP VIEW paseo_sessions AS
                 SELECT h.handle, h.provider, h.previous, a.id AS agent_id, a.record
                 FROM agent_catalog_provider_handles h
                 JOIN agent_catalog_records a ON a.position = h.position;"
        }
        Tables::Neither => {
            "CREATE TEMP VIEW paseo_agents AS
                 SELECT '' AS id, '' AS record, '' AS workspace_id WHERE 0;
             CREATE TEMP VIEW paseo_sessions AS
                 SELECT '' AS handle, '' AS provider, 0 AS previous, '' AS agent_id, '' AS record
                 WHERE 0;"
        }
    })?;
    let workspaces = choose(
        db,
        "workspaces",
        "workspace_registry_meta",
        "workspace_registry_records",
        "workspace_registry_state",
    )?;
    db.execute_batch(match workspaces {
        Tables::Current => {
            "CREATE TEMP VIEW paseo_workspaces AS
                 SELECT workspace_id AS id, json_extract(record_json, '$.cwd') AS cwd,
                        record_json AS record
                 FROM workspaces;"
        }
        Tables::Previous => {
            "CREATE TEMP VIEW paseo_workspaces AS
                 SELECT id, cwd, record FROM workspace_registry_records;"
        }
        Tables::Neither => {
            "CREATE TEMP VIEW paseo_workspaces AS
                 SELECT '' AS id, '' AS cwd, '' AS record WHERE 0;"
        }
    })
}

#[cfg(test)]
pub(crate) mod fixtures {
    use std::path::PathBuf;

    use rusqlite::{Connection, params};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Layout {
        /// The tables of the previous build only.
        Old,
        /// Both, with the old ones frozen at what they held before the import.
        Upgraded,
        /// The daemon made its tables but has not finished the import.
        Pending,
        /// A home that never had the old tables.
        Fresh,
        /// Neither.
        Empty,
    }

    /// Every layout that holds the agents and workspaces.
    pub(crate) const WITH_DATA: [Layout; 4] = [
        Layout::Old,
        Layout::Upgraded,
        Layout::Pending,
        Layout::Fresh,
    ];

    /// A database in a folder of its own.
    pub(crate) struct Home {
        dir: PathBuf,
        pub(crate) file: PathBuf,
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    const OLD: &str = "
        CREATE TABLE agent_catalog_records
            (position INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, record TEXT NOT NULL,
             workspace_id TEXT NOT NULL DEFAULT '');
        CREATE TABLE agent_catalog_state (id INTEGER PRIMARY KEY);
        CREATE TABLE agent_catalog_provider_handles
            (provider TEXT, handle TEXT, position INTEGER, previous INTEGER,
             PRIMARY KEY (provider, handle, position, previous)) WITHOUT ROWID;
        CREATE INDEX agent_catalog_provider_handles_position
            ON agent_catalog_provider_handles (position);
        CREATE TABLE workspace_registry_records
            (position INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, cwd TEXT, record TEXT);
        CREATE TABLE workspace_registry_state (id INTEGER PRIMARY KEY);
        INSERT INTO agent_catalog_state VALUES (1);
        INSERT INTO workspace_registry_state VALUES (1);";

    const NEW: &str = "
        CREATE TABLE agents (id TEXT PRIMARY KEY, workspace_id TEXT, record_json TEXT NOT NULL);
        CREATE TABLE agent_provider_sessions
            (agent_id TEXT NOT NULL, provider TEXT NOT NULL, session_id TEXT NOT NULL,
             is_current INTEGER NOT NULL, is_session_id INTEGER NOT NULL,
             PRIMARY KEY (agent_id, provider, session_id, is_current));
        CREATE INDEX idx_agent_provider_sessions_lookup
            ON agent_provider_sessions (provider, session_id, is_current);
        CREATE TABLE agent_storage_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
        CREATE TABLE workspaces (workspace_id TEXT PRIMARY KEY, record_json TEXT NOT NULL);
        CREATE TABLE workspace_registry_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);";

    /// Agent, title, folder and workspace.
    type Agent = (
        &'static str,
        &'static str,
        &'static str,
        Option<&'static str>,
    );
    /// Agent, provider, handle and whether it is of an earlier session.
    type Handle = (&'static str, &'static str, &'static str, bool);

    struct Data {
        agents: [Agent; 2],
        handles: &'static [Handle],
        title: &'static str,
        folder: &'static str,
    }

    const CURRENT: Data = Data {
        agents: [
            ("a", "Task a", "/w/app", Some("w1")),
            ("b", "Task b", "/w/lib", None),
        ],
        handles: &[
            // The handle that is current for one agent and earlier for another.
            ("b", "claude", "shared-session-0001", true),
            ("a", "claude", "shared-session-0001", false),
            ("b", "codex", "previous-session-b1", true),
        ],
        title: "app",
        folder: "/w/app",
    };

    const STALE: Data = Data {
        agents: [
            ("a", "Stale a", "/stale/a", Some("w1")),
            ("b", "Stale b", "/stale/b", None),
        ],
        handles: &[("a", "claude", "stale-session-0001", false)],
        title: "stale",
        folder: "/stale/app",
    };

    fn record(provider: &str, agent: Agent) -> String {
        let (id, title, cwd, _) = agent;
        let model = format!("model-{id}");
        serde_json::json!({
            "id": id, "provider": provider, "title": title, "cwd": cwd,
            "config": { "model": model },
        })
        .to_string()
    }

    fn workspace(data: &Data) -> String {
        serde_json::json!({
            "workspaceId": "w1", "cwd": data.folder, "displayName": data.title,
            "worktreeRoot": format!("{}-tree", data.folder),
            "mainRepoRoot": format!("{}-main", data.folder),
            "branch": "feature", "archivedAt": "2026-01-01T00:00:00Z",
        })
        .to_string()
    }

    fn fill_old(db: &Connection, data: &Data) {
        db.execute_batch(OLD).unwrap();
        for (position, agent) in (1..).zip(data.agents) {
            db.execute(
                "INSERT INTO agent_catalog_records VALUES (?1, ?2, ?3, ?4)",
                params![
                    position,
                    agent.0,
                    record("claude", agent),
                    agent.3.unwrap_or_default()
                ],
            )
            .unwrap();
        }
        for &(agent, provider, handle, previous) in data.handles {
            db.execute(
                "INSERT INTO agent_catalog_provider_handles
                 SELECT ?2, ?3, position, ?4 FROM agent_catalog_records WHERE id = ?1",
                params![agent, provider, handle, previous],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO workspace_registry_records VALUES (1, 'w1', ?1, ?2)",
            params![data.folder, workspace(data)],
        )
        .unwrap();
    }

    fn fill_new(db: &Connection, data: &Data) {
        db.execute_batch(NEW).unwrap();
        for agent in data.agents {
            db.execute(
                "INSERT INTO agents VALUES (?1, ?2, ?3)",
                params![agent.0, agent.3, record("claude", agent)],
            )
            .unwrap();
        }
        for &(agent, provider, handle, previous) in data.handles {
            db.execute(
                "INSERT INTO agent_provider_sessions VALUES (?1, ?2, ?3, ?4, 1)",
                params![agent, provider, handle, !previous],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO workspaces VALUES ('w1', ?1)",
            [workspace(data)],
        )
        .unwrap();
    }

    fn mark_imported(db: &Connection) {
        db.execute_batch(
            "INSERT INTO agent_storage_meta VALUES ('previous_fork_import_v1', '{}');
             INSERT INTO workspace_registry_meta VALUES ('previous_fork_import_v1', '{}');",
        )
        .unwrap();
    }

    fn versions(db: &Connection, modules: &[(&str, i64)]) {
        for (module, version) in modules {
            db.execute(
                "INSERT INTO schema_versions VALUES (?1, ?2, ?2)",
                params![module, version],
            )
            .unwrap();
        }
    }

    pub(crate) fn home(layout: Layout) -> Home {
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("hexu-ui-tables-{}-{count}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let home = Home {
            file: dir.join("paseo.db"),
            dir,
        };
        let db = Connection::open(&home.file).unwrap();
        db.execute_batch(
            "CREATE TABLE schema_versions (module TEXT, version INTEGER, min_reader_version INTEGER);
             CREATE TABLE timeline_scopes (id INTEGER PRIMARY KEY, agent_id TEXT, subagent_id TEXT);
             CREATE TABLE timeline_rows
                 (scope_id INTEGER, seq_start INTEGER, retired_by INTEGER, item_type TEXT, row TEXT);
             INSERT INTO timeline_scopes VALUES (1, 'a', NULL), (2, 'b', NULL);",
        )
        .unwrap();
        for (scope, tokens) in [(1, 1000), (2, 2000)] {
            let row = serde_json::json!({
                "provider": "claude", "timestamp": "2026-01-02T03:04:05Z",
                "item": { "trigger": "auto", "preTokens": tokens },
            });
            db.execute(
                "INSERT INTO timeline_rows VALUES (?1, 1, NULL, 'compaction', ?2)",
                params![scope, row.to_string()],
            )
            .unwrap();
        }
        versions(&db, &[("timeline", 8)]);
        let old = [("agent_catalog", 9), ("workspace_registry", 4)];
        let new = [("agents", 1), ("workspaces", 1)];
        match layout {
            Layout::Old => {
                fill_old(&db, &CURRENT);
                versions(&db, &old);
            }
            Layout::Upgraded => {
                fill_old(&db, &STALE);
                fill_new(&db, &CURRENT);
                mark_imported(&db);
                versions(&db, &old);
                versions(&db, &new);
            }
            Layout::Pending => {
                fill_old(&db, &CURRENT);
                fill_new(&db, &STALE);
                versions(&db, &old);
                versions(&db, &new);
            }
            Layout::Fresh => {
                fill_new(&db, &CURRENT);
                versions(&db, &new);
            }
            Layout::Empty => {}
        }
        home
    }
}
