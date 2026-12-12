// The composer's context pie: how full the model's context window is after the latest turn.
import { svgEl, el } from "../../core/dom.js";
import { computeContextOccupancy } from "./chat-metrics.js";

const RADIUS = 8;
const CENTER = 9;
// Same steps the status bar uses for its tone (chat-metrics.js CONTEXT_TONE_THRESHOLDS), as colour names here.
const WARN_AT = 80;
const CRITICAL_AT = 95;

/** 21.9k / 400k / 1.2M: one decimal below 100k so a small window still reads precisely. */
export function compactTokens(value) {
  if (value < 1000) return String(Math.round(value));
  if (value < 100_000) return `${(value / 1000).toFixed(1).replace(/\.0$/, "")}k`;
  if (value < 1_000_000) return `${Math.round(value / 1000)}k`;
  return `${(value / 1_000_000).toFixed(1).replace(/\.0$/, "")}M`;
}

/** The ring's numbers for `context` ({ tokens, window }), or null while either one is unknown. */
export function contextMeterModel(context) {
  const { tokens, window, ratio, percent } = computeContextOccupancy(context?.tokens, context?.window);
  if (percent === null || ratio === null) return null;
  const tone = percent >= CRITICAL_AT ? "is-critical" : percent >= WARN_AT ? "is-warning" : "";
  return {
    percent,
    fraction: Math.max(0, Math.min(1, ratio)),
    tone,
    label: `Context ${percent}% · ${compactTokens(tokens)} of ${compactTokens(window)} tokens`,
  };
}

/** The pie sector (SVG path) for `fraction` of the circle, starting at 12 o'clock. */
export function pieSector(fraction) {
  if (fraction <= 0) return "";
  const top = `${CENTER} ${CENTER - RADIUS}`;
  if (fraction >= 0.9995) return `M${CENTER} ${CENTER - RADIUS} A${RADIUS} ${RADIUS} 0 1 1 ${CENTER} ${CENTER + RADIUS} A${RADIUS} ${RADIUS} 0 1 1 ${top} Z`;
  const angle = fraction * 2 * Math.PI;
  const x = (CENTER + RADIUS * Math.sin(angle)).toFixed(2);
  const y = (CENTER - RADIUS * Math.cos(angle)).toFixed(2);
  return `M${CENTER} ${CENTER} L${top} A${RADIUS} ${RADIUS} 0 ${fraction > 0.5 ? 1 : 0} 1 ${x} ${y} Z`;
}

/** The pie as a button; `onOpen` shows the Context tab. Hidden until a turn reports both numbers. */
export function mountContextMeter(onOpen) {
  const track = svgEl("circle", { class: "chat-context-track", cx: CENTER, cy: CENTER, r: RADIUS });
  const fill = svgEl("path", { class: "chat-context-fill", d: "" });
  const svg = svgEl("svg", { width: 18, height: 18, viewBox: "0 0 18 18", fill: "none", "aria-hidden": "true", focusable: "false" }, track, fill);
  const pct = el("span", { class: "chat-context-pct", "aria-hidden": "true" });
  const node = el("button", { type: "button", class: "chat-context-meter", hidden: true, onclick: () => onOpen?.() }, svg, pct);
  return {
    node,
    update(context, { show = true } = {}) {
      const model = show ? contextMeterModel(context) : null;
      node.hidden = !model;
      if (!model) return;
      node.className = `chat-context-meter${model.tone ? ` ${model.tone}` : ""}`;
      node.setAttribute("title", model.label);
      node.setAttribute("aria-label", model.label);
      fill.setAttribute("d", pieSector(model.fraction));
      pct.textContent = `${model.percent}%`;
    },
  };
}
