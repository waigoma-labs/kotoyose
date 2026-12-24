// Pure rules of the side chat: its turns as the panel holds them, how a read of the Host is merged into them, and the
// texts for why a conversation cannot use it. No DOM here.
//
// A turn is `{ id, requestId, question, response, status, error, record }`. `status` is "in_progress" (being streamed),
// "completed", "failed", "stopped", "unsent" (the send was never confirmed) or "lost" (its stream could not be followed).
// `record` is the turn reducer's record when this tab streamed it (it holds the thinking), else null.

import { isCancelledError } from "./turn-status.js";

export const SIDE_TEXT_MAX_BYTES = 32 * 1024;

const REASONS = Object.freeze({
  side_unsupported_driver: "Side chat needs a Claude or OpenAI-compatible model; this agent can't run without tools.",
  side_unsupported_child: "Side chat isn't available for conversations that run on a Child.",
  side_consent_required: "Sharing this conversation with its model needs your consent, which side chat doesn't ask for.",
  side_connection_missing: "The connection this conversation used is no longer configured.",
  side_parent_not_ready: "Side chat isn't ready yet. It will be once the conversation is under way.",
  side_parent_not_found: "There is no saved conversation to ask about.",
  side_of_side: "A side chat can't have a side chat of its own.",
});

/*
 * The model of a side chat. `model` is what the Host says: `{ current, main, options }`, where `current` and `main`
 * (the main conversation's) are `{ model, effort }` and an option is `{ model, provider, label, efforts,
 * default_effort, older, disabled }`. `choice` is what the owner picked and no question has used yet (null: none).
 */

export function sameSelection(a, b) {
  return (a?.model ?? null) === (b?.model ?? null) && (a?.effort ?? null) === (b?.effort ?? null);
}

/** What the next question runs with. */
export const sideSelection = (model, choice) => choice ?? model?.current ?? null;

const offered = (model, ref) => model?.options?.find((option) => option.model === ref && !option.disabled);

/**
 * The choice after picking the model `ref` (and `effort`, when given). Without one, a model the side chat or the main
 * conversation runs keeps their effort; another takes its own default. Null when it is what the side chat runs.
 */
export function pickSideModel(model, choice, ref, effort) {
  const option = offered(model, ref);
  if (!option) return choice;
  const known = [sideSelection(model, choice), model.current, model.main].find((selection) => selection?.model === ref);
  const picked = { model: ref, effort: effort !== undefined ? effort : known ? known.effort : option.default_effort ?? null };
  return sameSelection(picked, model.current) ? null : picked;
}

/** A choice the Host now runs, or no longer offers, is dropped. */
export function settleSideChoice(model, choice) {
  if (!choice || !model) return choice;
  return sameSelection(choice, model.current) || !offered(model, choice.model) ? null : choice;
}

export function sideReasonText(reason) {
  return REASONS[reason?.code] ?? (reason?.message || "Side chat isn't available for this conversation.");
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
