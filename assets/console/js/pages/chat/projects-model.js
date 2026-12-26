// チャットサイドバーのプロジェクト別グルーピングと新規チャット初期選択の DOM 非依存モデル。

const NO_PROJECT_TITLE = "No project";

const str = (v) => (typeof v === "string" && v.trim() ? v.trim() : null);

const compareText = (a, b) => a.localeCompare(b, "en", { sensitivity: "base" }) || a.localeCompare(b);

function sessionTimestamp(session) {
  const raw = session?.last_seen_at ?? session?.updated_at ?? session?.created_at ?? null;
  if (typeof raw === "number") return Number.isFinite(raw) ? raw : -Infinity;
  if (typeof raw === "string" && raw.trim()) {
    const parsed = Date.parse(raw);
    return Number.isFinite(parsed) ? parsed : -Infinity;
  }
  return -Infinity;
}

function projectSubtitle(project) {
  const parts = [str(project?.place), str(project?.folder)].filter(Boolean);
  return parts.length ? parts.join(" · ") : null;
}

/** 1 つのプロジェクトで最初に見せる会話の数と、Show more 1 回で増やす数。 */
export const PROJECT_SESSIONS_SHOWN = 5;
export const PROJECT_SESSIONS_STEP = 10;

/**
 * プロジェクト内で見せる会話の数。最初は PROJECT_SESSIONS_SHOWN 件、`extra` は Show more で足した分。
 * 開いている会話 (`openIndex`) が範囲の外なら、それが見えるところまで広げる。
 */
export function shownSessionCount(total, extra = 0, openIndex = -1) {
  return Math.min(total, Math.max(PROJECT_SESSIONS_SHOWN + Math.max(0, extra), openIndex + 1));
}

/** 会話行のコンテキストメニューの選択肢。現在のプロジェクトは current: true。 */
export function moveChoices(projects = [], currentProject = null) {
  const current = str(currentProject);
  const list = (Array.isArray(projects) ? projects : []).filter((p) => p && str(p.name));
  return [
    ...list.map((p) => ({ project: p.name, label: str(p.label) || p.name, current: p.name === current })),
    { project: null, label: NO_PROJECT_TITLE, current: !current || !list.some((p) => p.name === current) },
  ];
}

const projectPosition = (project) => (
  typeof project?.position === "number" && Number.isFinite(project.position)
    ? project.position
    : Number.MAX_SAFE_INTEGER
);

const rowId = (row) => JSON.stringify([row?.conversation_key, row?.provider ?? null, row?.runtime_session_id ?? null]);

/**
 * 読み込んだページに、ページから漏れたプロジェクトの会話 (`projectRows`) を足す。
 * 漏れた会話はページのどの行よりも古いので、後ろに足せば新しい順のままになる。
 */
export function withProjectRows(sessions, projectRows = []) {
  const listed = new Set(sessions.map(rowId));
  const missing = projectRows.filter((row) => !listed.has(rowId(row)));
  return missing.length ? [...sessions, ...missing] : sessions;
}

/**
 * セッション一覧をプロジェクト単位にまとめる。
 * ピン留め・その他とも position 昇順 (同値は最新セッション時刻の降順) で、末尾に "No project" を置く。
 */
export function groupSessions(sessions = [], projects = []) {
  const projectList = Array.isArray(projects) ? projects.filter((p) => p && str(p.name)) : [];
  const buckets = new Map();
  for (const project of projectList) {
    buckets.set(project.name, { project, sessions: [], latest: -Infinity });
  }

  const unassigned = [];
  for (const session of Array.isArray(sessions) ? sessions : []) {
    if (!session) continue;
    const projectName = str(session.project);
    const bucket = projectName ? buckets.get(projectName) : null;
    if (!bucket) {
      unassigned.push(session);
      continue;
    }
    bucket.sessions.push(session);
    const ts = sessionTimestamp(session);
    if (ts > bucket.latest) bucket.latest = ts;
  }

  const pinned = [];
  const others = [];
  for (const bucket of buckets.values()) {
    (bucket.project.pinned ? pinned : others).push(bucket);
  }

  // 両セクションとも手動順 (position 昇順)。未ドラッグ (position 同値) は最新セッション時刻の降順、最後に名前。
  const byManualOrder = (a, b) => (
    projectPosition(a.project) - projectPosition(b.project)
    || (b.latest === a.latest ? 0 : (b.latest > a.latest ? 1 : -1))
    || compareText(a.project.name, b.project.name)
  );
  pinned.sort(byManualOrder);
  others.sort(byManualOrder);

  const toGroup = ({ project, sessions: list }) => ({
    project,
    title: str(project.label) || project.name,
    subtitle: projectSubtitle(project),
    sessions: list,
  });
  const unpinned = others.map(toGroup);

  if (unassigned.length > 0) {
    unpinned.push({ project: null, title: NO_PROJECT_TITLE, subtitle: null, sessions: unassigned });
  }
  return { pinned: pinned.map(toGroup), unpinned };
}

/** プロジェクトの既定値から新規チャット用の Partial<Selection> を組み立てる。 */
export function projectSelection(project) {
  if (!project || typeof project !== "object") return {};
  const selection = {};
  const projectName = str(project.name);
  if (projectName) selection.project = projectName;
  const place = str(project.place);
  if (place) selection.place = place;
  const folder = str(project.folder);
  if (folder) selection.folder = folder;
  const model = str(project.model);
  if (model) {
    selection.mode = "compose";
    selection.alias = null;
    selection.model = model;
    selection.effort = str(project.effort) || null;
  }
  const toolset = str(project.toolset);
  if (toolset) selection.toolset = toolset;
  const approval = str(project.approval);
  if (approval) selection.approval = approval;
  return selection;
}

/** 「折りたたみ」保存で "No project" グループを指す予約トークン (プロジェクト名と衝突しない制御文字入り)。 */
export const NO_PROJECT_KEY = "\u0000no-project";

/** 折りたたみ状態のキー: プロジェクト名、または "No project" の予約トークン。 */
export const collapseKey = (project) => (project?.name ? project.name : NO_PROJECT_KEY);

/** `names` から `from` 番目を取り出して最終位置 `to` へ移した新しい配列。範囲外は元の並びのまま。 */
export function reorderNames(names, from, to) {
  const list = Array.isArray(names) ? [...names] : [];
  if (!Number.isInteger(from) || !Number.isInteger(to)) return list;
  if (from < 0 || from >= list.length || to < 0 || to >= list.length) return list;
  const [moved] = list.splice(from, 1);
  list.splice(to, 0, moved);
  return list;
}

/**
 * ポインタ Y から挿入スロット (0..rects.length) を求める。スロット i は i 番目のグループの手前。
 * `rects` は同じセクションのグループの { top, bottom } (画面上の並び順)。
 */
export function dropSlot(rects, y) {
  let slot = 0;
  for (const rect of rects) {
    if (y > (rect.top + rect.bottom) / 2) slot += 1;
    else break;
  }
  return slot;
}

/** 挿入スロットを、`from` を抜いた後の最終インデックスへ直す。 */
export const slotToIndex = (from, slot) => (slot > from ? slot - 1 : slot);

/** セクション (最初の top 〜 最後の bottom に `margin` を足した範囲) の中にポインタ Y があるか。 */
export function withinSection(rects, y, margin = 24) {
  if (!rects.length) return false;
  return y >= rects[0].top - margin && y <= rects[rects.length - 1].bottom + margin;
}

/** リスト端に近いときの自動スクロール量 (px/フレーム)。上端は負、下端は正、それ以外は 0。 */
export function edgeScrollDelta(y, { top, bottom }, zone = 36, max = 14) {
  if (y < top + zone) return -Math.ceil(max * Math.min(1, (top + zone - y) / zone));
  if (y > bottom - zone) return Math.ceil(max * Math.min(1, (y - (bottom - zone)) / zone));
  return 0;
}

/** 新規プロジェクトの position: 未ピン留めの先頭 (最小 position の 1 つ前)。未ピン留めがなければ 0。 */
export function newProjectPosition(projects = []) {
  const positions = (Array.isArray(projects) ? projects : [])
    .filter((p) => p && !p.pinned)
    .map((p) => (typeof p.position === "number" && Number.isFinite(p.position) ? p.position : 0));
  return positions.length ? Math.min(...positions) - 1 : 0;
}

/** 並べ替えを楽観反映する: `names` に含まれるプロジェクトの position を 0..n-1 にする。 */
export function applyOrder(projects, names) {
  const order = new Map(names.map((name, index) => [name, index]));
  return projects.map((project) => (order.has(project.name) ? { ...project, position: order.get(project.name) } : project));
}
