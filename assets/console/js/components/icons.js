// Small line icons for the focus view. Drawn here (24x24, stroke, one filled square) so no icon library is needed.
import { svgEl } from "../core/dom.js";

const SHAPES = {
  compose: [["path", { d: "M12 4H6.5A2.5 2.5 0 0 0 4 6.5v11A2.5 2.5 0 0 0 6.5 20h11a2.5 2.5 0 0 0 2.5-2.5V12" }],
    ["path", { d: "M17.5 3.5l3 3L12 15l-3.5.5L9 12z" }]],
  "folder-plus": [["path", { d: "M3 7a2 2 0 0 1 2-2h4l2 2.5h8a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" }],
    ["path", { d: "M12 10.5v5M9.5 13h5" }]],
  globe: [["circle", { cx: 12, cy: 12, r: 8.5 }], ["path", { d: "M3.5 12h17M12 3.5c2.6 2.4 3.9 5.2 3.9 8.5s-1.3 6.1-3.9 8.5c-2.6-2.4-3.9-5.2-3.9-8.5s1.3-6.1 3.9-8.5z" }]],
  search: [["circle", { cx: 11, cy: 11, r: 6.5 }], ["path", { d: "M16 16l4.5 4.5" }]],
  gear: [["path", { d: "M19.03 10.46 L21.35 10.33 L21.35 13.67 L19.03 13.54 L18.06 15.88 L19.79 17.43 L17.43 19.79 L15.88 18.06 L13.54 19.03 L13.67 21.35 L10.33 21.35 L10.46 19.03 L8.12 18.06 L6.57 19.79 L4.21 17.43 L5.94 15.88 L4.97 13.54 L2.65 13.67 L2.65 10.33 L4.97 10.46 L5.94 8.12 L4.21 6.57 L6.57 4.21 L8.12 5.94 L10.46 4.97 L10.33 2.65 L13.67 2.65 L13.54 4.97 L15.88 5.94 L17.43 4.21 L19.79 6.57 L18.06 8.12Z" }], ["circle", { cx: 12, cy: 12, r: 3 }]],
  "panel-right": [["rect", { x: 3.5, y: 4.5, width: 17, height: 15, rx: 2.5 }], ["path", { d: "M14.5 4.5v15" }]],
  "panel-left": [["rect", { x: 3.5, y: 4.5, width: 17, height: 15, rx: 2.5 }], ["path", { d: "M9.5 4.5v15" }]],
  console: [["rect", { x: 4, y: 4, width: 6.5, height: 6.5, rx: 1.5 }], ["rect", { x: 13.5, y: 4, width: 6.5, height: 6.5, rx: 1.5 }],
    ["rect", { x: 4, y: 13.5, width: 6.5, height: 6.5, rx: 1.5 }], ["rect", { x: 13.5, y: 13.5, width: 6.5, height: 6.5, rx: 1.5 }]],
  more: [["path", { d: "M5.5 12h.01M12 12h.01M18.5 12h.01" }]],
  plus: [["path", { d: "M12 5v14M5 12h14" }]],
  "chevron-down": [["path", { d: "M6 9.5l6 6 6-6" }]],
  "chevron-left": [["path", { d: "M14.5 6l-6 6 6 6" }]],
  "chevron-right": [["path", { d: "M9.5 6l6 6-6 6" }]],
  "arrow-up": [["path", { d: "M12 19V5M6 11l6-6 6 6" }]],
  close: [["path", { d: "M6 6l12 12M18 6L6 18" }]],
  home: [["path", { d: "M4 11l8-6.5 8 6.5v7.5a1.5 1.5 0 0 1-1.5 1.5h-13A1.5 1.5 0 0 1 4 18.5z" }], ["path", { d: "M9.5 20v-6h5v6" }]],
  "folder-up": [["path", { d: "M3 7a2 2 0 0 1 2-2h4l2 2.5h8a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" }],
    ["path", { d: "M12 16v-5.5M9.5 13l2.5-2.5 2.5 2.5" }]],
  folder: [["path", { d: "M3 7a2 2 0 0 1 2-2h4l2 2.5h8a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" }]],
  person: [["circle", { cx: 12, cy: 8.5, r: 3.5 }], ["path", { d: "M5 19.5c.8-3.6 3.5-5.5 7-5.5s6.2 1.9 7 5.5" }]],
  wrench: [["path", { d: "M14.8 5.2a4 4 0 0 0-4.6 5.1L4.9 15.6a1.9 1.9 0 0 0 2.7 2.7l5.3-5.3a4 4 0 0 0 5.1-4.6l-2.4 2.4-2.1-.5-.5-2.1z" }]],
  branch: [["circle", { cx: 7, cy: 6, r: 2.2 }], ["circle", { cx: 7, cy: 18, r: 2.2 }], ["circle", { cx: 17, cy: 8, r: 2.2 }],
    ["path", { d: "M7 8.2v7.6M17 10.2c0 3.6-4.5 3.4-8.4 5.9" }]],
  shield: [["path", { d: "M12 3.5l7 2.8v5.4c0 4.3-2.9 7.4-7 8.8-4.1-1.4-7-4.5-7-8.8V6.3z" }]],
  filter: [["path", { d: "M4 7h9M17 7h3M4 17h3M11 17h9" }], ["circle", { cx: 15, cy: 7, r: 2 }], ["circle", { cx: 9, cy: 17, r: 2 }]],
  chat: [["path", { d: "M5.5 5h13A2.5 2.5 0 0 1 21 7.5v7a2.5 2.5 0 0 1-2.5 2.5H11l-4.5 3.5V17h-1A2.5 2.5 0 0 1 3 14.5v-7A2.5 2.5 0 0 1 5.5 5z" }]],
  list: [["path", { d: "M8.5 7h11M8.5 12h11M8.5 17h11M4.5 7h.01M4.5 12h.01M4.5 17h.01" }]],
  diff: [["rect", { x: 3.5, y: 3.5, width: 17, height: 17, rx: 3 }], ["path", { d: "M12 7.5v6M9 10.5h6M9 16h6" }]],
  file: [["path", { d: "M6.5 3.5h7L19 9v10a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 5 19V5a1.5 1.5 0 0 1 1.5-1.5z" }], ["path", { d: "M13.5 3.5V9H19M8.5 13h7M8.5 16.5h7" }]],
  agents: [["circle", { cx: 12, cy: 6.5, r: 2.5 }], ["circle", { cx: 6, cy: 17.5, r: 2.5 }], ["circle", { cx: 18, cy: 17.5, r: 2.5 }],
    ["path", { d: "M12 9v3M12 12H6.5a.5.5 0 0 0-.5.5V15M12 12h5.5a.5.5 0 0 1 .5.5V15" }]],
  // The one filled shape: a Stop control reads as a solid square.
  stop: [["rect", { x: 6, y: 6, width: 12, height: 12, rx: 2, fill: "currentColor" }]],
  monitor: [["rect", { x: 3, y: 4.5, width: 18, height: 12, rx: 2 }], ["path", { d: "M8.5 20h7M12 16.5V20" }]],
  eye: [["path", { d: "M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z" }], ["circle", { cx: 12, cy: 12, r: 3 }]],
  code: [["path", { d: "M8 7.5L3.5 12 8 16.5M16 7.5l4.5 4.5-4.5 4.5M13.5 5l-3 14" }]],
  copy: [["rect", { x: 8.5, y: 8.5, width: 12, height: 12, rx: 2 }], ["path", { d: "M15.5 8.5V5.5a2 2 0 0 0-2-2h-8a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h3" }]],
  check: [["path", { d: "M5 12.5l4.5 4.5L19 7.5" }]],
  download: [["path", { d: "M12 4v11M7.5 11l4.5 4.5 4.5-4.5M5 19.5h14" }]],
  // Back into the message box, which is down and to the left of what is being copied.
  insert: [["path", { d: "M19.5 5v5.5a3 3 0 0 1-3 3H5M9.5 9L5 13.5 9.5 18" }]],
  info: [["circle", { cx: 12, cy: 12, r: 8.5 }], ["path", { d: "M12 11v5M12 8h.01" }]],
  retry: [["path", { d: "M19.5 12a7.5 7.5 0 1 1-2.2-5.3M18 3v4h-4" }]],
  sync: [["path", { d: "M5 10a7.5 7.5 0 0 1 13-3.2L20 9M20 4.5V9h-4.5M19 14a7.5 7.5 0 0 1-13 3.2L4 15M4 19.5V15h4.5" }]],
};

export const ICON_NAMES = Object.freeze(Object.keys(SHAPES));

/** An inline <svg> for `name`; it takes the surrounding text colour and is hidden from assistive tech. */
export function icon(name, { size = 18 } = {}) {
  const shapes = SHAPES[name];
  if (!shapes) throw new Error(`Unknown icon: ${name}`);
  return svgEl("svg", {
    width: size, height: size, viewBox: "0 0 24 24", fill: "none", stroke: "currentColor",
    "stroke-width": 1.75, "stroke-linecap": "round", "stroke-linejoin": "round",
    "aria-hidden": "true", focusable: "false", class: "icon",
  }, shapes.map(([tag, props]) => svgEl(tag, props)));
}
