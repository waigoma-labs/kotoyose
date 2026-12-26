// Settings > AI helpers: small jobs a model does for the user. All of them are optional.

import { api } from "../../core/api.js";
import { pageHeader } from "../../components/page.js";
import { settingList } from "../../components/setting-row.js";
import { hourlyLimit, modelHelperRow } from "./model-helper.js";
import { inspectionPrompt } from "./inspection-prompt.js";
import { usageWindowsRow } from "./usage-windows.js";

const COUNTS = "Calls on a subscription count against your plan's usage.";

export const TITLES = {
  title: "Name chats automatically",
  description: "Gives each new chat a short title.",
  sends: "The first message and reply of each new chat, up to 1,000 characters each. Attachments are left out and keys are hidden.",
  cost: "One short call for each new chat",
  explain: [
    "A chat on a connection that does not train on your data is never sent to one that may.",
    "A backup model is used when the first one fails.",
    COUNTS,
  ],
  load: () => api.titleGenerationSettings(),
  save: (body) => api.saveTitleGenerationSettings(body),
};

export const PERMISSIONS = {
  title: "Let AI answer permission requests",
  description: "When a helper agent asks for permission, a model decides first. You are asked only when it is unsure.",
  sends: "The request, and the helper agent's first instructions. Keys are hidden.",
  cost: "One short call for each request",
  explain: [
    "When the model is unsure, the agent that started the helper is asked next. What neither settles comes to you.",
    "Neither can allow more than you allowed the helper agent to do.",
    "A request on a connection that does not train on your data is never sent to one that may.",
    COUNTS,
  ],
  numbers: [hourlyLimit, {
    key: "parent_window_seconds",
    label: "Wait for the parent agent (seconds)",
    hint: ({ min, max }) => `${min} to ${max}, or 0 to skip it and ask you.`,
    isValid: (value, { min, max }) => value === 0 || (value >= min && value <= max),
    error: ({ min, max }) => `Wait for the parent agent: enter 0, or a whole number from ${min} to ${max}.`,
  }],
  load: () => api.approvalJudgeSettings(),
  save: (body) => api.saveApprovalJudgeSettings(body),
};

export const IMPORTS = {
  title: "Check imports for danger",
  description: "Adds a Check with AI button to Sources. A model reads the files only when you press it.",
  sends: "The files of the source you check",
  cost: "1 to 4 calls each time you press the button. Nothing runs by itself.",
  explain: [
    "Basic checks always run, without a model: hidden text, encoded commands and similar signs. Their reasons are in English.",
    "If something looks dangerous, the import stops until you confirm that you have read the reasons.",
    "The model gets no tools and cannot run anything.",
    "Private and local sources are never sent to a connection that may train on them.",
    "The check can miss things. Import only from people you trust.",
    COUNTS,
  ],
  extra: inspectionPrompt,
  load: () => api.sourceInspectionSettings(),
  save: (body) => api.saveSourceInspectionSettings(body),
};

export const MODEL_HELPERS = [TITLES, PERMISSIONS, IMPORTS];

export function renderHelpers(main, { title = "AI helpers" } = {}) {
  main.append(
    pageHeader({ title, subtitle: "Optional small jobs that an AI model does for you." }),
    settingList([...MODEL_HELPERS.map(modelHelperRow), usageWindowsRow()]),
  );
}
