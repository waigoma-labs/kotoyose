import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../../tests/support/fake-dom.mjs";

test("the drawer opens on its search, or on its close button on a touch device", async () => {
  const { body, document } = installFakeDom();
  const { createSidebarDrawer } = await import("./sidebar-drawer.js");
  const original = globalThis.matchMedia;
  try {
    for (const touch of [false, true]) {
      globalThis.matchMedia = (query) => ({ matches: touch && query === "(pointer: coarse)" });
      const drawer = createSidebarDrawer();
      const search = document.createElement("input");
      const sidebar = document.createElement("aside");
      sidebar.append(drawer.closeButton, search);
      body.append(sidebar);
      drawer.bind(sidebar, search);
      drawer.open();
      assert.equal(drawer.isOpen(), true);
      assert.equal(document.activeElement, touch ? drawer.closeButton : search);
      drawer.close();
      assert.equal(drawer.isOpen(), false);
      assert.equal(document.activeElement, drawer.toggle);
      drawer.cleanup();
    }
  } finally {
    globalThis.matchMedia = original;
  }
});
