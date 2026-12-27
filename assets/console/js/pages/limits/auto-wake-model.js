// Limits: pure helpers for the automatic-resume limit. It is how many times in a row a parent may be woken when its children finish; 0 means never wake.

import { t } from "../../core/i18n.js";

/** The built-in value used when the setting is not configured (the server's DEFAULT_AUTO_WAKE). */
export const DEFAULT_AUTO_WAKE = 30;

/** The global default in effect, read from the configuration the Console already has (`settings.auto_wake_default`). */
export function autoWakeDefault(config) {
  const value = config?.settings?.auto_wake_default;
  return Number.isInteger(value) && value >= 0 && value <= 200 ? value : DEFAULT_AUTO_WAKE;
}

/**
 * Validate the typed count against the bounds the server reports (the server still has the last word).
 * @returns {{ value: number } | { error: string }}
 */
export function parseAutoWake(text, bounds) {
  const raw = String(text ?? "").trim();
  const value = Number(raw);
  if (!/^\d+$/.test(raw) || !Number.isSafeInteger(value) || value < bounds.min || value > bounds.max) {
    return { error: t`Enter a whole number from ${bounds.min} to ${bounds.max}.` };
  }
  return { value };
}
