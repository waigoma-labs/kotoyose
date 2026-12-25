// localStorage reads and writes for chat history preferences. Never throws.
import { HISTORY_KIND, HISTORY_SOURCE } from "./history-model.js";
import { SEND_KEY } from "./enter-policy.js";

export const HISTORY_RULES_KEY = "kotoyose.chat.historyRules";
export const HISTORY_KIND_KEY = "kotoyose.chat.historyKind";
export const HISTORY_SOURCE_KEY = "kotoyose.chat.historySource";
export const SEND_KEY_KEY = "kotoyose.chat.sendKey";
export const SIDE_WEB_KEY = "kotoyose.chat.sideWebSearch";

const DEFAULT_LABEL_FIELDS = ["edition_label"];

function defaultRules() {
  return { autoOwners: [], autoAliases: [], labelFields: [...DEFAULT_LABEL_FIELDS] };
}

function readGlobalStorage() {
  try {
    return globalThis.localStorage;
  } catch {
    return null;
  }
}

function stringList(value, fallback) {
  if (!Array.isArray(value)) return fallback;
  return value.filter((entry) => typeof entry === "string");
}

export function loadHistoryRules(storage) {
  const target = storage === undefined ? readGlobalStorage() : storage;
  try {
    const raw = target?.getItem(HISTORY_RULES_KEY);
    if (!raw) return defaultRules();
    const parsed = JSON.parse(raw);
    return {
      autoOwners: stringList(parsed?.autoOwners, []),
      autoAliases: stringList(parsed?.autoAliases, []),
      labelFields: stringList(parsed?.labelFields, [...DEFAULT_LABEL_FIELDS]),
    };
  } catch {
    return defaultRules();
  }
}

export function saveHistoryRules(rules, storage) {
  const target = storage === undefined ? readGlobalStorage() : storage;
  try {
    target.setItem(HISTORY_RULES_KEY, JSON.stringify({
      autoOwners: stringList(rules?.autoOwners, []),
      autoAliases: stringList(rules?.autoAliases, []),
      labelFields: stringList(rules?.labelFields, [...DEFAULT_LABEL_FIELDS]),
    }));
    return true;
  } catch {
    return false;
  }
}

export function loadHistoryKind(storage) {
  const target = storage === undefined ? readGlobalStorage() : storage;
  try {
    const raw = target?.getItem(HISTORY_KIND_KEY);
    return Object.values(HISTORY_KIND).includes(raw) ? raw : HISTORY_KIND.MINE;
  } catch {
    return HISTORY_KIND.MINE;
  }
}

export function saveHistoryKind(kind, storage) {
  const target = storage === undefined ? readGlobalStorage() : storage;
  try {
    target.setItem(HISTORY_KIND_KEY, kind);
    return true;
  } catch {
    return false;
  }
}

export function loadHistorySource(storage) {
  const target = storage === undefined ? readGlobalStorage() : storage;
  try {
    const raw = target?.getItem(HISTORY_SOURCE_KEY);
    return Object.values(HISTORY_SOURCE).includes(raw) ? raw : HISTORY_SOURCE.ALL;
  } catch {
    return HISTORY_SOURCE.ALL;
  }
}

export function saveHistorySource(source, storage) {
  const target = storage === undefined ? readGlobalStorage() : storage;
  try {
    target.setItem(HISTORY_SOURCE_KEY, source);
    return true;
  } catch {
    return false;
  }
}

export function hasStoredHistoryRules(storage) {
  const target = storage === undefined ? readGlobalStorage() : storage;
  try {
    return Boolean(target?.getItem(HISTORY_RULES_KEY));
  } catch {
    return false;
  }
}

export function loadSendKey(storage) {
  const target = storage === undefined ? readGlobalStorage() : storage;
  try {
    const raw = target?.getItem(SEND_KEY_KEY);
    return Object.values(SEND_KEY).includes(raw) ? raw : SEND_KEY.AUTO;
  } catch {
    return SEND_KEY.AUTO;
  }
}

export function saveSendKey(value, storage) {
  const target = storage === undefined ? readGlobalStorage() : storage;
  try {
    target.setItem(SEND_KEY_KEY, Object.values(SEND_KEY).includes(value) ? value : SEND_KEY.AUTO);
    return true;
  } catch {
    return false;
  }
}

export const DEFAULT_ALIAS_KEY = "kotoyose.chat.defaultAlias";

// The alias a new chat starts from, or null. Whether it still exists is the caller's question.
export function loadDefaultAlias(storage) {
  const target = storage === undefined ? readGlobalStorage() : storage;
  try {
    const raw = target?.getItem(DEFAULT_ALIAS_KEY);
    return typeof raw === "string" && raw ? raw : null;
  } catch {
    return null;
  }
}

export function saveDefaultAlias(name, storage) {
  const target = storage === undefined ? readGlobalStorage() : storage;
  try {
    if (name) target.setItem(DEFAULT_ALIAS_KEY, name);
    else target.removeItem(DEFAULT_ALIAS_KEY);
    return true;
  } catch {
    return false;
  }
}

export const COLLAPSED_PROJECTS_KEY = "kotoyose.chat.collapsedProjects";

/** Projects folded in the sidebar (their names, plus the reserved token for "No project"). Broken storage reads as none. */
export function loadCollapsedProjects(storage) {
  const target = storage === undefined ? readGlobalStorage() : storage;
  try {
    const parsed = JSON.parse(target?.getItem(COLLAPSED_PROJECTS_KEY) ?? "null");
    return new Set(stringList(parsed, []));
  } catch {
    return new Set();
  }
}

export function saveCollapsedProjects(collapsed, storage) {
  const target = storage === undefined ? readGlobalStorage() : storage;
  try {
    target.setItem(COLLAPSED_PROJECTS_KEY, JSON.stringify([...collapsed]));
    return true;
  } catch {
    return false;
  }
}

/** Whether side chat may search the web, where its model can. On until the owner turns it off. */
export function loadSideWeb(storage) {
  const target = storage === undefined ? readGlobalStorage() : storage;
  try {
    return target?.getItem(SIDE_WEB_KEY) !== "off";
  } catch {
    return true;
  }
}

export function saveSideWeb(on, storage) {
  const target = storage === undefined ? readGlobalStorage() : storage;
  try {
    target.setItem(SIDE_WEB_KEY, on ? "on" : "off");
    return true;
  } catch {
    return false;
  }
}
