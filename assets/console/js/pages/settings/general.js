// Settings > General: where chats are kept, and what Kotoyose does by itself.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { pageHeader } from "../../components/page.js";
import { settingList, toggleRow } from "../../components/setting-row.js";
import { storageRow } from "./storage.js";

const restartRow = () => toggleRow({
  title: "Continue chats after a restart",
  description: "Chats that were cut off pick up where they stopped. Chats you stopped yourself stay stopped.",
  load: async () => (await api.resumeSettings()).value === true,
  save: async (value) => (await api.saveResumeSettings({ value })).value === true,
});

const limitRow = () => toggleRow({
  title: "Continue chats when a limit resets",
  description: "Chats that hit a usage limit go on by themselves when it resets. You are asked first if that is hours away.",
  load: async () => (await api.limitResumeSettings()).value === true,
  save: async (value) => (await api.saveLimitResumeSettings({ value })).value === true,
});

const machinesRow = () => toggleRow({
  title: "Set up new machines automatically",
  description: "When you connect another computer, its AI tools are ready to choose in Chat.",
  load: async () => (await api.childAutoSettings()).enabled === true,
  save: async (enabled) => (await api.saveChildAutoSettings({ enabled })).enabled === true,
});

export function renderGeneral(main, { title = "General" } = {}) {
  main.append(
    pageHeader({ title, subtitle: "Your data, and what Kotoyose does by itself." }),
    settingList([storageRow(), restartRow(), limitRow(), machinesRow()]),
    el("p", { class: "setting-row-description" }, "Want PostgreSQL instead of a file? ",
      el("a", { href: "#/settings/advanced" }, "Use a different database"), " is in Advanced."),
  );
}
