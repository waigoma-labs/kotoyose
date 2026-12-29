// 作業フォルダ (cwd) を、選んだモデルがどう扱うかを決める DOM 非依存のモデル。
// サーバーのデータポリシーと同じ規則を、カタログが持つ接続の情報 (driver・data_policy) から読み取るだけで、
// 最終判断は常にサーバーが行う (Console が cwd を送らない・同意を送る、を決めるための写し)。

import { t } from "../../../core/i18n.js";

export const WORKSPACE_NOTES = Object.freeze({
  none: t("This model does not use folders."),
  withheld: t("Folder not shared with this model (it may train on your data)."),
  unknown: t("Folder not shared with this model (its data policy is not confirmed)."),
  placeFolder: t("This place always opens its own folder."),
  chooseFolder: t("Choose a folder to share with this model."),
});

/** Why the folder cannot be chosen on the Host for this model (`workspaceUse().locked`). */
export const FOLDER_LOCKS = Object.freeze({
  needConsent: t("Allow sharing a folder first"),
  never: t("This model never gets a folder"),
});

export const CONSENT_LABEL = t("Allow this folder for a model that may train on your data");

/**
 * How a send treats the folder.
 * @param {object} input
 * @param {{ usesWorkspace?: boolean, dataPolicy?: string, workspaceConsent?: boolean }|null} input.traits the connection that runs the turn
 *   (null: not known, e.g. a combo, which the server decides per member)
 * @param {boolean} input.onHost whether the place runs on this machine (a Child is not restricted by the data policy)
 * @param {boolean} [input.noFolder] "No folder" was chosen
 * @param {boolean} [input.consent] this conversation's consent for a model that may train on the data
 * @param {boolean} [input.filesConsent] on a Child: this conversation's consent to give such a model the attached files
 *   (nothing else changes there: the result says `filesConsentable`, and `sendConsent` follows this)
 * @param {boolean} [input.hasFolder] a folder is chosen (the consent shares nothing, and is not sent, without one)
 * @param {boolean} [input.placeFolder] the place has its own folder, which the server uses when no cwd is sent
 * @returns {{ kind: "normal"|"none"|"withheld"|"shared", sendCwd: boolean, note: string|null,
 *   consentable: boolean, consent: boolean, sendConsent: boolean, locked: string|null }} `locked` is why a Host folder cannot be chosen
 */
export function workspaceUse({
  traits = null, onHost = true, noFolder = false, consent = false, filesConsent = false, placeFolder = false, hasFolder = true,
} = {}) {
  const base = { sendCwd: !noFolder, note: null, consentable: false, consent: false, sendConsent: false, locked: null };
  if (traits?.usesWorkspace === false) return { ...base, kind: "none", sendCwd: false, note: noFolder ? null : WORKSPACE_NOTES.none };
  if (onHost && traits?.dataPolicy === "training_allowed") {
    // The consent is offered only where the server accepts it (an API-key connection); a subscription never shares.
    if (traits.workspaceConsent !== true) {
      return { ...base, kind: "withheld", sendCwd: false, note: noFolder ? null : WORKSPACE_NOTES.withheld, locked: FOLDER_LOCKS.never };
    }
    // The server refuses the consent without a cwd and never falls back to the place's folder.
    const shared = consent && hasFolder;
    return {
      ...base, kind: shared ? "shared" : "withheld", sendCwd: shared, consentable: true, consent,
      note: shared ? null : consent ? WORKSPACE_NOTES.chooseFolder : WORKSPACE_NOTES.withheld, sendConsent: shared,
      locked: consent ? null : FOLDER_LOCKS.needConsent,
    };
  }
  if (onHost && traits?.dataPolicy === "unknown") {
    return { ...base, kind: "withheld", sendCwd: false, note: noFolder ? null : WORKSPACE_NOTES.unknown, locked: FOLDER_LOCKS.never };
  }
  if (!onHost && traits?.dataPolicy === "training_allowed" && traits.workspaceConsent === true) {
    return { ...base, kind: "normal", note: noFolder && placeFolder ? WORKSPACE_NOTES.placeFolder : null, filesConsentable: true, sendConsent: filesConsent };
  }
  // The server falls back to the place's own folder when no cwd is sent, so "No folder" cannot remove it here.
  return { ...base, kind: "normal", note: noFolder && placeFolder ? WORKSPACE_NOTES.placeFolder : null };
}

const FLAGS_KEY = "kotoyose.chat.folderFlags";
const MAX_CONVERSATIONS = 500;

/**
 * The per-conversation folder choices that the server does not store: "No folder" and the consent for a model that
 * may train on the data. They live in this browser's storage next to the conversation key. Never throws.
 * @param {Storage|null|undefined} [storage] defaults to `localStorage`
 */
export function folderFlagStore(storage = globalThis.localStorage) {
  const read = () => {
    try {
      const parsed = JSON.parse(storage?.getItem(FLAGS_KEY) ?? "{}");
      return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed : {};
    } catch {
      return {};
    }
  };
  return {
    /** @returns {{ noFolder: boolean, trainingWorkspace: boolean, trainingFiles: boolean }} */
    get(key) {
      const entry = key ? read()[key] : null;
      return {
        noFolder: entry?.noFolder === true, trainingWorkspace: entry?.trainingWorkspace === true,
        trainingFiles: entry?.trainingFiles === true,
      };
    },
    set(key, { noFolder = false, trainingWorkspace = false, trainingFiles = false } = {}) {
      if (!key) return false;
      try {
        const all = read();
        if (noFolder || trainingWorkspace || trainingFiles) {
          delete all[key];
          all[key] = {
            noFolder: Boolean(noFolder), trainingWorkspace: Boolean(trainingWorkspace),
            ...(trainingFiles ? { trainingFiles: true } : {}),
          };
        } else delete all[key];
        const keys = Object.keys(all);
        for (const old of keys.slice(0, Math.max(0, keys.length - MAX_CONVERSATIONS))) delete all[old];
        storage.setItem(FLAGS_KEY, JSON.stringify(all));
        return true;
      } catch {
        return false;
      }
    },
  };
}
