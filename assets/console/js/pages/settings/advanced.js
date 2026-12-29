// Settings > Advanced: what most people never change. The database, and what this computer offers.

import { t } from "../../core/i18n.js";
import { pageHeader } from "../../components/page.js";
import { computerSection } from "./computer.js";
import { databaseRow } from "./storage.js";

export function renderAdvanced(main, { title = t("Advanced") } = {}) {
  main.append(pageHeader({ title }), computerSection(databaseRow()));
}
