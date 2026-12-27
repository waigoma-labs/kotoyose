// Settings > General: where chats are kept, the password, and what Kotoyose does by itself.

import { api } from "../../core/api.js";
import { pageHeader } from "../../components/page.js";
import { settingList, toggleRow } from "../../components/setting-row.js";
import { passwordRow } from "./password.js";
import { storageRow } from "./storage.js";

const restartRow = () => toggleRow({
  title: "Continue chats after a restart",
  info: "Chats you stopped yourself stay stopped.",
  load: async () => (await api.resumeSettings()).value === true,
  save: async (value) => (await api.saveResumeSettings({ value })).value === true,
});

const limitRow = () => toggleRow({
  title: "Continue chats when a limit resets",
  info: "Asks first if the wait is over 3 hours.",
  load: async () => (await api.limitResumeSettings()).value === true,
  save: async (value) => (await api.saveLimitResumeSettings({ value })).value === true,
});

const machinesRow = () => toggleRow({
  title: "Set up new machines automatically",
  description: "Makes their AI tools ready in Chat.",
  load: async () => (await api.childAutoSettings()).enabled === true,
  save: async (enabled) => (await api.saveChildAutoSettings({ enabled })).enabled === true,
});

export function renderGeneral(main, { title = "General" } = {}) {
  main.append(
    pageHeader({ title }),
    settingList([storageRow(), passwordRow(), restartRow(), limitRow(), machinesRow()]),
  );
}
