// API キー接続のフォーム状態と「Keys」表の計算。DOM には触れない。

import { t } from "../../core/i18n.js";

export const DEFAULT_KEY_NAME = "default";

/** Secret 名と同じ規則 (domain の valid_secret_name) に、cooldown のキーの区切り `#` `|` の禁止を足したもの。 */
export function validKeyName(name) {
  const text = String(name ?? "");
  return text.trim() !== "" && text.length <= 128 && !/[/\\#|]/.test(text) && !text.includes("..");
}

const bareSecret = (reference) => String(reference || "").replace(/^secret:/, "");

/** 選択肢にない保存済みの参照 (`env:NAME` / `secret:name`) の表示名。 */
export function staleReferenceLabel(reference) {
  const text = String(reference || "");
  return text.startsWith("env:") ? `env: ${text.slice(4)}` : t`${bareSecret(text)} (not set)`;
}

/**
 * 保存済みの auth から、編集用の行 `{name, secret, env}` を作る。`keys` があればそれ、なければ 1 本の接続を `default` の 1 行として扱う。
 * `secret` は Secret の参照 (保存された形のまま)、空なら環境変数 `env` を使う。
 */
export function keyRowsFromAuth(auth) {
  if (Array.isArray(auth?.keys) && auth.keys.length) {
    return auth.keys.map((key) => ({ name: key.name || "", secret: key.secret || "", env: key.env || "" }));
  }
  const secret = auth?.secret || "";
  const env = secret.startsWith("env:") ? secret.slice(4) : auth?.env || "";
  return [{ name: DEFAULT_KEY_NAME, secret: secret.startsWith("env:") ? "" : secret, env }];
}

/** 送信用の `auth.keys` の要素。Secret があれば secret、なければ env。 */
export function keyRowToWire(row) {
  const name = String(row.name || "").trim();
  return row.secret ? { name, secret: row.secret } : { name, env: String(row.env || "").trim() };
}

/** 複数キーの入力を検証する。問題がなければ null、あれば英語のメッセージ。 */
export function validateKeyRows(rows) {
  if (!rows.length) return t("Add at least one key.");
  const seen = new Set();
  for (const [index, row] of rows.entries()) {
    const name = String(row.name || "").trim();
    const where = t`Key ${index + 1}`;
    if (!name) return t`${where} needs a name.`;
    if (!validKeyName(name)) return t`${where}: "${name}" is not a valid key name.`;
    if (seen.has(name)) return t`Key names must be unique ("${name}" is used twice).`;
    seen.add(name);
    if (!row.secret && !String(row.env || "").trim()) return t`${where} ("${name}") needs a secret or an environment variable.`;
  }
  return null;
}

/**
 * 1 本→複数の切り替えの行。先頭の行だけ今の単一キーの設定に合わせ、2 本目以降は前の複数キーの行を残す
 * (複数 → 1 本 → 複数と戻しても、2 本目以降が消えない)。
 */
export function seedKeyRows(secret, env, previous = []) {
  const first = { name: previous[0]?.name || DEFAULT_KEY_NAME, secret: secret || "", env: secret ? "" : env || "" };
  return [first, ...previous.slice(1)];
}

/** 複数→1 本へ戻すときに使う先頭の行。 */
export function firstKeyRow(rows) {
  const row = rows[0];
  return row ? { secret: row.secret || "", env: row.secret ? "" : row.env || "" } : { secret: "", env: "" };
}

/** プリセットの `secret_hint` に一致する Secret 名 (なければ ""、新しい名前を勝手に作らない)。 */
export function presetSecret(preset, secrets) {
  const hint = preset?.secret_hint;
  return hint && secrets.some((secret) => secret.name === hint) ? hint : "";
}

/** プリセット選択後の注記。推奨の Secret がまだなければその名前を示す。 */
export function presetNote(preset, secrets) {
  const hint = preset?.secret_hint;
  return {
    text: preset?.note || "",
    docs: preset?.docs || "",
    suggestedSecret: hint && !presetSecret(preset, secrets) ? hint : "",
  };
}

/** プリセットを選んだときに入れる値。環境変数は許可リストのキーだけ。 */
export function presetFields(preset, allowlist = []) {
  const allowed = new Set(allowlist);
  const env = Object.fromEntries(Object.entries(preset?.env || {}).filter(([key]) => !allowed.size || allowed.has(key)));
  return {
    driver: preset.driver, provider: preset.provider, baseUrl: preset.base_url, secretHint: preset.secret_hint || "",
    env, note: preset.note || "", docs: preset.docs || "",
  };
}

/** 接続の `claude_env` (オブジェクト) を編集用の行にする。 */
export function claudeEnvRows(env) {
  return Object.entries(env || {}).map(([key, value]) => ({ key, value: String(value) }));
}

/** 行から送る env を作り、問題があれば `{error}`。許可リスト外・重複・4 KiB 超は弾く。 */
export function claudeEnvFromRows(rows, allowlist) {
  const out = {};
  for (const { key, value } of rows) {
    if (!key) continue;
    if (allowlist?.length && !allowlist.includes(key)) return { error: t`${key} is not an allowed environment variable.` };
    if (Object.hasOwn(out, key)) return { error: t`${key} is set twice.` };
    if (String(value).includes("\0")) return { error: t`${key} contains an invalid character.` };
    if (new TextEncoder().encode(String(value)).length > 4096) return { error: t`${key} is longer than 4 KiB.` };
    out[key] = String(value);
  }
  return { env: out };
}

const money = (value) => `$${Number(value).toFixed(2)}`;
const plain = (value) => Number(value.toFixed(2)).toLocaleString("en-US");

const WINDOWS = {
  requests_day: { label: t("requests today"), format: plain },
  tokens_minute: { label: t("tokens / min"), format: plain },
  requests: { label: t("requests"), format: plain },
  tokens: { label: t("tokens"), format: plain },
  credits: { label: t("credits"), format: money },
  free_requests_day: { label: t("free requests"), format: plain },
  usage_daily: { label: t("used today"), format: money },
};

/** 残量の窓 1 件を 1 行の文にする。例: "requests today 812/1000"、"credits $3.20/$5.00"。 */
export function windowText(window) {
  const spec = WINDOWS[window.name] || { label: String(window.name || "").replaceAll("_", " "), format: plain };
  const { remaining, limit, used } = window;
  const known = (value) => typeof value === "number" && Number.isFinite(value);
  if (known(remaining)) {
    return `${spec.label} ${spec.format(remaining)}${known(limit) ? `/${spec.format(limit)}` : t(" left")}`;
  }
  if (known(used)) return `${spec.label} ${spec.format(used)}${known(limit) ? t`/${spec.format(limit)} used` : ""}`;
  return t`${spec.label} not reported`;
}

/** 回復の目安 (日時は呼び出し側が整える。ここでは resets_text があればそれ)。 */
export function windowReset(window) {
  return window.resets_text ? t`resets ${window.resets_text}` : "";
}

const STATUS_TONES = { ok: ["positive", "OK"], rejected: ["negative", t("Rejected")], unknown: ["", t("Unknown")] };

/** 表の 1 行の表示用データ。`now` は cooldown の期限切れ判定用 (ミリ秒)。 */
export function keyTableRow(row, now = Date.now()) {
  let [tone, label] = STATUS_TONES[row.status] || STATUS_TONES.unknown;
  const cooldowns = (row.cooldowns || [])
    .filter((item) => !(Date.parse(item.until) <= now))
    .map((item) => ({ model: item.model === "*" ? null : item.model, until: item.until, reason: item.reason || "" }));
  // キー全体の休止 (`*`) 中は、拒否されていない限り「Cooling down」を出す。
  if (row.status !== "rejected" && cooldowns.some((item) => item.model === null)) [tone, label] = ["warning", t("Cooling down")];
  const windows = (row.windows || []).map((window) => ({ text: windowText(window), reset: windowReset(window), resetsAt: window.resets_at || null }));
  return {
    name: row.name, tone, status: label, cooldowns, windows,
    updatedAt: row.updated_at || null, freeTier: row.is_free_tier === true,
    // 窓がないときの文言。
    notReported: windows.length === 0,
  };
}

/** 表を出す対象か (API キー接続で、状態の行を持つ)。 */
export function keyTableRows(conn, now = Date.now()) {
  return Array.isArray(conn?.keys) && conn.keys.length ? conn.keys.map((row) => keyTableRow(row, now)) : null;
}

/** 接続の保存済み設定 (config.connections[id]) の auth と claude_env。画面の行 (`keys` は状態の表) と区別して読む。 */
export function savedConnection(conn, config) {
  const saved = config?.connections?.[conn?.id];
  return {
    auth: saved?.auth || conn?.auth || {},
    claudeEnv: conn?.claude_env || (saved?.driver === "claude" ? saved.env : null) || {},
  };
}

/** 保存済みの Secret 参照の選択肢 (保存形のまま残し、未設定なら注記)。 */
export function secretOptions(secrets, references = []) {
  const refs = new Map(references.filter(Boolean).map((reference) => [bareSecret(reference), reference]));
  return secrets.map(({ name, set }) => ({
    value: refs.get(name) ?? name,
    label: set === false ? t`${name} (not set)` : name,
  }));
}
