// Toolsets: edit the resources, approval and delegation limits a compose alias brings.

import { modelChoices } from "../../components/model-label.js";
import { api } from "../../core/api.js";
import { counted, t } from "../../core/i18n.js";
import { SKILLS_MODES, SKILLS_MODE_SHORT_LABELS } from "../../core/skills-modes.js";
import { el } from "../../core/dom.js";
import { copyName, duplicateItem, entityForm, entityHash, entityPage, SAVED } from "../../components/entity-page.js";
import { segmentedControl, textInput } from "../../components/form.js";
import { childMcpNote, mcpOptions } from "../../components/child-mcps.js";
import { descriptionField, itemList, propertyRows } from "../../components/settings-parts.js";
import { loadTags, tagChips } from "../../components/tags-field.js";
import { APPROVAL_NAMES, APPROVAL_TITLES } from "../chat/selection/selection-model.js";
import { autoWakeDefault } from "../settings/auto-wake-model.js";
import { turnLimitMinutes } from "../settings/turn-limit-model.js";
import { catalogNotice, loadCatalog } from "../library-components/sections.js";
import { TEAM_COMPONENTS, composeUsers, presetChoices, toolsetBody } from "../library-components/component-model.js";

const REFERENCES = [
  { key: "prompts", kind: "prompt", title: t("Prompts"), unit: t("prompt"), ordered: true, note: t("joined in this order") },
  { key: "skills", kind: "skill", title: t("Skills"), unit: "skill" },
  { key: "mcps", kind: "mcp", title: t("MCP servers"), unit: t("MCP server") },
  { key: "delegates", kind: "alias", title: t("Hands work to"), unit: "alias", units: "aliases" },
];
const SKILLS_LABEL = t("Skills reach it as");
const SKILLS_CHOICES = SKILLS_MODES.map((value) => ({ value, label: SKILLS_MODE_SHORT_LABELS[value] }));
const TEAM_LISTS = {
  models: { title: t("Models"), unit: t("model") },
  toolsets: { title: t("Toolsets"), unit: "toolset" },
  places: { title: t("Places"), unit: "place" },
};

/** Link to a named toolset editor. */
export const toolsetHash = (name) => entityHash("toolsets", name);

function segmentedField(label, options, initial) {
  let value = initial;
  const node = segmentedControl({ label, options, value, size: "sm", onChange: (next) => {
    value = next;
    node.dispatchEvent(new Event("change", { bubbles: true }));
  } });
  return { node, read: () => value };
}

function approvalField(label, options, value) {
  const choices = options.some((option) => option.value === value)
    ? options
    : [...options, { value, label: value }];
  return segmentedField(label, choices, value);
}

function teamEditor(team, catalog, tags, approvals) {
  const label = t("Let it set up new children");
  let enabled = Boolean(team);
  const components = TEAM_COMPONENTS.map(([key]) => {
    const { title, unit } = TEAM_LISTS[key];
    const options = key === "models"
      ? modelChoices(catalog)
      : (catalog?.[key] || []).map(({ name, description }) => ({
        value: name, label: name, description, tag: tags?.[unit]?.[name]?.[0],
      }));
    // Team checkboxes used to serialize in catalog order, with stale entries last.
    const order = [...new Set([...options.map(({ value }) => value), ...(team?.[key] || [])])];
    const selected = new Set(team?.[key] || []);
    const list = itemList({ title, unit, items: order.filter((name) => selected.has(name)), options });
    return { key, node: list.node, read: () => {
      const picked = new Set(list.read());
      return order.filter((name) => picked.has(name));
    } };
  });
  const maxApproval = approvalField(t("Approval up to"), approvals, team?.max_approval ?? "");
  const fields = el("div", { class: "toolset-team stack", hidden: !enabled },
    el("p", { class: "hint" }, t("A child it sets up may use only these.")),
    components.map(({ node }) => node),
    propertyRows([{ label: t("Approval up to"), control: maxApproval.node }]));
  const toggle = el("button", {
    type: "button", class: "switch", role: "switch", "aria-label": label, "aria-checked": String(enabled),
    onclick: () => {
      enabled = !enabled;
      toggle.setAttribute("aria-checked", String(enabled));
      fields.hidden = !enabled;
      toggle.dispatchEvent(new Event("change", { bubbles: true }));
    },
  });
  return {
    row: { label, control: toggle },
    fields,
    read: () => ({
      enabled,
      ...Object.fromEntries(components.map(({ key, read }) => [key, read()])),
      max_approval: maxApproval.read(),
    }),
  };
}

function backgroundEditor(background, globalAutoWake, globalMinutes) {
  // A blank field inherits the default in Settings › Limits; the placeholder shows that value in effect.
  const autoWake = textInput(background?.auto_wake ?? "", {
    type: "number", min: 0, max: 200, step: 1, placeholder: String(globalAutoWake),
    title: t`Empty uses the default in Settings (${globalAutoWake})`, "aria-label": t("Auto-wake turns"),
  });
  const timeoutMinutes = textInput(background?.timeout_minutes ?? "", {
    type: "number", min: 1, max: 1440, step: 1, placeholder: String(globalMinutes),
    title: t`Empty uses the default in Settings (${globalMinutes})`, "aria-label": t("Child timeout (minutes)"),
  });
  return {
    rows: [
      { label: t("Auto-resume when a child finishes"), control: el("div", { class: "toolset-number" },
        t("up to"), autoWake, t("times in a row "), el("span", { class: "hint" }, t("(0 = off)"))) },
      { label: t("Children stop after"), control: el("div", { class: "toolset-number" }, timeoutMinutes, t("min")) },
    ],
    read: () => ({ auto_wake: autoWake.value, timeout_minutes: timeoutMinutes.value }),
  };
}

function usedBy(aliases) {
  if (!aliases.length) return null;
  return el("p", { class: "small muted" }, t("Used by "),
    aliases.flatMap((alias, index) => [index ? ", " : null, el("a", { href: entityHash("aliases", alias) }, alias)]));
}

/** Render the toolset list and selected editor. */
export async function renderToolsets(main, context) {
  const { config, refresh } = context;
  const [{ catalog, error }, { tags, error: tagsError }, children] = await Promise.all([loadCatalog(), loadTags(),
    api.children().then((result) => result.children ?? []).catch(() => null)]);
  if (!main.isConnected) return;
  const toolsetTags = tags?.toolset;
  const [defaultApproval, ...presets] = presetChoices(catalog);
  const approvals = [
    { ...defaultApproval, label: t("Default"), title: defaultApproval.label },
    ...presets.map((option) => ({ ...option, label: APPROVAL_NAMES[option.value] ?? option.label, title: APPROVAL_TITLES[option.value] ?? option.label })),
  ];
  return entityPage(main, context, {
    route: "toolsets",
    title: t("Toolsets"),
    newLabel: t("New toolset"),
    singular: "toolset",
    items: config.toolsets || {},
    emptyText: t("No toolsets yet."),
    notices: [catalogNotice(error)],
    tagKind: "toolset",
    tagsByName: toolsetTags,
    row: (name, toolset) => {
      const count = composeUsers(catalog, "toolset", name).length;
      const usage = counted(count, "alias", "aliases");
      return {
        sub: toolset.description || null,
        aside: el("span", { title: t`Used by ${usage}` }, usage),
      };
    },
    editor: ({ name, isNew, value: saved }) => {
      const toolsets = config.toolsets || {};
      const asked = isNew ? context.query?.get("from") : null;
      const from = asked && Object.hasOwn(toolsets, asked) ? asked : null;
      const value = from ? toolsets[from] : saved;
      const description = descriptionField(value.description);
      const references = REFERENCES.map(({ key, kind, ...list }) => {
        const entries = key === "delegates" ? { ...config.pools, ...config.aliases } : config[key];
        const options = Object.entries(entries || {}).map(([value, entry]) => ({
          value, label: value, description: entry?.description, tag: tags?.[kind]?.[value]?.[0],
        }));
        const extra = key === "mcps"
          ? { options: mcpOptions(options, children), describe: (reference) => childMcpNote(reference, children) } : { options };
        return { key, ...itemList({ ...list, ...extra, items: [...new Set(value[key] || [])] }) };
      });
      const approval = approvalField(t("Default approval"), approvals, value.approval ?? "");
      const team = teamEditor(value.team, catalog, tags, approvals);
      const background = backgroundEditor(value.background, autoWakeDefault(config), turnLimitMinutes(config));
      const skillsMode = segmentedField(SKILLS_LABEL, SKILLS_CHOICES, value.skills_mode ?? "index");
      const tagList = tagChips("toolset", isNew ? null : name, toolsetTags?.[isNew ? from : name] ?? [], {
        error: tagsError, suggestions: Object.values(toolsetTags || {}).flat(),
      });
      const { form, isDirty } = entityForm({
        name: isNew ? null : name,
        initialName: from ? copyName(from, toolsets) : "",
        header: { description, tags: tagList, status: isNew ? from && el("p", { class: "small muted" }, t`Copied from ${from}`) : usedBy(composeUsers(catalog, "toolset", name)) },
        menuItems: isNew ? [] : [duplicateItem("toolsets", name)],
        sections: [
          propertyRows([{ label: t("Default approval"), control: approval.node }]),
          references.map(({ node }) => node),
          el("details", { class: "sub-section" }, el("summary", { class: "sub-title" }, t("Advanced")),
            el("div", { class: "details-body" },
              propertyRows([{ label: SKILLS_LABEL, control: skillsMode.node }]),
              el("section", { class: "sub-section", "aria-label": t("When it hands work off") },
                el("h3", { class: "sub-title" }, t("When it hands work off")),
                propertyRows([...background.rows, team.row]), team.fields))),
        ],
        notice: context.notice,
        back: "#/toolsets",
        refresh,
        remove: () => api.deleteToolset(name),
        save: async (target) => {
          await api.putToolset(target, toolsetBody({
            description: description.value,
            ...Object.fromEntries(references.map(({ key, read }) => [key, read()])),
            skills_mode: skillsMode.read(),
            approval: approval.read(),
            team: team.read(),
            background: background.read(),
          }));
          await tagList.save(target);
          return isNew ? { hash: toolsetHash(target) } : { refresh: SAVED };
        },
      });
      return { body: form, isDirty };
    },
  });
}
