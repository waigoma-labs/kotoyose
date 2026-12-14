// The Strengths control of the model editor: one score select per category plus read-only measurement info.

import { el } from "../../core/dom.js";
import { selectInput } from "../../components/form.js";
import { categories } from "./model-strengths.js";

const SCORES = [1, 2, 3, 4, 5];

function measurementText(strengths) {
  if (!strengths?.measured_at && !strengths?.measured_by) return "Not measured. Saved scores are marked as a manual measurement.";
  const date = strengths.measured_at ? new Date(strengths.measured_at).toISOString().slice(0, 10) : null;
  return ["Measured", date, strengths.measured_by ? `· ${strengths.measured_by}` : null,
    strengths.samples != null ? `· ${strengths.samples} tasks` : null].filter(Boolean).join(" ");
}

/** `{ node, read }`: `read()` is the category -> score map of the selects that are set. */
export function strengthsField(strengths) {
  const selects = new Map(categories(strengths).map((name) => [name, selectInput(
    strengths?.scores?.[name] == null ? "" : String(strengths.scores[name]),
    [{ value: "", label: "—" }, ...SCORES.map(String)], { "aria-label": `Strength: ${name}` })]));
  const node = el("div", { class: "strengths-field", role: "group", "aria-label": "Strengths" },
    el("div", { class: "strengths-grid" },
      [...selects].map(([name, select]) => el("label", { class: "strengths-item" },
        el("span", { class: "strengths-name" }, name), select))),
    el("p", { class: "hint strengths-measured" }, measurementText(strengths)));
  const read = () => Object.fromEntries([...selects]
    .filter(([, select]) => select.value !== "").map(([name, select]) => [name, Number(select.value)]));
  return { node, read };
}
