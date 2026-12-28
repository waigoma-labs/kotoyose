// Thin wrapper over the existing admin API. Sends same-origin session cookies and CSRF header.

import { rememberListPath, takeEarly } from "./early.js";
import { t } from "./i18n.js";
import { createPollReader } from "./poll-reader.js";
import { keepsUnsaved } from "./unsaved.js";

// Requests that change something and have no answer yet: closing the window now would lose what becomes of them.
let writing = 0;
keepsUnsaved(() => writing > 0);

// Event views may render without a page context, so keep the most recently loaded catalog.
let latestComponentCatalog = null;
let hostSandbox = true;
/** Whether this Host can sandbox work at all; a Windows Host cannot. Known once the session is read. */
export const hostHasSandbox = () => hostSandbox;
/** The choices without `isolated` when this Host has no sandbox. A saved one stays visible as a stale choice. */
export const placementChoices = (choices, valueOf = (choice) => choice?.value ?? choice) =>
  (hostSandbox ? choices : choices.filter((choice) => valueOf(choice) !== "isolated"));
export const loadedComponentCatalog = () => latestComponentCatalog;

export class ApiError extends Error {
  constructor(status, message, data = null) {
    super(message);
    this.status = status;
    this.data = data;
  }
}

/** Encode one URL path (or hash route) segment: a name that may contain "/", spaces or "#". */
export function encodeSegment(value) {
  return encodeURIComponent(value);
}

const enc = encodeSegment;

/** Encode each segment of a relative path, keeping the "/" between them. */
export function encodePath(path) {
  return String(path).split("/").map(enc).join("/");
}

const encPath = encodePath;

function describeDetail(status, data) {
  const detail = data && data.detail;
  if (typeof detail === "string") return detail;
  if (Array.isArray(detail)) {
    return detail
      .map((item) => {
        const field = (item.loc || []).slice(1).join(".");
        return field ? `${field}: ${item.msg}` : item.msg;
      })
      .join("; ");
  }
  if (data && data.error && typeof data.error.message === "string") {
    return data.error.message;
  }
  return t`Request failed (${status})`;
}

function redirectToLogin() {
  const next = `${location.pathname}${location.search}${location.hash}`;
  location.assign(`/admin/login?next=${encodeURIComponent(next)}`);
}

async function sendFetch(method, path, { accept = "application/json", headers = {}, body = undefined, raw = undefined, binary = undefined, signal = null, redirectOnUnauthorized = true } = {}) {
  const init = {
    method,
    credentials: "same-origin",
    headers: { Accept: accept, "X-Kotoyose-Admin": "1", ...headers },
  };
  if (signal && typeof signal === "object") init.signal = signal;
  if (binary !== undefined) {
    init.headers["Content-Type"] = "application/octet-stream";
    init.body = binary;
  } else if (raw !== undefined) {
    init.headers["Content-Type"] = "application/json";
    init.body = raw;
  } else if (body !== undefined) {
    init.headers["Content-Type"] = "application/json";
    init.body = JSON.stringify(body);
  }
  let response;
  try {
    response = await ((method === "GET" && takeEarly(path)) || fetch(path, init));
  } catch (cause) {
    if (cause && cause.name === "AbortError") throw cause;
    throw new ApiError(0, t("Could not reach the server."));
  }
  if (response.status === 401) {
    if (redirectOnUnauthorized) redirectToLogin();
    throw new ApiError(401, t("Authentication required"));
  }
  return response;
}

async function parseJsonSafe(response) {
  const text = await response.text();
  if (!text) return null;
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

async function request(method, path, body, options = {}) {
  const write = method !== "GET" ? 1 : 0;
  writing += write;
  try {
    const response = await sendFetch(method, path, {
      body,
      raw: options.raw,
      binary: options.binary,
      signal: options.signal,
      redirectOnUnauthorized: options.redirectOnUnauthorized,
    });
    const data = await parseJsonSafe(response);
    if (!response.ok) throw new ApiError(response.status, describeDetail(response.status, data), data);
    return data;
  } finally {
    writing -= write;
  }
}

async function streamRequest(method, path, { headers = {}, body = undefined, signal = null } = {}) {
  const response = await sendFetch(method, path, {
    accept: "text/event-stream",
    headers,
    body,
    signal,
  });
  if (!response.ok) {
    const data = await parseJsonSafe(response);
    throw new ApiError(response.status, describeDetail(response.status, data), data);
  }
  return response;
}

/** Asks for `url` and drops the body: resolves when the server would send it, else throws the server's reason. */
async function checkAnswer(url) {
  const abort = new AbortController();
  const response = await sendFetch("GET", url, { accept: "*/*", signal: abort.signal });
  if (!response.ok) {
    const data = await parseJsonSafe(response);
    throw new ApiError(response.status, describeDetail(response.status, data), data);
  }
  abort.abort();
}

// The chat asks for these three together every few seconds; asked for in one go they are one request.
const poll = createPollReader({
  one: {
    summary: () => request("GET", "/admin/chat/agents"),
    agents: (key) => request("GET", `/admin/chat/conversation-agents/${enc(key)}`),
    queue: (key) => request("GET", `/admin/chat/queue/${enc(key)}`),
  },
  all: (key) => request("GET", `/admin/chat/poll/${enc(key)}`),
});

export const api = {
  session: async () => {
    const session = await request("GET", "/admin/session");
    hostSandbox = session?.sandbox !== false;
    return session;
  },
  logout: () => request("POST", "/admin/logout"),
  reloadConfig: () => request("POST", "/admin/reload"),
  config: () => request("GET", "/admin/config"),
  tools: () => request("GET", "/admin/tools"),
  machine: () => request("GET", "/admin/machine"),
  setup: () => request("GET", "/admin/setup"),
  installTool: (provider) => request("POST", `/admin/setup/${encodeSegment(provider)}/install`),
  hostUpdate: (options) => request("GET", "/admin/host-update", undefined, options),
  hostUpdateCheck: () => request("POST", "/admin/host-update/check"),
  hostUpdateDownload: () => request("POST", "/admin/host-update/download"),
  hostUpdateApply: (interrupt = false) => request("POST", "/admin/host-update/apply", { interrupt }),
  hostUpdateCancel: () => request("POST", "/admin/host-update/cancel"),
  hostRestart: (interrupt = false) => request("POST", "/admin/host-update/restart", { interrupt }),
  poolState: () => request("GET", "/admin/pools/state"),
  apiKeys: () => request("GET", "/admin/api-keys"),
  clients: () => request("GET", "/admin/clients"),
  stats: () => request("GET", "/admin/stats"),
  children: () => request("GET", "/admin/children"),
  childUpdates: () => request("GET", "/admin/child-updates"),
  childUpdatesFetch: () => request("POST", "/admin/child-updates/fetch"),
  updateChildApp: (name) => request("POST", `/admin/children/${enc(name)}/update`, {}),
  updateAllChildApps: () => request("POST", "/admin/child-updates/apply", {}),
  secrets: () => request("GET", "/admin/secrets"),
  providerDeclarations: () => request("GET", "/admin/provider-declarations"),
  refreshAllConnections: ({ async: asyncMode = false } = {}) =>
    request("POST", asyncMode ? "/admin/connections/refresh?async=1" : "/admin/connections/refresh", {}),
  /** Makes a folder on this machine, where `browse` may look. */
  createFolder: (path) => request("POST", "/admin/browse", { path }),
  browse: (path) => request("GET", path ? `/admin/browse?path=${enc(path)}` : "/admin/browse"),
  skillLimits: () => request("GET", "/admin/settings/skill-limits"),
  saveSkillLimits: (limits) => request("PUT", "/admin/settings/skill-limits", limits),
  turnTimeout: () => request("GET", "/admin/settings/turn-timeout"),
  saveTurnTimeout: (body) => request("PUT", "/admin/settings/turn-timeout", body),
  autoWakeSettings: () => request("GET", "/admin/settings/auto-wake"),
  saveAutoWakeSettings: (body) => request("PUT", "/admin/settings/auto-wake", body),
  resumeSettings: () => request("GET", "/admin/settings/resume-after-restart"),
  limitResumeSettings: () => request("GET", "/admin/settings/resume-after-limit"),
  saveLimitResumeSettings: (body) => request("PUT", "/admin/settings/resume-after-limit", body),
  saveResumeSettings: (body) => request("PUT", "/admin/settings/resume-after-restart", body),
  password: () => request("GET", "/admin/password"),
  savePassword: (body) => request("PUT", "/admin/password", body),
  storageSettings: () => request("GET", "/admin/settings/storage"),
  /** `{ kind: "sqlite"|"postgres"|null, url, copy }`; null cancels the planned switch. */
  planStorage: (body) => request("PUT", "/admin/settings/storage", body),
  backUpStorage: () => request("POST", "/admin/settings/storage/backup"),
  childAutoSettings: () => request("GET", "/admin/settings/child-auto-connections"),
  saveChildAutoSettings: (body) => request("PUT", "/admin/settings/child-auto-connections", body),
  usageWindows: () => request("GET", "/admin/settings/usage-windows"),
  saveUsageWindows: (connections) => request("PUT", "/admin/settings/usage-windows", { connections }),
  startUsageWindow: (name) => request("POST", `/admin/settings/usage-windows/${enc(name)}/start`, {}),
  sourceInspectionSettings: () => request("GET", "/admin/settings/source-inspection"),
  saveSourceInspectionSettings: (body) => request("PUT", "/admin/settings/source-inspection", body),
  titleGenerationSettings: () => request("GET", "/admin/settings/title-generation"),
  saveTitleGenerationSettings: (body) => request("PUT", "/admin/settings/title-generation", body),
  approvalJudgeSettings: () => request("GET", "/admin/settings/approval-judge"),
  saveApprovalJudgeSettings: (body) => request("PUT", "/admin/settings/approval-judge", body),
  saveProviderOrder: (providerOrder) => request("PUT", "/admin/settings/provider-order", { provider_order: providerOrder }),
  /** `quotaOf` names a connection whose quota is read even when it is kept off the Dashboard (the Chat's meter). */
  connections: ({ cached = false, quotaOf = null } = {}) => {
    const query = [cached && "cached=1", quotaOf && `quota_of=${enc(quotaOf)}`].filter(Boolean).join("&");
    return request("GET", `/admin/connections${query ? `?${query}` : ""}`);
  },
  putConnection: (name, body) => request("PUT", `/admin/connections/${enc(name)}`, body),
  deleteConnection: (name) => request("DELETE", `/admin/connections/${enc(name)}`),
  aliases: () => request("GET", "/admin/aliases"),
  putAlias: (name, body) => request("PUT", `/admin/aliases/${enc(name)}`, body),
  deleteAlias: (name) => request("DELETE", `/admin/aliases/${enc(name)}`),
  componentsCatalog: async () => {
    const catalog = await request("GET", "/admin/components/catalog");
    latestComponentCatalog = catalog;
    return catalog;
  },
  models: () => request("GET", "/admin/models"),
  putModel: (ref, body) => request("PUT", `/admin/models/${enc(ref)}`, body),
  deleteModel: (ref) => request("DELETE", `/admin/models/${enc(ref)}`),
  refreshModels: () => request("POST", "/admin/models/refresh"),
  toolsets: () => request("GET", "/admin/toolsets"),
  putToolset: (name, body) => request("PUT", `/admin/toolsets/${enc(name)}`, body),
  deleteToolset: (name) => request("DELETE", `/admin/toolsets/${enc(name)}`),
  places: () => request("GET", "/admin/places"),
  putPlace: (name, body) => request("PUT", `/admin/places/${enc(name)}`, body),
  deletePlace: (name) => request("DELETE", `/admin/places/${enc(name)}`),
  projects: () => request("GET", "/admin/projects"),
  putProject: (name, body) => request("PUT", `/admin/projects/${enc(name)}`, body),
  reorderProjects: (names) => request("PUT", "/admin/project-order", { names }),
  deleteProject: (name) => request("DELETE", `/admin/projects/${enc(name)}`),
  tags: () => request("GET", "/admin/tags"),
  putTags: (kind, name, tags) => request("PUT", `/admin/tags/${enc(kind)}/${enc(name)}`, { tags }),
  childHomeFolders: (name, path = null) =>
    request("GET", `/admin/children/${enc(name)}/home-folders${path ? `?path=${enc(path)}` : ""}`),
  placeFolders: (place, path = null) =>
    request("GET", path ? `/admin/places/${enc(place)}/folders?path=${enc(path)}` : `/admin/places/${enc(place)}/folders`),
  createPlaceFolder: (place, path) => request("POST", `/admin/places/${enc(place)}/folders`, { path }),
  /** One file of a place (read-only; the server limits it to the place's folders and cuts it at 1 MiB). */
  placeFile: (place, path) => request("GET", `/admin/places/${enc(place)}/file?path=${enc(path)}`),
  /** The address that saves one file of a place; the server always sends it as an attachment. */
  placeFileDownloadUrl: (place, path) => `/admin/places/${enc(place)}/file/download?path=${enc(path)}`,
  /** The address that shows one PNG, JPEG, GIF or WebP of a place; the server refuses any other content. */
  placeFileImageUrl: (place, path) => `/admin/places/${enc(place)}/file/image?path=${enc(path)}`,
  /** Resolves when the file can be saved, so a refusal is never saved as if it were the file. */
  checkPlaceFileDownload: (place, path) => checkAnswer(api.placeFileDownloadUrl(place, path)),
  /** Rejects with the reason an image was not shown (an `<img>` does not tell). */
  checkPlaceFileImage: (place, path) => checkAnswer(api.placeFileImageUrl(place, path)),
  // Attached files, sent in chunks. `body` is `{name, size}` plus exactly one of `place` and `alias`.
  createFile: (body) => request("POST", "/admin/files", body),
  putFileContent: (id, offset, bytes, { signal } = {}) =>
    request("PUT", `/admin/files/${enc(id)}/content?offset=${Number(offset)}`, undefined, { binary: bytes, signal }),
  deliverFile: (id) => request("POST", `/admin/files/${enc(id)}/deliver`),
  /** `copy` (`{size, sha256}`) only for a file the desktop app placed itself. */
  completeFile: (id, copy) => request("POST", `/admin/files/${enc(id)}/complete`, copy),
  fileStatus: (id) => request("GET", `/admin/files/${enc(id)}`),
  /** Only for a file no message has taken: one that was sent goes with its conversation. */
  deleteFile: (id) => request("DELETE", `/admin/files/${enc(id)}`),
  recentFolders: (place) => request("GET", `/admin/places/${enc(place)}/folders/recent`),
  pools: () => request("GET", "/admin/pools"),
  putPool: (name, body) => request("PUT", `/admin/pools/${enc(name)}`, body),
  deletePool: (name) => request("DELETE", `/admin/pools/${enc(name)}`),
  mcps: () => request("GET", "/admin/mcps"),
  putMcp: (name, body) => request("PUT", `/admin/mcps/${enc(name)}`, body),
  deleteMcp: (name) => request("DELETE", `/admin/mcps/${enc(name)}`),
  prompts: () => request("GET", "/admin/prompts"),
  putPrompt: (name, body) => request("PUT", `/admin/prompts/${enc(name)}`, body),
  deletePrompt: (name) => request("DELETE", `/admin/prompts/${enc(name)}`),
  skills: () => request("GET", "/admin/skills"),
  putSkill: (name, body) => request("PUT", `/admin/skills/${enc(name)}`, body),
  deleteSkill: (name) => request("DELETE", `/admin/skills/${enc(name)}`),
  // Cached connection state of every MCP server (older backends answer 404), and a re-check of all or some.
  mcpStatus: () => request("GET", "/admin/mcps/status"),
  refreshMcpStatus: (names = null) => request("POST", "/admin/mcps/status/refresh", names ? { names } : {}),
  renameMcp: (name, next) => request("POST", `/admin/mcps/${enc(name)}/rename`, { name: next }),
  // Check a definition from the form without saving it; `name` (the saved name, null for a new server) lets the
  // server fill in masked values it already stores.
  checkMcpDraft: (name, server) => request("POST", "/admin/mcps/check", { name: name ?? null, server }),
  // `keys`: [{ section: "headers"|"env", key }] — only these direct values move.
  moveMcpSecrets: (name, keys) => request("POST", `/admin/mcps/${enc(name)}/move-secrets`, { keys }),
  // Library documents. `kind` is "prompts" or "skills"; a skill file path keeps its "/" separators.
  libraryList: (kind) => request("GET", `/admin/library/${enc(kind)}`),
  libraryEntry: (kind, name) => request("GET", `/admin/library/${enc(kind)}/${enc(name)}`),
  putLibraryContent: (kind, name, content) => request("PUT", `/admin/library/${enc(kind)}/${enc(name)}/content`, { content }),
  importLibraryEntry: (kind, name) => request("POST", `/admin/library/${enc(kind)}/${enc(name)}/import`, {}),
  renameLibraryEntry: (kind, name, next) => request("POST", `/admin/library/${enc(kind)}/${enc(name)}/rename`, { name: next }),
  skillFile: (name, path) => request("GET", `/admin/library/skills/${enc(name)}/files/${encPath(path)}`),
  putSkillFile: (name, path, content) => request("PUT", `/admin/library/skills/${enc(name)}/files/${encPath(path)}`, { content }),
  deleteSkillFile: (name, path) => request("DELETE", `/admin/library/skills/${enc(name)}/files/${encPath(path)}`),
  putClient: (name, body) => request("PUT", `/admin/clients/${enc(name)}`, body),
  deleteClient: (name) => request("DELETE", `/admin/clients/${enc(name)}`),
  /** `connection` is one that is not saved yet: the Host saves it once the sign-in works. */
  startConnectionLogin: (id, connection = null) => request("POST", `/admin/connections/${enc(id)}/login`, connection ? { connection } : {}),
  /** Whether a connection that is not saved yet works (`auth`); nothing is saved. */
  checkConnection: (name, connection) => request("POST", `/admin/connections/${enc(name)}/check`, connection),
  pollConnectionLogin: (id, sessionId) => request("GET", `/admin/connections/${enc(id)}/login/${enc(sessionId)}`),
  submitConnectionLoginCode: (id, sessionId, code) => request("POST", `/admin/connections/${enc(id)}/login/${enc(sessionId)}/code`, { code }),
  cancelConnectionLogin: (id, sessionId) => request("DELETE", `/admin/connections/${enc(id)}/login/${enc(sessionId)}`),
  providerPresets: () => request("GET", "/admin/providers/presets"),
  probeConnection: (name) => request("POST", `/admin/connections/${enc(name)}/probe`, {}),
  refreshConnection: (name) => request("POST", `/admin/connections/${enc(name)}/refresh`, {}),
  revokeApiKey: (name) => request("POST", `/admin/api-keys/${enc(name)}/revoke`, {}),
  childStatus: (name) => request("POST", `/admin/children/${enc(name)}/status`, {}),
  pushChildDeclarations: (name) => request("POST", `/admin/children/${enc(name)}/push-declarations`, {}),
  recreateChildAuto: (name) => request("POST", `/admin/children/${enc(name)}/auto/recreate`, {}),
  childEnrollmentDefaults: () => request("GET", "/admin/children/enrollment"),
  /** Opens a port for children from the next start, where the Host keeps its settings in a file. */
  enableChildListener: () => request("POST", "/admin/children/enrollment", {}),
  enrollChild: (name, address) => request("POST", "/admin/children/enroll", { name, ...(address ? { address } : {}) }),
  deleteChild: (name, { purge = false } = {}) => request("DELETE", `/admin/children/${enc(name)}${purge ? "?purge=1" : ""}`),
  collectChildSessions: (name, body) => request("POST", `/admin/children/${enc(name)}/collect`, body),
  runImport: (body) => request("POST", "/admin/imports/run", body),
  collectHostSessions: (body) => request("POST", "/admin/imports/collect", body),
  createApiKey: (name, client) => request("POST", "/admin/api-keys", { name, client }),
  deleteApiKey: (name) => request("DELETE", `/admin/api-keys/${enc(name)}`),
  interactions: (limit = 100, { includeSubagents = false } = {}) => {
    const params = new URLSearchParams({ limit: String(Number(limit)) });
    if (includeSubagents) params.set("include_subagents", "true");
    return request("GET", `/admin/interactions?${params}`);
  },
  interaction: (id) => request("GET", `/admin/interactions/${enc(id)}`),
  interactionEvents: (id, afterSeq = -1) => request("GET", `/admin/interactions/${enc(id)}/events?after_seq=${Number(afterSeq)}`),
  sessions: (limit = 100, offset = 0, {
    includeSubagents = false, q = "", kind = "all", source = "all", autoOwners = [], autoAliases = [],
    perProject = 0,
  } = {}) => {
    const params = new URLSearchParams({ limit: String(Number(limit)), offset: String(Number(offset)) });
    if (includeSubagents) params.set("include_subagents", "true");
    // Also answers with `project_items`: the newest chats of each project, however far down the list they are.
    if (perProject) params.set("per_project", String(perProject));
    if (q && q.trim()) params.set("q", q.trim());
    if (kind && kind !== "all") params.set("kind", kind);
    if (source && source !== "all") params.set("source", source);
    // The rules only change the Mine/Automated split, so All never carries them.
    if (kind === "mine" || kind === "auto") {
      if (autoOwners?.length) params.set("auto_owners", autoOwners.join(","));
      if (autoAliases?.length) params.set("auto_aliases", autoAliases.join(","));
    }
    const path = `/admin/sessions?${params.toString()}`;
    if (!Number(offset) && !params.has("q")) rememberListPath(path);
    return request("GET", path);
  },
  sessionFacets: ({ includeSubagents = false } = {}) =>
    request("GET", `/admin/session-facets${includeSubagents ? "?include_subagents=true" : ""}`),
  setSessionTitle: (conversationKey, title) => request("PUT", "/admin/sessions/title", { conversation_key: conversationKey, title }),
  putSessionSettings: (body) => request("PUT", "/admin/sessions/settings", body),
  deleteSession: (conversationKey) => request("DELETE", `/admin/sessions/${enc(conversationKey)}`),
  // `limit` (1-200) returns only the newest turns; `before` (a turn id) the page that lies before that turn.
  sessionDetail(conversationKey, { runtimeSessionId = null, provider = null, includeSubagents = false, limit = null, before = null } = {}) {
    const params = new URLSearchParams();
    if (limit != null) params.set("limit", String(limit));
    if (before != null) params.set("before", String(before));
    if (runtimeSessionId) params.set("runtime_session_id", runtimeSessionId);
    if (provider) params.set("provider", provider);
    if (includeSubagents) params.set("include_subagents", "true");
    const suffix = params.toString() ? `?${params.toString()}` : "";
    return request("GET", `/admin/sessions/${enc(conversationKey)}${suffix}`);
  },
  handoffPreview: (body) => request("POST", "/admin/sessions/handoff-preview", body),
  handoffTail: (key) => request("GET", `/admin/session-handoffs/tail?conversation_key=${enc(key)}`),
  continueSession: (body) => request("POST", "/admin/sessions/continue", body),
  hourlyStats: (hours = 24) => request("GET", `/admin/stats/hourly?hours=${Number(hours)}`),
  putSecret: (name, value, purpose = "") => request("PUT", `/admin/secrets/${enc(name)}`, { value, purpose }),
  deleteSecret: (name) => request("DELETE", `/admin/secrets/${enc(name)}`),
  installBundledProviderDeclaration: (id) => request("POST", `/admin/provider-declarations/bundled/${enc(id)}`),
  uploadProviderDeclaration: (bytes) => request("POST", "/admin/provider-declarations", undefined, { raw: bytes }),
  bumpProviderDeclarationVersion: (id, payload) => request("POST", `/admin/provider-declarations/${enc(id)}/bump-version`, payload),
  deleteProviderDeclaration: (id) => request("DELETE", `/admin/provider-declarations/${enc(id)}`),
  decideChatApproval: (requestId, decision, answers) => request("POST", `/admin/chat/approvals/${enc(requestId)}`, answers ? { decision, answers } : { decision }),
  conversationAgents: (key) => poll.read("agents", key),
  agentsSummary: () => poll.read("summary"),
  cancelAgent: (taskId) => request("POST", `/admin/chat/agents/${enc(taskId)}/cancel`),
  // 会話のバックグラウンドのコマンド (agent が start_command で始めたもの)。一覧と取消だけ。
  chatCommands: (key) => request("GET", `/admin/chat/commands/${enc(key)}`),
  cancelChatCommand: (key, id) => request("POST", `/admin/chat/commands/${enc(key)}/${enc(id)}/cancel`),
  // 会話ごとのやることメモ。書き込みの応答も、更新後の全体 ({ items, open })。
  chatMemo: (key) => request("GET", `/admin/chat/memo/${enc(key)}`),
  addMemoItem: (key, item) => request("POST", `/admin/chat/memo/${enc(key)}`, item),
  updateMemoItem: (key, id, change) => request("PATCH", `/admin/chat/memo/${enc(key)}/${enc(id)}`, change),
  deleteMemoItem: (key, id) => request("DELETE", `/admin/chat/memo/${enc(key)}/${enc(id)}`),
  clearDoneMemo: (key) => request("DELETE", `/admin/chat/memo/${enc(key)}/done`),
  // サイドチャット (会話の文脈を引き継ぎ、道具なしで答える別の会話)。`key` は元の会話。質問の応答は SSE。
  sideChat: (key) => request("GET", `/admin/chat/side/${enc(key)}`),
  askSideChat: (key, body, { signal = null } = {}) =>
    streamRequest("POST", `/admin/chat/side/${enc(key)}`, { headers: { "X-Kotoyose-Events": "1" }, body, signal }),
  deleteSideChat: (key) => request("DELETE", `/admin/chat/side/${enc(key)}`),
  // 委譲の子の承認を、判断役・親 agent・利用者のどの段が決めたかの記録 (新しい順)。`conversation` は子・親どちらのキーにも当たる。
  approvalDecisions: ({ conversation, task, limit } = {}) => {
    const query = new URLSearchParams();
    if (conversation) query.set("conversation", conversation);
    if (task) query.set("task", task);
    if (limit) query.set("limit", String(limit));
    const text = query.toString();
    return request("GET", `/admin/approval-decisions${text ? `?${text}` : ""}`);
  },
  chatTurns: () => request("GET", "/admin/chat/turns"),
  // 実行中に積んだ追加メッセージ (Host に保存)。POST は会話が空いていれば 409 `idle` (積まない)。
  chatQueue: (key) => poll.read("queue", key),
  enqueueChatMessage: (key, content, settings, files) =>
    request("POST", `/admin/chat/queue/${enc(key)}`, { content, settings, ...(files?.length ? { files } : {}) }),
  editQueuedMessage: (key, id, text) => request("PATCH", `/admin/chat/queue/${enc(key)}/${Number(id)}`, { text }),
  deleteQueuedMessage: (key, id) => request("DELETE", `/admin/chat/queue/${enc(key)}/${Number(id)}`),
  clearChatQueue: (key) => request("DELETE", `/admin/chat/queue/${enc(key)}`),
  sendQueueNow: (key) => request("POST", `/admin/chat/queue/${enc(key)}/send-now`),
  // action: "wait" | "now" | "cancel". What waits is `limit` in the queue's answer.
  actOnChatLimit: (key, action) => request("POST", `/admin/chat/limit/${enc(key)}`, { action }),
  steerChatTurn: (turnId, body) => request("POST", `/admin/chat/turns/${enc(turnId)}/steer`, body),
  // まだモデルに渡っていない途中指示を取り下げる。200 は `{ withdrawn, text }`。
  withdrawSteer: (turnId, steerId) => request("DELETE", `/admin/chat/turns/${enc(turnId)}/steer/${enc(steerId)}`),
  // Web Push: the Host's public key and the registered devices. Neither endpoints nor keys come back.
  webPushKey: () => request("GET", "/admin/push/key"),
  webPushDevices: (options) => request("GET", "/admin/push/subscriptions", undefined, options),
  webPushSubscribe: (subscription) => request("POST", "/admin/push/subscriptions", subscription),
  webPushRemove: (id, options) => request("DELETE", `/admin/push/subscriptions/${enc(id)}`, undefined, options),
  webPushTest: (id) => request("POST", `/admin/push/subscriptions/${enc(id)}/test`),
  // Background reads and writes of the read position: a lapsed session must not pull the page to the login screen.
  chatAttention: (options) => request("GET", "/admin/chat/attention", undefined, options),
  markChatSeen: (conversationKey, interactionId, options) =>
    request("POST", "/admin/chat/seen", { conversation_key: conversationKey, interaction_id: interactionId }, options),
  attachTurn: (turnId, afterSeq = -1, signal = null) => {
    const seq = Number.isFinite(Number(afterSeq)) ? Number(afterSeq) : -1;
    return streamRequest("GET", `/admin/chat/turns/${enc(turnId)}/events?after_seq=${seq}`, { signal });
  },
  cancelTurn: (turnId, origin) => request("POST", `/admin/chat/turns/${enc(turnId)}/cancel`, origin),
  chatStream(body, { conversationKey = null, events = true, approvals = true, signal = null } = {}) {
    const headers = { "X-Kotoyose-Detach": "1" };
    if (conversationKey) headers["X-Conversation-Key"] = conversationKey;
    if (events) headers["X-Kotoyose-Events"] = "1";
    if (approvals) headers["X-Kotoyose-Approvals"] = "1";
    return streamRequest("POST", "/admin/chat/completions", { headers, body, signal });
  },
  // Sources: imported skills, plugins, MCP drafts, and declared MCP origins.
  sources: () => request("GET", "/admin/sources"),
  sourceCatalog: (location) => request("POST", "/admin/sources/catalog", { location }),
  previewSource: (origin, sourceId = null) =>
    request("POST", "/admin/sources/preview", sourceId ? { origin, source_id: sourceId } : { origin }),
  inspectImportedSource: (id, ask) => request("POST", `/admin/sources/${enc(id)}/inspect`, ask),
  inspectSource: (origin, resolved, ask) => request("POST", "/admin/sources/inspect", { origin, resolved, ...ask }),
  installSource: (body) => request("POST", "/admin/sources", body),
  updateSource: (id, body) => request("POST", `/admin/sources/${enc(id)}/update`, body),
  checkSource: (id) => request("POST", `/admin/sources/${enc(id)}/check`, {}),
  checkAllSources: () => request("POST", "/admin/sources/check", {}),
  sourcesGithubToken: () => request("GET", "/admin/settings/sources-github-token"),
  saveSourcesGithubToken: (secret) => request("PUT", "/admin/settings/sources-github-token", { secret: secret || null }),
  forgetSource: (id, { deleteItems = false } = {}) =>
    request("DELETE", `/admin/sources/${enc(id)}${deleteItems ? "?delete_items=true" : ""}`),
  enableMcpDraft: (id, draft, name = null) =>
    request("POST", `/admin/sources/${enc(id)}/drafts/${enc(draft)}/enable`, name ? { name } : {}),
  discardMcpDraft: (id, draft) => request("DELETE", `/admin/sources/${enc(id)}/drafts/${enc(draft)}`),
  putMcpOrigin: (name, origin) => request("PUT", `/admin/mcp-origins/${enc(name)}`, { origin }),
  deleteMcpOrigin: (name) => request("DELETE", `/admin/mcp-origins/${enc(name)}`),
};
