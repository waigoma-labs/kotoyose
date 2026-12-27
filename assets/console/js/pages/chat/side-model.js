// Pure rules of the side chat: its turns as the panel holds them, how a read of the Host is merged into them, and the
// texts for why a conversation cannot use it. No DOM here.
//
// A turn is `{ id, requestId, question, response, status, error, record }`. `status` is "in_progress" (being streamed),
// "completed", "failed", "stopped", "unsent" (the send was never confirmed) or "lost" (its stream could not be followed).
// `record` is the turn reducer's record when this tab streamed it (it holds the thinking), else null.

import { t } from "../../core/i18n.js";
import { isCancelledError } from "./turn-status.js";

export const SIDE_TEXT_MAX_BYTES = 32 * 1024;

const REASONS = Object.freeze({
  side_unsupported_driver: t("Side chat needs a Claude or OpenAI-compatible model; this agent can't be limited to reading."),
  side_unsupported_child: t("Side chat isn't available for conversations that run on a Child."),
  side_consent_required: t("Sharing this conversation with its model needs your consent, which side chat doesn't ask for."),
  side_connection_missing: t("The connection this conversation used is no longer configured."),
  side_parent_not_ready: t("Side chat isn't ready yet. It will be once the conversation is under way."),
  side_parent_not_found: t("There is no saved conversation to ask about."),
  side_of_side: t("A side chat can't have a side chat of its own."),
});

/*
 * The model of a side chat. `model` is what the Host says: `{ current, main, options }`, where `current` and `main`
 * (the main conversation's) are `{ model, effort, connection }` and an option is `{ model, provider, label, efforts,
 * default_effort, older, disabled, connections, default_connection }`; a connection is `{ name, auth, disabled, files,
 * web_search }`, the last two saying which tools a question on it can have.
 * `choice` is what the owner picked and no question has used yet (null: none).
 */

export function sameSelection(a, b) {
  return ["model", "effort", "connection"].every((key) => (a?.[key] ?? null) === (b?.[key] ?? null));
}

/** What the next question runs with. */
export const sideSelection = (model, choice) => choice ?? model?.current ?? null;

const offered = (model, ref) => model?.options?.find((option) => option.model === ref && !option.disabled);
const connects = (option, name) => Boolean(option.connections?.some((one) => one.name === name && !one.disabled));

/** The tools the next question can have: reading the work folder, searching the web. */
export function sideTools(model, choice) {
  const selected = sideSelection(model, choice);
  const option = model?.options?.find((item) => item.model === selected?.model);
  const name = selected?.connection ?? option?.default_connection;
  const connection = option?.connections?.find((one) => one.name === name);
  return { files: Boolean(connection?.files), web: Boolean(connection?.web_search) };
}

/**
 * The effort and connection `ref` would run with: what the side chat or the main conversation runs it with, else the
 * model's own defaults.
 */
export function sideSetting(model, choice, ref) {
  const option = model?.options?.find((item) => item.model === ref);
  const known = [sideSelection(model, choice), model?.current, model?.main].find((selection) => selection?.model === ref);
  return {
    effort: known ? known.effort : option?.default_effort ?? null,
    connection: known && option && connects(option, known.connection) ? known.connection : option?.default_connection ?? null,
  };
}

/**
 * The choice after picking the model `ref` (with `effort` or `connection`, when given; else `sideSetting`'s).
 * Null when it is what the side chat runs.
 */
export function pickSideModel(model, choice, ref, effort, connection) {
  const option = offered(model, ref);
  if (!option || (connection !== undefined && !connects(option, connection))) return choice;
  const setting = sideSetting(model, choice, ref);
  const picked = {
    model: ref,
    effort: effort !== undefined ? effort : setting.effort,
    connection: connection ?? setting.connection,
  };
  return sameSelection(picked, model.current) ? null : picked;
}

/** A choice the Host now runs, or no longer offers, is dropped. */
export function settleSideChoice(model, choice) {
  if (!choice || !model) return choice;
  const option = offered(model, choice.model);
  const gone = !option || (choice.connection && !connects(option, choice.connection));
  return sameSelection(choice, model.current) || gone ? null : choice;
}

export function sideReasonText(reason) {
  return REASONS[reason?.code] ?? (reason?.message || t("Side chat isn't available for this conversation."));
}

export function isTooLong(text) {
  return new TextEncoder().encode(text).length > SIDE_TEXT_MAX_BYTES;
}

export function turnFromServer(turn) {
  let status = turn.status === "completed" || turn.status === "failed" ? turn.status : "in_progress";
  if (status === "failed" && isCancelledError({ message: turn.error })) status = "stopped";
  return {
    id: turn.request_id ?? `row-${turn.interaction_id}`,
    requestId: turn.request_id ?? null,
    question: turn.question ?? "",
    response: turn.response ?? "",
    status,
    error: turn.error ?? null,
    record: null,
  };
}

const FINISHED = new Set(["completed", "failed", "stopped"]);

/**
 * The Host's turns, except that one this tab streamed to its end is kept: it has the thinking, and a read asked for
 * before the end would take the answer back.
 */
export function mergeTurns(local, served) {
  const known = new Map(local.map((turn) => [turn.id, turn]));
  return served.map(turnFromServer).map((next) => {
    const kept = known.get(next.id);
    if (!kept || !FINISHED.has(kept.status)) return next;
    return next.status === kept.status || next.status === "in_progress" ? kept : next;
  });
}
