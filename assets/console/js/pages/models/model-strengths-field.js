// The Strengths control of the model editor: one score select per category plus read-only measurement info.

import { el } from "../../core/dom.js";
import { selectInput } from "../../components/form.js";
import { categories, measurementText } from "./model-strengths.js";

const SCORES = [1, 2, 3, 4, 5];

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
