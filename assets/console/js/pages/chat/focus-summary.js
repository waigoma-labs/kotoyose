import { chipLabels } from "./selection/selection-model.js";

/** The run summary's parts: the alias in use (if any), then the folder as its chip names it and the approval. */
export function runSummaryParts(sel, catalog) {
  const { folderName, place, approval } = chipLabels(sel, catalog);
  return { alias: sel?.alias ?? null, rest: [folderName ?? place, approval].filter(Boolean).join(" · ") };
}

export function runSummary(sel, catalog) {
  const { alias, rest } = runSummaryParts(sel, catalog);
  return alias ? `${alias} · ${rest}` : rest;
}
