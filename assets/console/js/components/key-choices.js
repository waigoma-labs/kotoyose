// combo の候補で選べる接続とキー。画面ごとに設定の形を読み直さないよう、ここにまとめる。

/** 設定の接続と、複数キーを持つ接続のキー名 (`auth.keys`)。 */
export function candidateConnections(config) {
  return Object.entries(config?.connections || {})
    .map(([id, conn]) => ({ id, keys: (conn?.auth?.keys || []).map((key) => key.name) }))
    .sort((a, b) => a.id.localeCompare(b.id));
}

export const keyNamesOf = (connections, id) => connections.find((item) => item.id === id)?.keys || [];

/** 送るキー: 接続が決まっていて、そのキー一覧にある名前のときだけ。それ以外は undefined。 */
export function candidateKey(connections, connection, key) {
  return connection && key && keyNamesOf(connections, connection).includes(key) ? key : undefined;
}
