// Settings > AI helpers: small jobs a model does for the user. All of them are optional.

import { api } from "../../core/api.js";
import { t } from "../../core/i18n.js";
import { pageHeader } from "../../components/page.js";
import { settingList } from "../../components/setting-row.js";
import { hourlyLimit, modelHelperRow } from "./model-helper.js";
import { inspectionPrompt } from "./inspection-prompt.js";
import { usageWindowsRow } from "./usage-windows.js";

export const TITLES = {
  title: t("Name chats automatically"),
  description: t("1 short call per new chat"),
  sends: t("First message and reply, 1,000 characters each. No attachments; keys hidden."),
  cost: t("1 short call per new chat"),
  explain: [
    t("A chat on a connection that does not train on your data is never sent to one that may."),
    t("A backup model is used when the first one fails."),
  ],
  load: () => api.titleGenerationSettings(),
  save: (body) => api.saveTitleGenerationSettings(body),
};

export const PERMISSIONS = {
  title: t("Let AI answer permission requests"),
  description: t("For helper agents. You are asked only when it is unsure."),
  sends: t("The request and the helper's first instructions. Keys hidden."),
  cost: t("1 short call per request"),
  explain: [
    t("When the model is unsure, the agent that started the helper is asked next. What neither settles comes to you."),
    t("Neither can allow more than you allowed the helper agent to do."),
    t("A request on a connection that does not train on your data is never sent to one that may."),
  ],
  numbers: [hourlyLimit, {
    key: "parent_window_seconds",
    label: t("Wait for the parent agent (seconds)"),
    hint: ({ min, max }) => t`${min}–${max}, or 0 to ask you instead`,
    isValid: (value, { min, max }) => value === 0 || (value >= min && value <= max),
    error: ({ min, max }) => t`Wait for the parent agent: enter 0, or a whole number from ${min} to ${max}.`,
  }],
  load: () => api.approvalJudgeSettings(),
  save: (body) => api.saveApprovalJudgeSettings(body),
};

export const IMPORTS = {
  title: t("Check imports for danger"),
  description: t("Adds “Check with AI” to Sources. Runs only when you press it."),
  summary: t("Runs only when you press it"),
  sends: t("The source's files"),
  cost: t("1–4 calls per check"),
  caution: t("Can miss things. Import only from people you trust."),
  explain: [
    t("Basic checks always run, without a model: hidden text, encoded commands and similar signs. Their reasons are in English."),
    t("If something looks dangerous, the import stops until you confirm that you have read the reasons."),
    t("The model gets no tools and cannot run anything."),
    t("Private and local sources are never sent to a connection that may train on them."),
  ],
  extra: inspectionPrompt,
  load: () => api.sourceInspectionSettings(),
  save: (body) => api.saveSourceInspectionSettings(body),
};

export const MODEL_HELPERS = [TITLES, PERMISSIONS, IMPORTS];

export function renderHelpers(main, { title = t("AI helpers") } = {}) {
  main.append(
    pageHeader({ title, subtitle: t("Optional. Calls count toward your plan or API usage.") }),
    settingList([...MODEL_HELPERS.map(modelHelperRow), usageWindowsRow()]),
  );
}
