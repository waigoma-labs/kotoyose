// pool_state の cooldown キーの読み取り。形は `{接続}|{モデル}`、キー別なら `{接続}#{キー}|{モデル}`、
// モデルを問わない休止は `{接続}|*` / `{接続}#{キー}|*`。
import { splitCooldownKey } from "./model-label.js";

/** @returns {{connection: string, key: string, model: string|null}} `model` は全モデルのとき null、キーなしは "" */
export function parseCooldownKey(raw) {
  const [left, model] = splitCooldownKey(String(raw));
  const hash = left.indexOf("#");
  return {
    connection: hash < 0 ? left : left.slice(0, hash),
    key: hash < 0 ? "" : left.slice(hash + 1),
    model: model === "*" ? null : model,
  };
}

/** 接続名とキー名 ("conn · key: name")。 */
export function cooldownSource({ connection, key }) {
  return [connection, key ? `key ${key}` : ""].filter(Boolean).join(" · ");
}
