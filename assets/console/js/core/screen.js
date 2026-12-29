// The two widths where the layout changes, as the CSS has them.

/** A phone: the chat list and the side pane are drawers. */
export const PHONE = "(max-width: 640px)";
/** One column: the Console's menu is a drawer. */
export const NARROW = "(max-width: 900px)";

export const matches = (query) => Boolean(globalThis.matchMedia?.(query)?.matches);
