/**
 * The catalog entry for `ref`. Models the provider's CLI no longer offers (`unsupported_models`) still resolve, so a
 * saved conversation or project keeps its model instead of silently switching; the pickers list `models` only.
 */

import { t } from "./i18n.js";

export function findModel(catalog, ref) {
  return catalog?.models?.find((model) => model.model_ref === ref)
    ?? catalog?.unsupported_models?.find((model) => model.model_ref === ref);
}

/** Every model ref the catalog knows, offered or not: what remembered efforts and connections are pruned against. */
export function catalogRefs(catalog) {
  return [...(catalog?.models ?? []), ...(catalog?.unsupported_models ?? [])].map(({ model_ref: ref }) => ref);
}

export const NOT_OFFERED_NOTE = t("No longer offered by the provider's CLI");

/** The warning for a model the provider's CLI no longer lists, else null. */
export function notOfferedNote(model) {
  return model?.supported === false ? NOT_OFFERED_NOTE : null;
}

export function effortStepsFor(catalog, name) {
  const model = findModel(catalog, name);
  return model?.efforts ?? catalog?.effort_steps?.[model?.driver] ?? [];
}
