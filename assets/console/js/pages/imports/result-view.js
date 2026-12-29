// Imports: result lines shared by the host and child sections.

import { el } from "../../core/dom.js";
import { counted, t } from "../../core/i18n.js";

export function turns(count) {
  const value = Number(count) || 0;
  return counted(value, "turn");
}

/** A readable line for an import response, with the raw JSON kept one click away. */
export function resultSummary(data, describe) {
  return el("div", { class: "result-summary", role: "status" },
    el("p", { class: "success-note" }, describe(data)),
    rawDetails(data));
}

export function rawDetails(data) {
  return el("details", { class: "raw-details" },
    el("summary", { class: "small muted" }, t("Raw response")),
    el("pre", { class: "raw-json mono small" }, JSON.stringify(data, null, 2)));
}

export function failure(message) {
  return el("p", { class: "error", role: "alert" }, message);
}
