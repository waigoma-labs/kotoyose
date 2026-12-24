SELECT pg_advisory_xact_lock(hashtextextended('kotoyose-schema', 0));
            DO $$
            BEGIN
                IF EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = 'harness')
                   AND NOT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = 'kotoyose') THEN
                    ALTER SCHEMA harness RENAME TO kotoyose;
                END IF;
            END
            $$;
            CREATE SCHEMA IF NOT EXISTS kotoyose;
            CREATE TABLE IF NOT EXISTS kotoyose.session_titles (
                conversation_key TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
            );
            CREATE TABLE IF NOT EXISTS kotoyose.session_auto_titles (
                conversation_key TEXT PRIMARY KEY,
                title TEXT,
                state TEXT NOT NULL CHECK (state IN ('done', 'failed')),
                error TEXT,
                connection TEXT,
                model TEXT,
                updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                CHECK (state <> 'done' OR title IS NOT NULL)
            );
            CREATE TABLE IF NOT EXISTS kotoyose.session_settings (
                conversation_key TEXT PRIMARY KEY,
                cwd TEXT,
                reasoning_effort TEXT,
                updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
            );
            ALTER TABLE kotoyose.session_settings
                ADD COLUMN IF NOT EXISTS project TEXT,
                ADD COLUMN IF NOT EXISTS alias TEXT,
                ADD COLUMN IF NOT EXISTS model TEXT,
                ADD COLUMN IF NOT EXISTS toolset TEXT,
                ADD COLUMN IF NOT EXISTS place TEXT,
                ADD COLUMN IF NOT EXISTS approval TEXT,
                ADD COLUMN IF NOT EXISTS approval_grants TEXT[] NOT NULL DEFAULT '{}',
                ADD COLUMN IF NOT EXISTS cwd_used_at TIMESTAMPTZ,
                ADD COLUMN IF NOT EXISTS connection TEXT;
            CREATE TABLE IF NOT EXISTS kotoyose.sessions (
                conversation_key  TEXT PRIMARY KEY,
                claude_session_id TEXT NOT NULL,
                provider          TEXT NOT NULL DEFAULT 'claude',
                runtime_session_id TEXT,
                model             TEXT NOT NULL,
                created_at        TIMESTAMPTZ DEFAULT NOW(),
                last_used_at      TIMESTAMPTZ DEFAULT NOW(),
                metadata          JSONB DEFAULT '{}'::jsonb
            );
            CREATE INDEX IF NOT EXISTS sessions_last_used
                ON kotoyose.sessions (last_used_at DESC);

            CREATE TABLE IF NOT EXISTS kotoyose.interactions (
                id                BIGSERIAL PRIMARY KEY,
                request_id        TEXT NOT NULL UNIQUE,
                conversation_key  TEXT,
                claude_session_id TEXT,
                provider          TEXT NOT NULL DEFAULT 'claude',
                runtime_session_id TEXT,
                model             TEXT NOT NULL,
                source            TEXT,
                received_at       TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                completed_at      TIMESTAMPTZ,
                duration_ms       INTEGER,
                prompt            TEXT NOT NULL,
                response          TEXT,
                prompt_chars      INTEGER NOT NULL,
                response_chars    INTEGER,
                tokens_in         INTEGER,
                tokens_out        INTEGER,
                tokens_source     TEXT,
                streamed          BOOLEAN NOT NULL DEFAULT FALSE,
                session_event     TEXT,
                status            TEXT NOT NULL CHECK (status IN ('completed', 'failed', 'in_progress')),
                error_message     TEXT,
                metadata          JSONB NOT NULL DEFAULT '{}'::jsonb
            );
            CREATE INDEX IF NOT EXISTS idx_interactions_received_at
                ON kotoyose.interactions (received_at DESC);
            CREATE INDEX IF NOT EXISTS idx_interactions_conv_key
                ON kotoyose.interactions (conversation_key, received_at DESC);
            CREATE INDEX IF NOT EXISTS idx_interactions_model
                ON kotoyose.interactions (model, received_at DESC);
            CREATE INDEX IF NOT EXISTS idx_interactions_source
                ON kotoyose.interactions (source, received_at DESC);

            CREATE INDEX IF NOT EXISTS idx_interactions_completed_id
                ON kotoyose.interactions (completed_at ASC, id ASC)
                WHERE completed_at IS NOT NULL;

            CREATE TABLE IF NOT EXISTS kotoyose.session_import_files (
                source_kind TEXT NOT NULL,
                source_machine TEXT NOT NULL,
                path_hash TEXT NOT NULL,
                file_mtime_ns BIGINT NOT NULL,
                file_size BIGINT NOT NULL,
                last_turn_index INTEGER NOT NULL DEFAULT -1,
                imported_count INTEGER NOT NULL DEFAULT 0,
                skipped_count INTEGER NOT NULL DEFAULT 0,
                last_imported_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                PRIMARY KEY (source_kind, source_machine, path_hash)
            );
            CREATE TABLE IF NOT EXISTS kotoyose.session_import_runs (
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
                errors JSONB NOT NULL DEFAULT '[]'::jsonb,
                started_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                completed_at TIMESTAMPTZ
            );
            CREATE INDEX IF NOT EXISTS idx_session_import_runs_started_at
                ON kotoyose.session_import_runs (started_at DESC);

            CREATE TABLE IF NOT EXISTS kotoyose.interaction_events (
                id             BIGSERIAL PRIMARY KEY,
                interaction_id BIGINT NOT NULL
                               REFERENCES kotoyose.interactions(id) ON DELETE CASCADE,
                seq            INT NOT NULL,
                ts             TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                kind           TEXT NOT NULL,
                tool_name      TEXT,
                summary        TEXT,
                payload        JSONB
            );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_interaction_events_interaction_seq
                ON kotoyose.interaction_events (interaction_id, seq);

            -- NOTE: must stay in sync with the legacy session store PostgresSessionStore.create_schema
            CREATE TABLE IF NOT EXISTS kotoyose.claude_session_store (
                project_key  TEXT NOT NULL,
                session_id   TEXT NOT NULL,
                subpath      TEXT NOT NULL DEFAULT '',
                seq          BIGSERIAL,
                entry        JSONB NOT NULL,
                mtime        BIGINT NOT NULL,
                PRIMARY KEY (project_key, session_id, subpath, seq)
            );
            CREATE INDEX IF NOT EXISTS claude_session_store_list_idx
                ON kotoyose.claude_session_store (project_key, session_id)
                WHERE subpath = '';

ALTER TABLE kotoyose.interactions
            ADD COLUMN IF NOT EXISTS claude_session_id TEXT;

ALTER TABLE kotoyose.sessions
            ADD COLUMN IF NOT EXISTS provider TEXT NOT NULL DEFAULT 'claude';

ALTER TABLE kotoyose.sessions
            ADD COLUMN IF NOT EXISTS runtime_session_id TEXT;

ALTER TABLE kotoyose.interactions
            ADD COLUMN IF NOT EXISTS provider TEXT NOT NULL DEFAULT 'claude';

ALTER TABLE kotoyose.interactions
            ADD COLUMN IF NOT EXISTS runtime_session_id TEXT;

UPDATE kotoyose.sessions
            SET runtime_session_id = claude_session_id
            WHERE runtime_session_id IS NULL;

UPDATE kotoyose.interactions
            SET runtime_session_id = claude_session_id
            WHERE runtime_session_id IS NULL
              AND claude_session_id IS NOT NULL;

ALTER TABLE kotoyose.interactions
            ADD COLUMN IF NOT EXISTS deleted_at TIMESTAMPTZ;

CREATE INDEX IF NOT EXISTS idx_interactions_visible_session
                ON kotoyose.interactions (conversation_key, claude_session_id, received_at DESC)
                WHERE deleted_at IS NULL;

-- Host の取り込みが「自分の実行か」を引く索引 (import 行は対象外なので小さく保てる)。
CREATE INDEX IF NOT EXISTS idx_interactions_runtime_session_own
    ON kotoyose.interactions (runtime_session_id)
    WHERE source IS DISTINCT FROM 'import';
CREATE INDEX IF NOT EXISTS idx_interactions_claude_session_own
    ON kotoyose.interactions (claude_session_id)
    WHERE source IS DISTINCT FROM 'import';

CREATE TABLE IF NOT EXISTS kotoyose.api_keys (
    id bigserial PRIMARY KEY,
    name text NOT NULL UNIQUE,
    caller text,
    key_hash text NOT NULL UNIQUE,
    prefix text NOT NULL,
    last4 text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz,
    revoked_at timestamptz
);

ALTER TABLE kotoyose.interactions ADD COLUMN IF NOT EXISTS api_key_name TEXT;
CREATE INDEX IF NOT EXISTS idx_interactions_key_session ON kotoyose.interactions (conversation_key, api_key_name, received_at);
CREATE INDEX IF NOT EXISTS idx_interactions_delegation_task
    ON kotoyose.interactions ((metadata->>'delegation_task_id'));
CREATE INDEX IF NOT EXISTS idx_interactions_parent_conversation
    ON kotoyose.interactions (api_key_name, (metadata->>'parent_conversation_key'));
CREATE TABLE IF NOT EXISTS kotoyose.library_documents (
    kind text NOT NULL CHECK (kind IN ('prompts', 'skills')),
    name text NOT NULL,
    path text NOT NULL DEFAULT '',
    content text NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (kind, name, path)
);
-- バイナリのファイルは content_bytes に生のバイトで保存する (content は空文字)。
ALTER TABLE kotoyose.library_documents ADD COLUMN IF NOT EXISTS content_bytes bytea;

-- pool の実行経路は候補の確定まで未解決。
ALTER TABLE kotoyose.interactions ALTER COLUMN provider DROP NOT NULL;

CREATE TABLE IF NOT EXISTS kotoyose.projects (
    name TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    place TEXT NOT NULL,
    folder TEXT NOT NULL,
    engine TEXT,
    toolset TEXT,
    approval TEXT,
    pinned BOOLEAN NOT NULL DEFAULT FALSE,
    position INT NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
-- engine 列は 2.2 で廃止 (読まない)。モデル参照は model 列に持つ。
ALTER TABLE kotoyose.projects
    ADD COLUMN IF NOT EXISTS model TEXT,
    ADD COLUMN IF NOT EXISTS effort TEXT;

CREATE TABLE IF NOT EXISTS kotoyose.tags (
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    tag TEXT NOT NULL,
    PRIMARY KEY (kind, name, tag)
);

CREATE INDEX IF NOT EXISTS session_settings_place ON kotoyose.session_settings (place);

-- 実行中に積んだ追加メッセージ。turn が完了したあとに 1 つにまとめて送る。
CREATE TABLE IF NOT EXISTS kotoyose.session_queued_messages (
    conversation_key text NOT NULL,
    id bigserial,
    content jsonb NOT NULL,
    settings jsonb NOT NULL,
    size_bytes bigint NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    edited_at timestamptz,
    PRIMARY KEY (conversation_key, id)
);
-- キューを自動で流さず保留にしている会話。行があれば保留。
CREATE TABLE IF NOT EXISTS kotoyose.session_queue_state (
    conversation_key text PRIMARY KEY,
    held_reason text NOT NULL,
    held_at timestamptz NOT NULL DEFAULT now()
);

-- 添付ファイル。中身は置き先の機械のフォルダにあり、ここは台帳だけ。machine は host か child:<name> で、作るときに決まる。
CREATE TABLE IF NOT EXISTS kotoyose.files (
    id text PRIMARY KEY,
    owner text NOT NULL,
    name text NOT NULL,
    size bigint NOT NULL,
    sha256 text,
    state text NOT NULL CHECK (state IN ('receiving', 'delivering', 'ready', 'failed')),
    machine text NOT NULL,
    path text,
    created_at timestamptz NOT NULL,
    last_used_at timestamptz NOT NULL,
    inbox text NOT NULL DEFAULT ''
);
-- 行を作った Host の受け取りフォルダ (`file_inboxes.id`)。起動時の後片付け・期限・合計は、自分の置き場の行だけを
-- 対象にする。空はどの置き場のものでもなく、使わず消さない。
ALTER TABLE kotoyose.files ADD COLUMN IF NOT EXISTS inbox text NOT NULL DEFAULT '';
-- Child 宛ての行の、相手の証明書の fingerprint。空の Child 宛ては使わない。
ALTER TABLE kotoyose.files ADD COLUMN IF NOT EXISTS identity text NOT NULL DEFAULT '';
-- Child が同じ機械のファイルを直接受け取る行。Host に実体が無いので、合計の上限に数えない。
ALTER TABLE kotoyose.files ADD COLUMN IF NOT EXISTS direct boolean NOT NULL DEFAULT false;
-- この DB を使う Host の受け取りフォルダ。置き場の目印 `.inbox-id` がここに無ければ、別の DB の置き場とみなす。
CREATE TABLE IF NOT EXISTS kotoyose.file_inboxes (
    id text PRIMARY KEY
);
-- 会話とファイルの結び付き。会話の削除で外し、結び付きが無くなったファイルを消す。
CREATE TABLE IF NOT EXISTS kotoyose.file_links (
    conversation_key text NOT NULL,
    file_id text NOT NULL REFERENCES kotoyose.files (id) ON DELETE CASCADE,
    PRIMARY KEY (conversation_key, file_id)
);
CREATE INDEX IF NOT EXISTS file_links_file ON kotoyose.file_links (file_id);
-- その会話の turn で実際に送った結び付き。agent に見せるのはこれだけ (積んだだけの項目のファイルは見せない)。
ALTER TABLE kotoyose.file_links ADD COLUMN IF NOT EXISTS sent boolean NOT NULL DEFAULT false;

CREATE TABLE IF NOT EXISTS kotoyose.library_sources (
    id text PRIMARY KEY,
    record jsonb NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);

-- 会話一覧を SQL で集計するための生成列。既存の大きな表を 1 回の書き換えで済ませるため 1 文にまとめる。metadata から行ごとに決まるので書き込み側は触らない。
ALTER TABLE kotoyose.interactions
    ADD COLUMN IF NOT EXISTS is_subagent BOOLEAN GENERATED ALWAYS AS (
        COALESCE(metadata->'is_subagent' = 'true'::jsonb, false)
        OR COALESCE(metadata->'agent_origin' = '"subagent"'::jsonb, false)) STORED,
    ADD COLUMN IF NOT EXISTS import_by_tool BOOLEAN GENERATED ALWAYS AS (
        CASE WHEN jsonb_typeof(metadata->'import_by_tool') = 'boolean'
             THEN (metadata->>'import_by_tool')::boolean END) STORED,
    -- サイドチャット (元の会話の脇の質問) の行。会話の一覧・検索・未読・エクスポートから外す。
    ADD COLUMN IF NOT EXISTS is_side BOOLEAN GENERATED ALWAYS AS (
        COALESCE(jsonb_typeof(metadata->'side_of') = 'string', false)) STORED;
-- 元の会話からサイドチャットを引く。
CREATE INDEX IF NOT EXISTS idx_interactions_side
    ON kotoyose.interactions ((metadata->>'side_of'), id DESC)
    WHERE is_side AND deleted_at IS NULL;
-- prompt と metadata を読まずに会話を集計できるよう、一覧に必要な列を索引へ含める。
-- 含める列を変えるときは名前を変える。`IF NOT EXISTS` は、既にある同じ名前の索引の定義を変えないため。
CREATE INDEX IF NOT EXISTS idx_interactions_session_list_v2
    ON kotoyose.interactions (conversation_key, received_at DESC, id DESC)
    INCLUDE (provider, runtime_session_id, claude_session_id, model, api_key_name, source,
             tokens_in, tokens_out, is_subagent, import_by_tool, is_side)
    WHERE deleted_at IS NULL AND conversation_key IS NOT NULL;
DROP INDEX IF EXISTS kotoyose.idx_interactions_session_list;

-- バックグラウンドのコマンド (予約 MCP の start_command)。command・label・output_tail は伏せ済みの文字列。
-- Host の再起動でプロセスは止まるので、起動時に running の行を lost にする。pgid と proc_token は、
-- 残ったプロセスを他人のものと取り違えずに止めるための手掛かり (起動時刻と boot id)。host は起動した Host の置き場の名前で、
-- 同じ DB を使う別の Host の行を失われた扱いにしないために使う。
CREATE TABLE IF NOT EXISTS kotoyose.background_commands (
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
    started_at timestamptz NOT NULL,
    ended_at timestamptz,
    delivered_at timestamptz,
    output_tail text,
    output_bytes bigint NOT NULL DEFAULT 0,
    truncated boolean NOT NULL DEFAULT false,
    pgid integer,
    proc_token text,
    host text,
    stopped_by text
);
ALTER TABLE kotoyose.background_commands ADD COLUMN IF NOT EXISTS host text;
ALTER TABLE kotoyose.background_commands ADD COLUMN IF NOT EXISTS stopped_by text;
CREATE INDEX IF NOT EXISTS background_commands_conversation
    ON kotoyose.background_commands (conversation_key, started_at);
CREATE INDEX IF NOT EXISTS background_commands_running
    ON kotoyose.background_commands (status) WHERE status = 'running';

-- 委譲の子の承認の判断の記録 (規則・判断役・親・利用者のどの段が何を決めたか)。tool_title と reason は伏せ済みの
-- 200 文字までの文字列。judge_decision は判断役が答えた元の結果 (decision は上限などで直した後)。保持は 30 日・10,000 行で、
-- 書き込みのたびに古い順に消す (id の昇順 = 古い順)。
CREATE TABLE IF NOT EXISTS kotoyose.approval_decisions (
    id bigserial PRIMARY KEY,
    at timestamptz NOT NULL,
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
    latency_ms bigint
);
ALTER TABLE kotoyose.approval_decisions ADD COLUMN IF NOT EXISTS judge_decision text;
CREATE INDEX IF NOT EXISTS approval_decisions_conversation
    ON kotoyose.approval_decisions (conversation_key, id);
CREATE INDEX IF NOT EXISTS approval_decisions_parent
    ON kotoyose.approval_decisions (parent_conversation_key, id);
CREATE INDEX IF NOT EXISTS approval_decisions_task
    ON kotoyose.approval_decisions (task_id, id);
CREATE INDEX IF NOT EXISTS approval_decisions_at
    ON kotoyose.approval_decisions (at);
-- 会話ごとの既読の位置。持ち主 (owner) ごとに、最後に見た interactions.id を持つ。位置は戻さない (GREATEST)。
-- 位置より大きい id の完了・失敗した turn があれば、その会話は未読。
CREATE TABLE IF NOT EXISTS kotoyose.session_reads (
    owner text NOT NULL,
    conversation_key text NOT NULL,
    seen_interaction_id bigint NOT NULL,
    seen_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (owner, conversation_key)
);
-- 未読の導入時の基準。持ち主ごとに 1 行で、これ以前の id の turn は既読として数える (導入前の履歴が全部未読になるのを避ける)。
-- 管理者 (`admin`) の分は、この移行の時点の max(interactions.id) をここで固定する。
-- ほかの持ち主は、最初に未読を数えるときか既読を付けるときに、その時点の max(id) で作る。
CREATE TABLE IF NOT EXISTS kotoyose.session_read_baselines (
    owner text PRIMARY KEY,
    interaction_id bigint NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
INSERT INTO kotoyose.session_read_baselines (owner, interaction_id)
SELECT 'admin', COALESCE(MAX(id), 0) FROM kotoyose.interactions
ON CONFLICT (owner) DO NOTHING;
-- 未読の数え上げ用。持ち主 (api_key_name) ごとに新しい id から読む。取り込みの行 (api_key_name が NULL) は入れない。
CREATE INDEX IF NOT EXISTS idx_interactions_unread
    ON kotoyose.interactions (api_key_name, id)
    WHERE deleted_at IS NULL AND conversation_key IS NOT NULL AND api_key_name IS NOT NULL
      AND status IN ('completed', 'failed') AND NOT is_subagent;
-- 会話ごとのやることメモ。agent と利用者が同じ項目を書き換える。seq は作成順の並びに使う。
CREATE TABLE IF NOT EXISTS kotoyose.session_memo_items (
    conversation_key text NOT NULL,
    seq bigserial,
    id text NOT NULL,
    kind text NOT NULL,
    status text NOT NULL,
    text text NOT NULL,
    author text NOT NULL,
    turn_id text,
    created_at timestamptz NOT NULL,
    updated_at timestamptz NOT NULL,
    done_at timestamptz,
    PRIMARY KEY (conversation_key, id)
);
