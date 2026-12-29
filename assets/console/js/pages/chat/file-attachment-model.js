// ファイル添付 (内容を本文に埋めず、機械に置いてパスを渡すもの) の純粋なモデル。DOM にも api にも触れない。
//
// 状態は `uploading` (Host へ送っている) → `delivering` (別の機械へ置き直している) → `ready` / `failed`。
// 運ぶ側 (file-uploads.js) は出来事を流すだけで、状態の移り方はここで決める。Child への転送やアプリからの
// 直接渡しは、同じ出来事を流す運び方を足せばよい。

import { t } from "../../core/i18n.js";
import { machineOf } from "./selection/folder-model.js";

export const PHASE = Object.freeze({ uploading: "uploading", delivering: "delivering", ready: "ready", failed: "failed" });

/** 1 回の送信 (とキューへの追加) に付けられるファイルの数。 */
export const MAX_FILES_PER_MESSAGE = 10;

const MAX_IMAGE_BYTES = 20 * 1024 * 1024;
const MAX_TEXT_FILE_BYTES = 256 * 1024;
const MAX_TOTAL_TEXT_BYTES = 512 * 1024;
const IMAGE_MIMES = new Set(["image/png", "image/jpeg", "image/gif", "image/webp"]);

/**
 * 入力の扱いを決める。`text` は「テキストとして読んでみる」(読んで NUL があればファイル添付にする)。
 * @param {{ type?: string, size: number }} file
 * @param {number} textBytes すでに付いているテキスト添付の合計
 * @returns {"image"|"text"|"file"}
 */
export function attachmentRoute(file, textBytes) {
  if (IMAGE_MIMES.has(file.type)) return file.size > MAX_IMAGE_BYTES ? "file" : "image";
  if (file.size > MAX_TEXT_FILE_BYTES || textBytes + file.size > MAX_TOTAL_TEXT_BYTES) return "file";
  return "text";
}

// ---- 状態 ----

/** 受け付けた直後の状態。`machine` は送り先の機械 (分からなければ null)。 */
export function uploadState({ size, machine = null }) {
  return { phase: PHASE.uploading, size, sent: 0, id: null, machine, waiting: false, failure: null };
}

/**
 * 出来事を状態に写す。
 * - `started` {id, machine}: 受け取り先ができた
 * - `progress` {sent}: 受け取られた量
 * - `waiting`: 空きや接続を待っている (進めば解ける)
 * - `delivering` {sent}: Child への転送
 * - `ready`
 * - `failed` {kind, message}: `kind` は `retry` (続きから)、`deliver` (Child への転送だけやり直す)、`gone` (最初から)
 * - `restart`: Retry (`fresh` なら最初から)
 */
export function uploadEvent(state, event) {
  switch (event.type) {
    case "started":
      return { ...state, id: event.id, machine: event.machine ?? state.machine, sent: 0, waiting: false };
    case "progress":
      return { ...state, phase: PHASE.uploading, sent: clamp(event.sent, state.size), waiting: false };
    case "waiting":
      return state.waiting ? state : { ...state, waiting: true };
    case "delivering":
      return { ...state, phase: PHASE.delivering, sent: clamp(event.sent ?? 0, state.size), waiting: false, failure: null };
    case "ready":
      return { ...state, phase: PHASE.ready, sent: state.size, waiting: false, failure: null };
    case "failed":
      return { ...state, phase: PHASE.failed, waiting: false, failure: { kind: event.kind, message: event.message } };
    case "restart":
      return {
        ...state, phase: PHASE.uploading, waiting: false, failure: null,
        ...(event.fresh ? { id: null, sent: 0, machine: event.machine ?? null } : {}),
      };
    default:
      return state;
  }
}

const clamp = (value, max) => Math.max(0, Math.min(Number(value) || 0, max));

export function percent(state) {
  if (!state.size) return state.phase === PHASE.ready ? 100 : 0;
  return Math.floor((state.sent / state.size) * 100);
}

// ---- 失敗の扱い ----

export const GONE_TEXT = t("This upload is no longer available on the Host. Attach the file again.");
export const PROXY_TEXT = t("A proxy in front of the Host refused this upload (413). Raise its request body limit to at least 5 MB.");

/**
 * upload の API の失敗を、次の動きにする。
 * - `wait`: 同時数の上限。待って同じ要求を送る (429)
 * - `resume`: `received` から続ける (409)
 * - `gone`: 受け取りが無くなった (受け取り先ができたあとの 404。作る要求の 404 は Host の文をそのまま出す)
 * - `network`: 応答が無い。少し待って、位置を確かめて続ける
 * - `failed`: 利用者が Retry する。`message` を出す
 * @param {{ status?: number, message?: string, data?: any }} error
 * @param {boolean} started 受け取り先がもうあるか
 */
export function uploadFailure(error, started) {
  const status = error?.status;
  if (status === 429) return { action: "wait" };
  if (status === 409 && Number.isFinite(error.data?.received)) return { action: "resume", received: error.data.received };
  if (status === 404 && started) return { action: "gone", message: GONE_TEXT };
  if (status === 0) return { action: "network", message: error.message };
  // Host の上限には JSON の `detail` がある。無い 413 は、手前のプロキシが断ったと考えられる。
  if (status === 413 && typeof error.data?.detail !== "string") return { action: "failed", message: PROXY_TEXT };
  return { action: "failed", message: error?.message || t("Upload failed") };
}

/** 送信済みのファイルの札 (履歴から戻したもの)。手元に File は無く、取り消しもしない。 */
export function savedFileItem({ id, name, size, machine }) {
  const state = uploadEvent({ ...uploadState({ size, machine }), id }, { type: "ready" });
  return { kind: "file", name, size, upload: { state, source: null, sent: true } };
}

// ---- 送り先と、渡してよい接続 ----

/**
 * 今の選択でファイルを置く先。`body` は `POST /admin/files` に足す `{alias}` か `{place}` (決まらなければ null)。
 * `machine` は画面で分かる範囲 (combo の alias などは null で、Host が決める)。
 * @returns {{ body: {alias: string}|{place: string}|null, machine: string|null }}
 */
export function uploadTarget(selection, catalog) {
  const place = catalog?.places?.find(({ name }) => name === selection?.place);
  const machine = place ? machineOf(place) : null;
  if (selection?.mode === "alias") return { body: selection.alias ? { alias: selection.alias } : null, machine };
  return { body: selection?.place ? { place: selection.place } : null, machine };
}

export const REFUSAL = Object.freeze({
  noTools: t("This model cannot read files. Choose a model that runs tools."),
  consentNeeded: t("This model may use your data for training. Allow folder sharing for this model to send files."),
  filesConsentNeeded: t("This model may use your data for training. Allow sharing the attached files with it to send them."),
  consentUnavailable: t("This model may use your data for training, and this connection cannot take your consent. Choose another model to send files."),
  chooseFolder: t("Choose a folder to share with this model. Files are sent only with that consent."),
});

/**
 * 今の接続へファイルを渡せない理由 (渡せる、または画面では分からないときは null。最後の判断は Host)。
 * Host の `files_allowed` の写し (場所が Child でも同じ表)。`consent` は、Host ならフォルダの、Child ならファイルの同意。
 * @param {{ uses_workspace?: boolean, data_policy?: string, workspace_consent?: boolean }|null} traits 動く接続
 * @param {{ onHost: boolean, consent: boolean, hasFolder: boolean }} turn
 */
export function fileRefusal(traits, { onHost, consent, hasFolder }) {
  if (traits?.uses_workspace === false) return REFUSAL.noTools;
  if (traits?.data_policy === "unknown") return REFUSAL.consentUnavailable;
  if (traits?.data_policy !== "training_allowed") return null;
  if (traits.workspace_consent !== true) return REFUSAL.consentUnavailable;
  // Child の同意はファイルだけなので、フォルダは要らない。
  if (!onHost) return consent ? null : REFUSAL.filesConsentNeeded;
  if (!consent) return REFUSAL.consentNeeded;
  // 同意した Host の turn はフォルダが要る (無いと同意が送られない)。
  return hasFolder ? null : REFUSAL.chooseFolder;
}

/** この会話で前に送ったファイルがあるときの、同意の帯の注意書き。 */
export const EARLIER_FILES_NOTE = t("With your consent this model can also read files sent earlier in this conversation.");

/** 会話の Child のファイルを読ませるには同意が要る、と Host が断った文か (`chat_files.rs` の `ChildHistory`)。 */
export const isHistoryRefusal = (message) => typeof message === "string"
  && message.startsWith("This conversation has files on this Child");

/** 送り直せない転送の失敗か (実体が無い、同じ名前で別の機械が登録し直された)。付け直しを案内する。 */
export const needsReattach = (reason) => reason === "gone" || reason === "replaced";

/** 札の機械の名前 (Child でなければ null)。 */
export const childName = (machine) => /^child:(.+)$/.exec(machine ?? "")?.[1] ?? null;

/** 同意して渡すときの、同意の帯の注意書き。 */
export const CONSENT_FILES_NOTE = t("With this consent the model cannot run commands, so it cannot unzip or convert the files.");

// ---- 札 ----

/** 送り先の機械が変わったか (どちらかが分からなければ false)。 */
export const movedAway = (state, machine) => Boolean(state.machine && machine && state.machine !== machine);

export const VIA_HOST_TEXT = t("Sent through the Host");
export const VIA_HOST_TITLE = t("Direct transfer was not available, so this file goes through the Host.");

/** 直接渡しから Host 経由に切り替えた札の注記 (失敗の文があるときは出さず、失敗の文を優先する)。 */
export const viaHostNote = (state, viaHost) => (viaHost === true && state.phase !== PHASE.failed ? VIA_HOST_TEXT : "");

/**
 * 札の表示。`action` は押せるやり直し (`retry` は続きから、`reattach` は最初から)。
 * @param {object} state `uploadState` の状態
 * @param {{ machine: string|null, hasSource: boolean, refusal?: string }} current 今の送り先、手元に元のファイルがあるか、
 *   この選択での送信を Host が断った文 (送り先の機械が画面で分からないときだけ渡る)
 * @returns {{ status: string, reason: string, action: ""|"retry"|"reattach", progress: number|null }}
 */
export function fileCard(state, { machine, hasSource, refusal = "" }) {
  const card = { status: "", reason: "", action: "", progress: null };
  const again = hasSource ? "reattach" : "";
  const removeAndAttach = hasSource ? "" : t(" Remove it and attach the file again.");
  // ボタンが同じ言葉を出すので、状態の文はボタンが無いときだけ。
  if (movedAway(state, machine)) {
    return {
      ...card, status: again ? "" : t("Attach again"), action: again,
      reason: t`This file was attached for another machine.${removeAndAttach}`,
    };
  }
  if (state.phase === PHASE.ready) return { ...card, reason: refusal };
  if (state.phase === PHASE.failed) {
    const { kind, message } = state.failure;
    // 転送のやり直しは Host が持つ実体からなので、手元に File が無くても押せる。
    const action = kind === "deliver" ? "retry" : !hasSource ? "" : kind === "gone" ? "reattach" : "retry";
    const gone = action ? "" : t("Attach again");
    return { ...card, status: kind === "gone" ? gone : t("Failed"), reason: message, action };
  }
  const child = childName(state.machine);
  const verb = state.phase !== PHASE.delivering ? t("Uploading") : child ? t`Sending to ${child}…` : t("Sending");
  return {
    ...card,
    status: state.waiting ? t("Waiting…") : `${verb} ${percent(state)}%`,
    progress: percent(state),
  };
}

/** 添付のうちファイルのもの。 */
export const fileItems = (attachments) => attachments.filter((item) => item.kind === "file");

/** 送信とキューに付ける `files` (id の並び)。 */
export const fileIds = (attachments) => fileItems(attachments).map((item) => {
  const { id } = item.upload.state;
  // id の無い札を黙って落とすと、ファイルが抜けたまま届く。
  if (!id) throw new Error(t`${item.name} has not finished uploading.`);
  return id;
});

/**
 * ファイルがあるせいで送れない理由の短い句 (空なら送れる)。Stop の title と Queue の判定に使う。
 * @param {object[]} attachments
 * @param {{ machine: string|null, refusal: string|null }} current
 */
export function filesBlockedReason(attachments, { machine, refusal }) {
  const files = fileItems(attachments);
  if (!files.length) return "";
  if (files.length > MAX_FILES_PER_MESSAGE) return t`a message can carry at most ${MAX_FILES_PER_MESSAGE} files`;
  if (refusal) return t("the selected model cannot take these files");
  const states = files.map((item) => item.upload.state);
  if (states.some((state) => movedAway(state, machine))) return t("a file needs to be attached again");
  if (states.some((state) => state.phase === PHASE.failed)) return t("a file could not be attached");
  if (states.some((state) => state.phase !== PHASE.ready)) return t("a file is still uploading");
  return "";
}

// ---- 送った後 ----

export const UNCONFIRMED_TEXT = t("Could not confirm whether the Host received this message. Check the conversation before sending it again.");
export const SEND_CHANGED_TEXT = t("The model or the attached files changed while the new conversation was being prepared. Nothing was sent. Check them and send again.");

/**
 * Host が断ったと言える失敗か。応答の無い失敗 (status 0) と、手前のプロキシの 502 / 504 (JSON が無い) は、
 * 届いているかもしれないので断りにしない。
 */
export function isRefusal(status, data) {
  if (!Number.isInteger(status) || status <= 0) return false;
  return !((status === 502 || status === 504) && !data);
}

/** 保存された turn が、このファイル (のどれか) を運んだか。 */
export function turnCarries(turn, ids) {
  const attached = turn?.metadata?.attached_files;
  const prompt = typeof turn?.prompt === "string" ? turn.prompt : "";
  return ids.some((id) => (Array.isArray(attached) && attached.some((file) => file?.id === id))
    || prompt.includes(`\nid: ${id}\n`));
}

const holds = (list, item) => list.some((other) => other === item || (item.upload && other.upload === item.upload));

/**
 * 送れなかった分を、今の入力欄の中身の前に戻す (待つ間に打った文も、足した添付も残す)。
 * @param {{ text: string, attachments: object[] }} current
 * @param {{ text: string, attachments: object[] }} sent
 */
export function mergeReturned(current, sent) {
  const typed = current.text ?? "";
  const kept = typed.trim() === sent.text.trim() || typed.startsWith(`${sent.text}\n`);
  const text = !typed.trim() ? sent.text : !sent.text || kept ? typed : `${sent.text}\n\n${typed}`;
  return { text, attachments: [...sent.attachments, ...current.attachments.filter((item) => !holds(sent.attachments, item))] };
}

/**
 * 押した時点のファイル (`sent` と、その `ids`) が、今の入力欄にそのまま全部あって送れるか。
 * @param {object[]} current 今の入力欄の添付
 */
export function filesUnchanged(sent, ids, current, target) {
  const files = fileItems(sent);
  return files.every((item, index) => item.upload.state.id === ids[index] && holds(current, item))
    && filesBlockedReason(files, target) === "";
}
