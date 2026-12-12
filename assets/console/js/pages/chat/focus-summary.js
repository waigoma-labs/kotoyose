import { folderChipLabel } from "./selection/folder-model.js";
import { chipLabels } from "./selection/selection-model.js";

/** The run summary shown while the other chips are folded: the folder as its chip names it, then the approval. */
export function runSummary(sel, catalog) {
  const { folder, place, approval } = chipLabels(sel, catalog);
  const where = folder === "No folder" ? place : folderChipLabel(folder);
  return [where, approval].join(" · ");
}
