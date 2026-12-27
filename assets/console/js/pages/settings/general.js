// Settings > General: the language, where chats are kept, the password, and what Kotoyose does by itself.

import { api } from "../../core/api.js";
import { t } from "../../core/i18n.js";
import { pageHeader } from "../../components/page.js";
import { settingList, toggleRow } from "../../components/setting-row.js";
import { languageRow } from "./language.js";
import { passwordRow } from "./password.js";
import { storageRow } from "./storage.js";

const restartRow = () => toggleRow({
  title: t("Continue chats after a restart"),
  info: t("Chats you stopped yourself stay stopped."),
  load: async () => (await api.resumeSettings()).value === true,
  save: async (value) => (await api.saveResumeSettings({ value })).value === true,
});

const limitRow = () => toggleRow({
  title: t("Continue chats when a limit resets"),
  info: t("Asks first if the wait is over 3 hours."),
  load: async () => (await api.limitResumeSettings()).value === true,
  save: async (value) => (await api.saveLimitResumeSettings({ value })).value === true,
});

const machinesRow = () => toggleRow({
  title: t("Set up new machines automatically"),
  description: t("Makes their AI tools ready in Chat."),
  load: async () => (await api.childAutoSettings()).enabled === true,
  save: async (enabled) => (await api.saveChildAutoSettings({ enabled })).enabled === true,
});

export function renderGeneral(main, { title = t("General") } = {}) {
  main.append(
    pageHeader({ title }),
    settingList([languageRow(), storageRow(), passwordRow(), restartRow(), limitRow(), machinesRow()]),
  );
}
