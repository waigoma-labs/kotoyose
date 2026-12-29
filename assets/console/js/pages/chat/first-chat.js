// What a first chat can start from. Shown only while there are no conversations yet.

import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";

const IDEAS = [
  t("Look at this folder and explain what is in it."),
  t("Find one thing to improve here. Tell me your plan before you change anything."),
  t("Make a simple web page in this folder that introduces me."),
];

/** `onPick(text)` puts an idea into the message box; nothing is sent. */
export function firstChatIdeas(onPick) {
  return el("div", { class: "chat-ideas" },
    el("p", { class: "hint" }, t("Try one of these, or write your own. You can edit it before you send it.")),
    IDEAS.map((text) => el("button", { class: "btn chat-idea", type: "button", onclick: () => onPick(text) }, text)));
}
