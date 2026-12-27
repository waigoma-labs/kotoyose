// How a library's skills reach the agent: the choices (as the server's `skills_mode` accepts them) and their labels,
// shared by the alias form and the toolset form.

import { t } from "./i18n.js";

export const SKILLS_MODES = ["index", "inline"];

export const SKILLS_MODE_SHORT_LABELS = {
  index: t("A list to load from"),
  inline: t("Full text up front"),
};
