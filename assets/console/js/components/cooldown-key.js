// pool_state の cooldown キーの読み取り。形は `{接続}|{モデル}`、キー別なら `{接続}#{キー}|{モデル}`、
// モデルを問わない休止は `{接続}|*` / `{接続}#{キー}|*`。
// 接続 ID には `#` `|` が入りうる (キー名には入らない) ので、既知の接続 ID があればそれで先頭を切り分ける。
import { t } from "../core/i18n.js";
import { splitCooldownKey } from "./model-label.js";

const result = (connection, key, model) => ({ connection, key, model: model === "*" ? null : model });

/**
 * @param {string} raw pool_state のキー
 * @param {string[]} [connectionIds] 既知の接続 ID。一致が複数なら最も長いものを使う
 * @returns {{connection: string, key: string, model: string|null}} `model` は全モデルのとき null、キーなしは ""
 */
export function parseCooldownKey(raw, connectionIds = []) {
  const text = String(raw);
  const known = [...connectionIds].sort((a, b) => b.length - a.length);
  for (const id of known) {
    if (text.startsWith(`${id}|`)) return result(id, "", text.slice(id.length + 1));
    if (text.startsWith(`${id}#`)) {
      const rest = text.slice(id.length + 1);
      const bar = rest.indexOf("|");
      if (bar >= 0) return result(id, rest.slice(0, bar), rest.slice(bar + 1));
    }
  }
  const [left, model] = splitCooldownKey(text);
  const hash = left.indexOf("#");
  return result(hash < 0 ? left : left.slice(0, hash), hash < 0 ? "" : left.slice(hash + 1), model);
}

/** 接続名とキー名 ("conn · key name")。 */
export function cooldownSource({ connection, key }) {
  return [connection, key ? t`key ${key}` : ""].filter(Boolean).join(" · ");
}
