-- SQLite の表。列の意味は schema.sql の説明を参照。PostgreSQL の表に列を足すときは、ここにも足し、
-- 既にある DB のための移行を sqlite.rs の MIGRATIONS に足す。
-- 時刻は UTC の RFC 3339 の文字列 (`…+00:00`)、JSON と文字列の一覧は JSON の文字列で持つ。
CREATE TABLE kotoyose.session_titles (
    conversation_key TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now'))
);
CREATE TABLE kotoyose.session_auto_titles (
    conversation_key TEXT PRIMARY KEY,
    title TEXT,
    state TEXT NOT NULL CHECK (state IN ('done', 'failed')),
    error TEXT,
    connection TEXT,
    model TEXT,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now')),
    CHECK (state <> 'done' OR title IS NOT NULL)
);
CREATE TABLE kotoyose.session_settings (
    conversation_key TEXT PRIMARY KEY,
    cwd TEXT,
    reasoning_effort TEXT,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now')),
    project TEXT,
    alias TEXT,
    model TEXT,
    toolset TEXT,
    place TEXT,
    approval TEXT,
    approval_grants TEXT NOT NULL DEFAULT '[]',
    cwd_used_at TEXT,
    connection TEXT
);
CREATE TABLE kotoyose.sessions (
    conversation_key TEXT PRIMARY KEY,
    claude_session_id TEXT NOT NULL,
    provider TEXT NOT NULL DEFAULT 'claude',
    runtime_session_id TEXT,
    model TEXT NOT NULL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now')),
    last_used_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now')),
    metadata TEXT DEFAULT '{}'
);
CREATE TABLE kotoyose.interactions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    request_id TEXT NOT NULL UNIQUE,
    conversation_key TEXT,
    claude_session_id TEXT,
    provider TEXT DEFAULT 'claude',
    runtime_session_id TEXT,
    model TEXT NOT NULL,
    source TEXT,
    received_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now')),
    completed_at TEXT,
    duration_ms INTEGER,
    prompt TEXT NOT NULL,
    response TEXT,
    prompt_chars INTEGER NOT NULL,
    response_chars INTEGER,
    tokens_in INTEGER,
    tokens_out INTEGER,
    tokens_source TEXT,
    streamed BOOLEAN NOT NULL DEFAULT FALSE,
    session_event TEXT,
    status TEXT NOT NULL CHECK (status IN ('completed', 'failed', 'in_progress')),
    error_message TEXT,
    metadata TEXT NOT NULL DEFAULT '{}',
    deleted_at TEXT,
    api_key_name TEXT,
    is_subagent BOOLEAN GENERATED ALWAYS AS ( COALESCE(metadata->'is_subagent' = 'true', false) OR COALESCE(metadata->'agent_origin' = '"subagent"', false)) STORED,
    import_by_tool BOOLEAN GENERATED ALWAYS AS ( CASE WHEN json_type(metadata, '$.import_by_tool') IN ('true', 'false') THEN metadata->>'import_by_tool' END) STORED,
    is_side BOOLEAN GENERATED ALWAYS AS ( COALESCE(json_type(metadata, '$.side_of') = 'text', false)) STORED,
    runtime_turn_ref TEXT,
    ttft_ms INTEGER,
    gen_ms INTEGER,
    gen_tokens INTEGER,
    gen_tokens_estimated BOOLEAN,
    gen_source TEXT,
    turn_summary TEXT
);
CREATE TABLE kotoyose.session_import_files (
    source_kind TEXT NOT NULL,
    source_machine TEXT NOT NULL,
    path_hash TEXT NOT NULL,
    file_mtime_ns INTEGER NOT NULL,
    file_size INTEGER NOT NULL,
    last_turn_index INTEGER NOT NULL DEFAULT -1,
    imported_count INTEGER NOT NULL DEFAULT 0,
    skipped_count INTEGER NOT NULL DEFAULT 0,
    last_imported_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now')),
    PRIMARY KEY (source_kind, source_machine, path_hash)
);
CREATE TABLE kotoyose.session_import_runs (
    run_id TEXT PRIMARY KEY,
    source_kind TEXT NOT NULL,
    source_machine TEXT NOT NULL,
    dry_run BOOLEAN NOT NULL DEFAULT FALSE,
    origin_hint TEXT,
    since TEXT,
    files_scanned INTEGER NOT NULL DEFAULT 0,
    files_skipped_unchanged INTEGER NOT NULL DEFAULT 0,
    sessions_detected INTEGER NOT NULL DEFAULT 0,
    turns_extracted INTEGER NOT NULL DEFAULT 0,
    turns_imported INTEGER NOT NULL DEFAULT 0,
    turns_skipped_duplicate INTEGER NOT NULL DEFAULT 0,
    turns_skipped_since INTEGER NOT NULL DEFAULT 0,
    redactions_count INTEGER NOT NULL DEFAULT 0,
    truncations_count INTEGER NOT NULL DEFAULT 0,
    errors TEXT NOT NULL DEFAULT '[]',
    started_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now')),
    completed_at TEXT
);
CREATE TABLE kotoyose.interaction_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    interaction_id INTEGER NOT NULL REFERENCES interactions(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    ts TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now')),
    kind TEXT NOT NULL,
    tool_name TEXT,
    summary TEXT,
    payload TEXT
);
CREATE TABLE kotoyose.api_keys (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name text NOT NULL UNIQUE,
    caller text,
    key_hash text NOT NULL UNIQUE,
    prefix text NOT NULL,
    last4 text NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now')),
    last_used_at TEXT,
    revoked_at TEXT
);
CREATE TABLE kotoyose.library_documents (
    kind text NOT NULL CHECK (kind IN ('prompts', 'skills')),
    name text NOT NULL,
    path text NOT NULL DEFAULT '',
    content text NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now')),
    content_bytes BLOB,
    PRIMARY KEY (kind, name, path)
);
CREATE TABLE kotoyose.projects (
    name TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    place TEXT NOT NULL,
    folder TEXT NOT NULL,
    engine TEXT,
    toolset TEXT,
    approval TEXT,
    pinned BOOLEAN NOT NULL DEFAULT FALSE,
    position INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now')),
    model TEXT,
    effort TEXT
);
CREATE TABLE kotoyose.tags (
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    tag TEXT NOT NULL,
    PRIMARY KEY (kind, name, tag)
);
CREATE TABLE kotoyose.session_queued_messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_key text NOT NULL,
    content TEXT NOT NULL,
    settings TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now')),
    edited_at TEXT
);
CREATE INDEX kotoyose.session_queued_messages_conversation
    ON session_queued_messages (conversation_key, id);
CREATE TABLE kotoyose.session_queue_state (
    conversation_key text PRIMARY KEY,
    held_reason text NOT NULL,
    held_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now'))
);
CREATE TABLE kotoyose.files (
    id text PRIMARY KEY,
    owner text NOT NULL,
    name text NOT NULL,
    size INTEGER NOT NULL,
    sha256 text,
    state text NOT NULL CHECK (state IN ('receiving', 'delivering', 'ready', 'failed')),
    machine text NOT NULL,
    path text,
    created_at TEXT NOT NULL,
    last_used_at TEXT NOT NULL,
    inbox text NOT NULL DEFAULT '',
    identity text NOT NULL DEFAULT '',
    direct boolean NOT NULL DEFAULT false
);
CREATE TABLE kotoyose.file_inboxes (
    id text PRIMARY KEY
);
CREATE TABLE kotoyose.file_links (
    conversation_key text NOT NULL,
    file_id text NOT NULL REFERENCES files (id) ON DELETE CASCADE,
    sent boolean NOT NULL DEFAULT false,
    PRIMARY KEY (conversation_key, file_id)
);
CREATE TABLE kotoyose.library_sources (
    id text PRIMARY KEY,
    record TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now'))
);
CREATE TABLE kotoyose.background_commands (
    id text PRIMARY KEY,
    owner text NOT NULL,
    conversation_key text NOT NULL,
    label text,
    command text NOT NULL,
    place text NOT NULL,
    cwd text NOT NULL,
    status text NOT NULL,
    exit_code integer,
    signal integer,
    started_at TEXT NOT NULL,
    ended_at TEXT,
    delivered_at TEXT,
    output_tail text,
    output_bytes INTEGER NOT NULL DEFAULT 0,
    truncated boolean NOT NULL DEFAULT false,
    pgid integer,
    proc_token text,
    host text,
    stopped_by text
);
CREATE TABLE kotoyose.approval_decisions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    at TEXT NOT NULL,
    conversation_key text NOT NULL,
    parent_conversation_key text,
    task_id text,
    tool_title text NOT NULL,
    kind text NOT NULL,
    class text NOT NULL,
    stage text NOT NULL,
    decision text NOT NULL,
    judge_decision text,
    reason text NOT NULL,
    connection text,
    model text,
    latency_ms INTEGER
);
CREATE TABLE kotoyose.session_reads (
    owner text NOT NULL,
    conversation_key text NOT NULL,
    seen_interaction_id INTEGER NOT NULL,
    seen_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now')),
    PRIMARY KEY (owner, conversation_key)
);
CREATE TABLE kotoyose.session_read_baselines (
    owner text PRIMARY KEY,
    interaction_id INTEGER NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now'))
);
CREATE TABLE kotoyose.session_memo_items (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_key text NOT NULL,
    id text NOT NULL,
    kind text NOT NULL,
    status text NOT NULL,
    text text NOT NULL,
    author text NOT NULL,
    turn_id text,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    done_at TEXT,
    UNIQUE (conversation_key, id)
);
CREATE TABLE kotoyose.handoffs (
    conversation_key text NOT NULL,
    owner text NOT NULL,
    record TEXT NOT NULL,
    PRIMARY KEY (conversation_key, owner)
);
CREATE TABLE kotoyose.push_subscriptions (
    id text PRIMARY KEY,
    endpoint text NOT NULL UNIQUE,
    p256dh text NOT NULL,
    auth text NOT NULL,
    device text NOT NULL,
    created_at TEXT NOT NULL,
    last_success_at TEXT
);
CREATE INDEX kotoyose.sessions_last_used
    ON sessions (last_used_at DESC);
CREATE INDEX kotoyose.idx_interactions_received_at
    ON interactions (received_at DESC);
CREATE INDEX kotoyose.idx_interactions_conv_key
    ON interactions (conversation_key, received_at DESC);
CREATE INDEX kotoyose.idx_interactions_model
    ON interactions (model, received_at DESC);
CREATE INDEX kotoyose.idx_interactions_source
    ON interactions (source, received_at DESC);
CREATE INDEX kotoyose.idx_interactions_completed_id
    ON interactions (completed_at ASC, id ASC) WHERE completed_at IS NOT NULL;
CREATE INDEX kotoyose.idx_session_import_runs_started_at
    ON session_import_runs (started_at DESC);
CREATE UNIQUE INDEX kotoyose.idx_interaction_events_interaction_seq
    ON interaction_events (interaction_id, seq);
CREATE INDEX kotoyose.idx_interactions_visible_session
    ON interactions (conversation_key, claude_session_id, received_at DESC) WHERE deleted_at IS NULL;
CREATE INDEX kotoyose.idx_interactions_runtime_session_own
    ON interactions (runtime_session_id) WHERE source IS DISTINCT FROM 'import';
CREATE INDEX kotoyose.idx_interactions_claude_session_own
    ON interactions (claude_session_id) WHERE source IS DISTINCT FROM 'import';
CREATE INDEX kotoyose.idx_interactions_key_session
    ON interactions (conversation_key, api_key_name, received_at);
CREATE INDEX kotoyose.idx_interactions_delegation_task
    ON interactions ((metadata->>'delegation_task_id'));
CREATE INDEX kotoyose.idx_interactions_parent_conversation
    ON interactions (api_key_name, (metadata->>'parent_conversation_key'));
CREATE INDEX kotoyose.session_settings_place
    ON session_settings (place);
CREATE INDEX kotoyose.file_links_file
    ON file_links (file_id);
CREATE INDEX kotoyose.idx_interactions_side
    ON interactions ((metadata->>'side_of'), id DESC) WHERE is_side AND deleted_at IS NULL;
CREATE INDEX kotoyose.idx_interactions_session_list_v2
    ON interactions (conversation_key, received_at DESC, id DESC, provider, runtime_session_id, claude_session_id, model, api_key_name, source, tokens_in, tokens_out, is_subagent, import_by_tool, is_side) WHERE deleted_at IS NULL AND conversation_key IS NOT NULL;
CREATE INDEX kotoyose.background_commands_conversation
    ON background_commands (conversation_key, started_at);
CREATE INDEX kotoyose.background_commands_running
    ON background_commands (status) WHERE status = 'running';
CREATE INDEX kotoyose.approval_decisions_conversation
    ON approval_decisions (conversation_key, id);
CREATE INDEX kotoyose.approval_decisions_parent
    ON approval_decisions (parent_conversation_key, id);
CREATE INDEX kotoyose.approval_decisions_task
    ON approval_decisions (task_id, id);
CREATE INDEX kotoyose.approval_decisions_at
    ON approval_decisions (at);
CREATE INDEX kotoyose.idx_interactions_unread
    ON interactions (api_key_name, id) WHERE deleted_at IS NULL AND conversation_key IS NOT NULL AND api_key_name IS NOT NULL AND status IN ('completed', 'failed') AND NOT is_subagent;
CREATE TABLE kotoyose.secrets (
    name TEXT PRIMARY KEY,
    purpose TEXT NOT NULL,
    ciphertext BLOB NOT NULL,
    nonce BLOB NOT NULL,
    key_id TEXT NOT NULL,
    last4 TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by TEXT,
    version INTEGER NOT NULL
);
INSERT INTO kotoyose.session_read_baselines (owner, interaction_id) VALUES ('admin', 0);
