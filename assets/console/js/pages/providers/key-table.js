// 接続の欄の「Keys」表: キーごとの状態・cooldown・残量。
import { el } from "../../core/dom.js";
import { statusChip } from "../../components/badge.js";
import { dataTable } from "../../components/list.js";
import { timeLabel } from "../../core/format.js";
import { t } from "../../core/i18n.js";
import { keyTableRows } from "./keys-model.js";

const COLUMNS = [{ label: t("Key") }, { label: t("Status") }, { label: t("Cooldowns") }, { label: t("Remaining") }, { label: t("Updated") }];

function cooldownCell(row) {
  if (!row.cooldowns.length) return el("span", { class: "muted" }, "—");
  return el("div", { class: "key-cell" }, row.cooldowns.map((item) => el("span", { class: "small", title: item.reason || null },
    t`${item.model ?? t("All models")} until ${timeLabel(item.until)}`)));
}

function remainingCell(row) {
  if (row.notReported) return el("span", { class: "muted small" }, t("not reported"));
  return el("div", { class: "key-cell" }, row.windows.map((window) => el("span", {
    class: "small mono", title: window.resetsAt ? t`Resets ${timeLabel(window.resetsAt)}` : window.reset || null,
  }, window.text, window.reset ? el("span", { class: "muted" }, ` · ${window.reset}`) : null)));
}

/** 表の本体 (行がなければ null)。 */
export function keyTable(conn) {
  const rows = keyTableRows(conn);
  if (!rows) return null;
  return dataTable(COLUMNS, rows.map((row) => [
    el("span", { class: "mono" }, row.name, row.freeTier ? el("span", { class: "chip chip-auto", title: t("Free tier key") }, t("free")) : null),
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
    body.replaceChildren(table || el("span", { class: "hint" }, t("No key status yet.")));
  };
  render(conn);
  const node = el("div", { class: "sub-section" },
    el("div", { class: "sub-head" }, el("h3", { class: "sub-title" }, t("Keys"))),
    body);
  return { node, update: render };
}
