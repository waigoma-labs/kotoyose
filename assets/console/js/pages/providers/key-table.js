// 接続の欄の「Keys」表: キーごとの状態・cooldown・残量。
import { el } from "../../core/dom.js";
import { statusChip } from "../../components/badge.js";
import { dataTable } from "../../components/list.js";
import { timeLabel } from "../../core/format.js";
import { keyTableRows } from "./keys-model.js";

const COLUMNS = [{ label: "Key" }, { label: "Status" }, { label: "Cooldowns" }, { label: "Remaining" }, { label: "Updated" }];

function cooldownCell(row) {
  if (!row.cooldowns.length) return el("span", { class: "muted" }, "—");
  return el("div", { class: "key-cell" }, row.cooldowns.map((item) => el("span", { class: "small", title: item.reason || null },
    `${item.model ?? "All models"} until ${timeLabel(item.until)}`)));
}

function remainingCell(row) {
  if (row.notReported) return el("span", { class: "muted small" }, "not reported");
  return el("div", { class: "key-cell" }, row.windows.map((window) => el("span", {
    class: "small mono", title: window.resetsAt ? `Resets ${timeLabel(window.resetsAt)}` : window.reset || null,
  }, window.text, window.reset ? el("span", { class: "muted" }, ` · ${window.reset}`) : null)));
}

/** 表の本体 (行がなければ null)。 */
export function keyTable(conn) {
  const rows = keyTableRows(conn);
  if (!rows) return null;
  return dataTable(COLUMNS, rows.map((row) => [
    el("span", { class: "mono" }, row.name, row.freeTier ? el("span", { class: "chip chip-auto", title: "Free tier key" }, "free") : null),
    statusChip({ tone: row.tone, label: row.status }),
    cooldownCell(row),
    remainingCell(row),
    row.updatedAt ? el("span", { class: "small mono" }, timeLabel(row.updatedAt)) : el("span", { class: "muted" }, "—"),
  ]));
}

/** 接続の欄に置く「Keys」の節。API キー接続でなければ null。 */
export function keysSection(conn) {
  const body = el("div", {});
  const render = (current) => {
    const table = keyTable(current);
    body.replaceChildren(table || el("span", { class: "hint" }, "No key status yet."));
  };
  render(conn);
  const node = el("div", { class: "sub-section" },
    el("div", { class: "sub-head" }, el("h3", { class: "sub-title" }, "Keys")),
    body);
  return { node, update: render };
}
