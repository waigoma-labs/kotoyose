// 接続フォームの入力から、保存 API へ送る本文を作る。DOM には触れない。
import { bridgeAuth } from "./bridge-model.js";
import { claudeEnvFromRows, keyRowToWire } from "./keys-model.js";

const optional = (value) => String(value ?? "").trim() || null;

/** API キー接続の auth。複数キーなら keys、1 本なら secret か env (保存済みの env は同じ Secret のままなら残す)。 */
export function keyAuthBody(fields, savedAuth = {}) {
  const baseUrl = optional(fields.baseUrl);
  if (fields.keyMode === "multiple") {
    return { kind: "api_key", keys: fields.keyRows.map(keyRowToWire), base_url: baseUrl };
  }
  const reference = fields.secret || null;
  const fallback = reference === savedAuth.secret ? savedAuth.env : undefined;
  return {
    kind: "api_key", secret: reference,
    ...(!reference ? { env: optional(fields.env) } : fallback != null ? { env: fallback } : {}),
    base_url: baseUrl,
  };
}

/** claude driver の API キー・bridge 接続だけが追加の env を持つ。それ以外は欄ごと送らない。 */
export function claudeEnvBody(fields) {
  return (fields.kind === "api_key" || fields.kind === "bridge") && fields.driver === "claude"
    ? { env: claudeEnvFromRows(fields.claudeEnvRows, null).env ?? {} } : {};
}

/** Artifact は、この Host で動かす claude driver のサブスク接続だけが使える。 */
export const canUseArtifacts = ({ driver, kind, on }) =>
  driver === "claude" && kind === "subscription" && !String(on ?? "").trim().startsWith("child:");

export function connectionBody(fields, savedAuth = {}) {
  const auth = fields.kind === "subscription"
    ? { kind: "subscription", config_dir: optional(fields.configDir), home: optional(fields.home) }
    : fields.kind === "api_key" ? keyAuthBody(fields, savedAuth)
      : fields.kind === "bridge" ? bridgeAuth({ connection: fields.bridgeConnection, tools: fields.bridgeTools })
        : { kind: "local_llm", base_url: String(fields.baseUrl ?? "").trim() };
  return {
    ...claudeEnvBody(fields),
    ...(canUseArtifacts(fields) && fields.artifacts ? { artifacts: true } : {}),
    driver: fields.driver, provider: fields.kind === "bridge" ? null : optional(fields.provider), on: String(fields.on ?? "").trim(),
    auth, data_policy: fields.dataPolicy, show_quota: fields.showQuota,
  };
}
