// An agent can rename the conversation and move its working folder while a turn runs. There is no push channel for
// either, so the open conversation's detail is read once more when a turn ends.

import { api } from "../../core/api.js";

/**
 * The selection after the Host's saved folder moved from `baseline` (what this page last saved or read), or null to
 * keep the one on screen: nothing moved, or the user picked another folder meanwhile.
 */
export function adoptedFolder(selection, baseline, saved) {
  if (!saved || saved === baseline || (selection.folder ?? null) !== (baseline ?? null)) return null;
  return { ...selection, folder: saved, noFolder: false };
}

export function createHostSync(chat, { fetchDetail = api.sessionDetail.bind(api) } = {}) {
  return async function syncFromHost() {
    const key = chat.conversationKey;
    if (!key || !chat.isAlive()) return;
    const customAtRequest = chat.sessionCustomTitle;
    let detail = null;
    try {
      detail = await fetchDetail(key, {
        provider: chat.sourceProvider, runtimeSessionId: chat.sourceRuntimeSessionId, limit: 1,
      });
    } catch {
      return;
    }
    if (!detail || !chat.isAlive() || chat.conversationKey !== key) return;
    // A rename the user made while this was in flight wins.
    if (detail.custom_title && detail.custom_title !== customAtRequest && chat.sessionCustomTitle === customAtRequest) {
      chat.sessionCustomTitle = detail.custom_title;
      chat.sessionTitle = detail.title || detail.custom_title;
      chat.syncTitle();
      void chat.loadSessions();
    }
    await chat.adoptSavedFolder?.(key, detail.settings?.cwd ?? null);
  };
}
