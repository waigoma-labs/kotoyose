// The language of the Console, chosen for this device. The page is loaded again to show it.

import { chooseLanguage, chosenLanguage, LANGUAGES, t } from "../../core/i18n.js";
import { selectInput } from "../../components/form.js";
import { settingRow } from "../../components/setting-row.js";

export function languageRow({ reload = () => location.reload() } = {}) {
  const row = settingRow({ title: t("Language"), description: t("On this device only.") });
  const choice = selectInput(chosenLanguage() ?? "", [{ value: "", label: t("Same as the browser") }, ...LANGUAGES], {
    "aria-label": t("Language"),
    onchange: () => {
      try {
        chooseLanguage(choice.value || null);
      } catch (error) {
        row.setError(error.message);
        return;
      }
      reload();
    },
  });
  row.setSide(choice);
  return row;
}
