// Places: where a compose alias runs. A host place can isolate its work on this machine; a Child place runs on that
// Child. Its folders are the ones callers can browse and choose for a session (folders-field.js).

import { api, placementChoices } from "../../core/api.js";
import { t } from "../../core/i18n.js";
import { descriptionField, propertyRows } from "../../components/settings-parts.js";
import { entityForm, entityHash, entityPage, SAVED } from "../../components/entity-page.js";
import { selectInput } from "../../components/form.js";
import { usedBySection } from "../../components/used-by.js";
import { notice } from "../../components/states.js";
import { catalogNotice, loadCatalog } from "../library-components/sections.js";
import {
  ISOLATION_CHOICES, composeUsers, isChildMachine, machineChoices, machineHeading, placeBody, placesByMachine,
} from "../library-components/component-model.js";
import { placeFolders } from "./folders-field.js";

export const placeHash = (name) => entityHash("places", name);

async function loadChildren() {
  try {
    return { children: (await api.children()).children || [], error: null };
  } catch (error) {
    return { children: [], error: error.message };
  }
}

function childrenNotice(error) {
  return error ? notice(t`Could not load the enrolled Children: ${error}`) : null;
}

export async function renderPlaces(main, context) {
  const { config, refresh } = context;
  // A failed children request leaves Host as the only machine to choose; the notice says why.
  const [{ children, error: childrenError }, { catalog, error }] = await Promise.all([loadChildren(), loadCatalog()]);
  if (!main.isConnected) return;
  const catalogPlaces = new Map((catalog?.places || []).map((place) => [place.name, place]));
  return entityPage(main, context, {
    route: "places",
    title: t("Places"),
    subtitle: t("Choose where a compose alias runs and which folders it can use there."),
    newLabel: t("New place"),
    singular: "place",
    items: placesByMachine(config.places),
    ordered: true,
    groupBy: machineHeading,
    emptyText: t("No places yet. Create one to say where work runs and which folders it may use."),
    notices: [catalogNotice(error), childrenNotice(childrenError)],
    row: (_name, place) => ({ sub: place.cwd || null }),
    editor: ({ name, isNew, value }) => {
      const machine = selectInput(value.on ?? "host", machineChoices(children), { "aria-label": t("Machine") });
      const isolationChoices = placementChoices(ISOLATION_CHOICES);
      const onlyLocal = isolationChoices.length < 2 && (value.isolation ?? "local") === "local";
      const isolation = selectInput(value.isolation ?? "local", isolationChoices, { "aria-label": t("Isolation") },
        { staleLabel: () => t("isolated (not available on this host)") });
      const catalogPlace = isNew ? null : catalogPlaces.get(name) || null;
      const place = placeFolders({ name: isNew ? null : name, value, browse: catalogPlace?.browse ?? null, children });
      const description = descriptionField(value.description);
      const rows = propertyRows([
        { label: t("Machine"), control: machine, hint: t("Host runs on this machine; a Child runs on that enrolled machine.") },
        { label: t("Isolation"), control: isolation, hint: t("Host places only. Isolated work runs in a sandbox on this machine.") },
        { label: t("Folders"), control: place.folders },
        { label: t("Default folder"), control: place.defaultFolder, hint: t("Where work starts when no folder is chosen.") },
      ]);
      const syncIsolation = () => rows.setRowHidden(isolation, isChildMachine(machine.value) || onlyLocal);
      machine.addEventListener("change", () => {
        syncIsolation();
        place.setMachine(machine.value);
      });
      syncIsolation();
      const { form, isDirty } = entityForm({
        name: isNew ? null : name,
        header: { description },
        sections: [
          rows,
          isNew ? null : usedBySection(composeUsers(catalog, "place", name), { singular: "place", who: t("compose alias") }),
        ],
        notice: context.notice,
        back: "#/places",
        refresh,
        remove: () => api.deletePlace(name),
        save: async (target) => {
          const body = placeBody({
            on: machine.value,
            isolation: isolation.value,
            ...place.read(),
            description: description.value,
          });
          try {
            await api.putPlace(target, body);
          } catch (error) {
            // The server's words name the config keys; say it with the labels of this form.
            if (/cwd outside roots/.test(error.message)) throw new Error(t("Default folder is not in Folders."));
            throw error;
          }
          return isNew ? { hash: placeHash(target) } : { refresh: SAVED };
        },
      });
      return { body: form, isDirty };
    },
  });
}
