// Settings > Automation: work Kotoyose does with a model of its own, or sends without being asked. All of it is optional.

import { el } from "../../core/dom.js";
import { pageHeader } from "../../components/page.js";
import { approvalJudgeCard } from "../machine/approval-judge.js";
import { sourceInspectionCard } from "../machine/source-inspection.js";
import { titleGenerationCard } from "../machine/title-generation.js";
import { usageWindowsCard } from "../machine/usage-windows.js";

export function renderAutomation(main, { title = "Automation" } = {}) {
  main.append(
    pageHeader({ title, subtitle: "Optional. Small jobs an AI model does for you. Each one does nothing until you choose a model for it." }),
    el("div", { class: "page-stack" }, titleGenerationCard(), approvalJudgeCard(), sourceInspectionCard(), usageWindowsCard()),
  );
}
