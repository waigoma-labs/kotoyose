// Machine: the "Safety check for sources" card on Settings > General. The model picked here reads a skill or plugin before it is imported.

import { api } from "../../core/api.js";
import { modelSettingCard } from "./title-generation.js";

const COPY = {
  title: "Safety check for sources",
  label: "Let an AI model read skills and plugins before you import them",
  perHour: "Model calls per hour",
  empty: "Saved, but only the built-in rules are used: add a model.",
  load: () => api.sourceInspectionSettings(),
  save: (body) => api.saveSourceInspectionSettings(body),
  sent: "When you preview or update a source, its files are sent to the selected model. It gets no tools and cannot run anything.",
  explain: [
    "Built-in rules always check for hidden text, encoded commands and similar signs, even without a model.",
    "If something looks dangerous, the import stops until you confirm that you have read the reasons.",
    "Private and local sources are never sent to a connection that may train on them.",
    "A large source uses up to 4 calls. Subscription connections count against your plan's usage.",
    "The check can miss things. It does not replace importing only from people you trust.",
  ],
};

export const sourceInspectionCard = () => modelSettingCard(COPY);
