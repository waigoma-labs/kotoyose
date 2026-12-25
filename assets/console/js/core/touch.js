// What opening a screen, menu, dialog or drawer may focus. On a device whose main input is touch, focusing a text field
// raises the on-screen keyboard over what was just opened, so the focus goes to something that does not.

/** Whether the main input is touch. A PC with a mouse and keyboard (also one with a touch screen) is not. */
export function isTouchInput(env = globalThis) {
  return Boolean(env.matchMedia?.("(pointer: coarse)")?.matches);
}

/**
 * The element to focus when something opens: the text field `field`, or on touch `fallback` (a frame, a close button;
 * null leaves the focus where it is). Not for a control pressed in order to type, such as Rename or Edit.
 */
export function openingFocus(field, fallback = null, env = globalThis) {
  return isTouchInput(env) ? fallback : field;
}
