// Settings > General: where conversations are kept, and what happens to them on a restart or when a child connects.

import { el } from "../../core/dom.js";
import { pageHeader } from "../../components/page.js";
import { childAutoCard } from "../machine/child-auto.js";
import { resumeCard } from "../machine/resume.js";
import { storageCard } from "../machine/storage.js";

export function renderGeneral(main, { title = "General" } = {}) {
  main.append(
    pageHeader({ title, subtitle: "Where your data is kept, and what happens after a restart." }),
    el("div", { class: "page-stack" }, storageCard(), resumeCard(), childAutoCard()),
  );
}
