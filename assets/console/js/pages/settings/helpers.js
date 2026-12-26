// Settings > AI helpers: small jobs a model does for the user. All of them are optional.

import { api } from "../../core/api.js";
import { pageHeader } from "../../components/page.js";
import { settingList } from "../../components/setting-row.js";
import { hourlyLimit, modelHelperRow } from "./model-helper.js";
import { inspectionPrompt } from "./inspection-prompt.js";
import { usageWindowsRow } from "./usage-windows.js";

export const TITLES = {
  title: "Name chats automatically",
  description: "1 short call per new chat",
  sends: "First message and reply, 1,000 characters each. No attachments; keys hidden.",
  cost: "1 short call per new chat",
  explain: [
    "A chat on a connection that does not train on your data is never sent to one that may.",
    "A backup model is used when the first one fails.",
  ],
  load: () => api.titleGenerationSettings(),
  save: (body) => api.saveTitleGenerationSettings(body),
};

export const PERMISSIONS = {
  title: "Let AI answer permission requests",
  description: "For helper agents. You are asked only when it is unsure.",
  sends: "The request and the helper's first instructions. Keys hidden.",
  cost: "1 short call per request",
  explain: [
    "When the model is unsure, the agent that started the helper is asked next. What neither settles comes to you.",
    "Neither can allow more than you allowed the helper agent to do.",
    "A request on a connection that does not train on your data is never sent to one that may.",
  ],
  numbers: [hourlyLimit, {
    key: "parent_window_seconds",
    label: "Wait for the parent agent (seconds)",
    hint: ({ min, max }) => `${min}–${max}, or 0 to ask you instead`,
    isValid: (value, { min, max }) => value === 0 || (value >= min && value <= max),
    error: ({ min, max }) => `Wait for the parent agent: enter 0, or a whole number from ${min} to ${max}.`,
  }],
  load: () => api.approvalJudgeSettings(),
  save: (body) => api.saveApprovalJudgeSettings(body),
};

export const IMPORTS = {
  title: "Check imports for danger",
  description: "Adds “Check with AI” to Sources. Runs only when you press it.",
  summary: "Runs only when you press it",
  sends: "The source's files",
  cost: "1–4 calls per check",
  caution: "Can miss things. Import only from people you trust.",
  explain: [
    "Basic checks always run, without a model: hidden text, encoded commands and similar signs. Their reasons are in English.",
    "If something looks dangerous, the import stops until you confirm that you have read the reasons.",
    "The model gets no tools and cannot run anything.",
    "Private and local sources are never sent to a connection that may train on them.",
  ],
  extra: inspectionPrompt,
  load: () => api.sourceInspectionSettings(),
  save: (body) => api.saveSourceInspectionSettings(body),
};

export const MODEL_HELPERS = [TITLES, PERMISSIONS, IMPORTS];

export function renderHelpers(main, { title = "AI helpers" } = {}) {
  main.append(
    pageHeader({ title, subtitle: "Optional. Calls count toward your plan or API usage." }),
    settingList([...MODEL_HELPERS.map(modelHelperRow), usageWindowsRow()]),
  );
}
