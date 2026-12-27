// 「Through Kotoyose」(auth.kind: bridge) の接続の入力と表示。DOM には触れない。

import { t } from "../../core/i18n.js";

/** tools を省いたときに Host が使う、Claude Code の組み込みツール。 */
export const DEFAULT_BRIDGE_TOOLS = [t("Read"), t("Edit"), t("Write"), "Bash", "Glob", "Grep"];

const kindOf = (conn) => conn?.auth?.kind ?? conn?.kind;

/** 変換先に選べる接続名: OpenAI 互換の driver で、キーかエンドポイントを持つもの。 */
export function bridgeTargets(connections) {
  return (connections || [])
    .filter((conn) => conn.driver === "openai" && ["api_key", "local_llm", "endpoint"].includes(kindOf(conn)))
    .map((conn) => conn.id);
}

/** 保存する auth。既定と同じ tools は省き、空配列は「絞らない」として残す。 */
export function bridgeAuth({ connection, tools }) {
  const same = Array.isArray(tools) && tools.length === DEFAULT_BRIDGE_TOOLS.length
    && tools.every((tool, index) => tool === DEFAULT_BRIDGE_TOOLS[index]);
  return { kind: "bridge", connection, ...(Array.isArray(tools) && !same ? { tools } : {}) };
}

/** カンマ区切りの入力欄から tools の配列を作る。 */
export function parseTools(text) {
  return String(text ?? "").split(",").map((tool) => tool.trim()).filter(Boolean);
}

/** 保存済みの tools を入力欄の文字にする。未設定は既定の 6 個。 */
export function toolsText(tools) {
  return (tools ?? DEFAULT_BRIDGE_TOOLS).join(", ");
}

/** 一覧・モデルの接続の補足。bridge 以外は空。 */
export function bridgeNote(conn) {
  if (kindOf(conn) !== "bridge") return "";
  const target = conn.auth?.connection ?? conn.connection;
  return target ? t`Claude Code via ${target}` : "";
}
