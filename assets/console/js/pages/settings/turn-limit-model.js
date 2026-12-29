// Limits: pure helpers for the turn run-time limit, which the server stores in seconds and the form shows in minutes.

import { t } from "../../core/i18n.js";

/** Minutes to show for a stored number of seconds; a partial minute is rounded up. */
export function secondsToMinutes(seconds) {
  const value = Number(seconds);
  return Number.isFinite(value) && value > 0 ? Math.ceil(value / 60) : null;
}

/** The built-in limit used when the setting is not configured (the server's DEFAULT_TURN_TIMEOUT_SECONDS). */
const DEFAULT_TURN_TIMEOUT_SECONDS = 3600;

/** Minutes one reply may take, read from the configuration the Console already has (`settings.turn_timeout_seconds`). */
export function turnLimitMinutes(config) {
  return secondsToMinutes(config?.settings?.turn_timeout_seconds) ?? secondsToMinutes(DEFAULT_TURN_TIMEOUT_SECONDS);
}

/** Whole minutes typed as text, or null when it is not a positive integer. */
export function parseMinutes(text) {
  const raw = String(text ?? "").trim();
  if (!/^\d+$/.test(raw)) return null;
  const minutes = Number(raw);
  return Number.isSafeInteger(minutes) && minutes > 0 ? minutes : null;
}

/**
 * Validate the minutes against the bounds the server reports in seconds (the server still has the last word).
 * @returns {{ seconds: number } | { error: string }}
 */
export function parseTurnLimit(text, bounds) {
  const minMinutes = Math.max(1, Math.ceil(bounds.min / 60));
  const maxMinutes = Math.floor(bounds.max / 60);
  const minutes = parseMinutes(text);
  if (minutes === null || minutes < minMinutes || minutes > maxMinutes) {
    return { error: t`Run time must be a whole number of minutes from ${minMinutes} to ${maxMinutes}.` };
  }
  return { seconds: minutes * 60 };
}
