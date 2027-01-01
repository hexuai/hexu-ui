//! Protocol negotiation, frame flags, limits and opcodes.

pub const TURBOPASEO_PROTOCOL_VERSION_V1: u8 = 1;
pub const TURBOPASEO_PROTOCOL_VERSION: u8 = 3;
pub const TP_MAGIC: u8 = 0x54;
pub(super) const TP_COMP_NONE: u8 = 0x00;
pub(super) const TP_COMP_DEFLATE_RAW: u8 = 0x01;
pub(super) const TP_COMP_LZ4: u8 = 0x02;
pub(super) const TP_COMP_DEFLATE_DICT: u8 = 0x03;
pub(super) const TP_COMP_MASK: u8 = 0x03;
pub(super) const TP_FLAG_BATCH: u8 = 0x04;
pub(super) const TP_FLAG_V3: u8 = 0x08;
pub(super) const TP_FLAG_STREAM_DICT: u8 = 0x10;
pub(super) const TP_FLAG_STATELESS_INTERN: u8 = 0x20;
pub(super) const TP_FLAG_ZSTD: u8 = 0x40;
pub(super) const TP_MIN_COMPRESS_BYTES: usize = 128;
pub(super) const TP_LZ4_MAX_BYTES: usize = 65536;
pub(super) const TP3_MIN_COMPRESS_BYTES: usize = 1536;
pub(super) const TP3_STREAM_LZ4_MIN_BYTES: usize = 320;
pub(super) const TP3_STREAM_HIST_MIN_BYTES: usize = 48;
pub(super) const TP3_LZ4_MAX_BYTES: usize = 262144;
pub(super) const TP_MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;
pub(super) const MAX_ENTITY_SLOTS: usize = 65535;

/// Shared preset dictionary pre-seeded at the start of every TP3 rolling LZ4 history window.
/// Byte-for-byte identical to `TP3_STATIC_DICT_STR` in `turbopaseo.ts`.
pub(super) const TP3_STATIC_DICT: &[u8] = concat!(
    "https://github.com/pull/main/feature/origin/worktree/workspace/project/session/",
    "claude-opus-4-6claude-sonnet-4-6gpt-5.4codex-miniantigravityopencode",
    "assistant_messageuser_messagereasoningtool_callpermission_requestedpermission_resolved",
    "runningidlewaitingcompletedfailedpendingarchivedcancelledaborted",
    "MERGEABLECONFLICTINGUNKNOWNAPPROVEDCHANGES_REQUESTEDSUCCESSFAILURE",
    "Default permissionsPlan modeFull accesscontextWindowUsedTokenscontextWindowMaxTokens",
    "src/lib.rssrc/main.rssrc/index.tspackage.jsonCargo.tomlCargo.lockREADME.md",
    "pub fn impl struct enum trait match Result Option Vec String Arc Box async await",
    "export function interface const return import from type Record unknown Uint8Array",
    "diff --git a/ b/index --- a/+++ b/@@ -+,+ @@\r\n\x1b[0m\x1b[32m\x1b[31m\x1b[33m\x1b[1m",
    "test result: ok. passed; 0 failed; cargo test bun test tsc --noEmit git status"
)
.as_bytes();

/// Negotiate supported TurboPaseo binary wire protocol version (`0`, `1`, or `3`).
#[inline]
pub const fn negotiate_protocol_version(server_advertised: u8) -> u8 {
    if server_advertised >= TURBOPASEO_PROTOCOL_VERSION {
        TURBOPASEO_PROTOCOL_VERSION
    } else if server_advertised >= TURBOPASEO_PROTOCOL_VERSION_V1 {
        TURBOPASEO_PROTOCOL_VERSION_V1
    } else {
        0
    }
}

pub mod s2c {
    pub const PONG: u8 = 0x02;
    pub const AGENT_STREAM_TEXT: u8 = 0x03;
    pub const AGENT_STREAM_ITEM: u8 = 0x04;
    pub const AGENT_UPSERT: u8 = 0x05;
    pub const AGENT_REMOVE: u8 = 0x06;
    pub const WORKSPACE_UPSERT: u8 = 0x07;
    pub const WORKSPACE_REMOVE: u8 = 0x08;
    pub const FETCH_AGENTS_RESP: u8 = 0x09;
    pub const FETCH_WORKSPACES_RESP: u8 = 0x0a;
    pub const FETCH_TIMELINE_RESP: u8 = 0x0b;
    pub const FILE_EXPLORER_RESP: u8 = 0x0c;
    pub const PROJECTS_LIST: u8 = 0x0d;
    pub const SEND_MSG_RESP: u8 = 0x0e;
    pub const SUBSCRIPTION_RESP: u8 = 0x0f;
    pub const TIMELINE_INVALIDATE: u8 = 0x10;
    pub const RPC_ERROR: u8 = 0x11;
    pub const BACKGROUND_WORK: u8 = 0x12;
    pub const GENERIC_SESSION: u8 = 0x1e;
    pub const GENERIC_TOP: u8 = 0x1f;
    // TP3 hot-path opcodes
    pub const AGENT_STREAM_RUN: u8 = 0x20;
    pub const AGENT_FAST_DELTA: u8 = 0x21;
    pub const WORKSPACE_FAST_DELTA: u8 = 0x22;
    pub const TERMINAL_OUTPUT: u8 = 0x23;
    pub const RAW_BINARY: u8 = 0x24;
    pub const TURN_COMPLETED: u8 = 0x25;
    pub const JOURNAL_SYNC: u8 = 0x26;
    pub const DIFF_CHUNK: u8 = 0x27;
    pub const QUEUE_UPDATE: u8 = 0x28;
    pub const FS_FILE_UPDATE: u8 = 0x29;
}

pub mod c2s {
    pub const PING: u8 = 0x02;
    pub const HEARTBEAT: u8 = 0x03;
    pub const SEND_MESSAGE: u8 = 0x04;
    pub const FETCH_TIMELINE: u8 = 0x05;
    pub const SUBSCRIBE_TIMELINE: u8 = 0x06;
    pub const FETCH_AGENTS: u8 = 0x07;
    pub const FETCH_WORKSPACES: u8 = 0x08;
    pub const SIMPLE_REQ: u8 = 0x09;
    pub const RELEASE_SUB: u8 = 0x0a;
    pub const SET_EVENT_SUBS: u8 = 0x0b;
    pub const FILE_EXPLORER: u8 = 0x0c;
    pub const AGENT_ACTION: u8 = 0x0d;
    pub const TERMINAL_INPUT: u8 = 0x0e;
    pub const GENERIC: u8 = 0x1e;
    // TP3 hot-path opcodes
    pub const PING_HEARTBEAT: u8 = 0x20;
    pub const TERMINAL_RESIZE: u8 = 0x21;
    pub const SET_AGENT_OPT: u8 = 0x22;
    pub const WORKSPACE_ACTION: u8 = 0x23;
}

pub mod simple_req {
    pub const PROJECT_LIST: u8 = 0;
    pub const GET_PROVIDERS_SNAPSHOT: u8 = 1;
    pub const DAEMON_GET_STATUS: u8 = 2;
    pub const GET_DAEMON_CONFIG: u8 = 3;
    pub const PLUGIN_LIST: u8 = 4;
    pub const PLUGIN_CATALOG_GET: u8 = 5;
    pub const SCHEDULE_LIST: u8 = 6;
}

pub mod agent_action {
    pub const CLEAR_ATTENTION: u8 = 0;
    pub const CANCEL: u8 = 1;
    pub const ARCHIVE: u8 = 2;
    pub const DELETE: u8 = 3;
    pub const RELOAD: u8 = 4;
}
