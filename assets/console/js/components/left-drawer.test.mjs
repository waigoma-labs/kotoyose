import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../tests/support/fake-dom.mjs";

test("the drawer opens on its search, or on its close button on a touch device", async () => {
  const { body, document } = installFakeDom();
  const { createLeftDrawer } = await import("./left-drawer.js");
  const original = globalThis.matchMedia;
  try {
    for (const touch of [false, true]) {
      globalThis.matchMedia = (query) => ({ matches: touch && query === "(pointer: coarse)" });
      const drawer = createLeftDrawer({ id: "list", label: "Chats", closeLabel: "Close chats" });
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

test("the focus goes back to the button that asked for the drawer, or nowhere", async () => {
  const { body, document } = installFakeDom();
  const { createLeftDrawer } = await import("./left-drawer.js");
  const drawer = createLeftDrawer({ id: "menu", label: "Menu", closeLabel: "Close menu" });
  const panel = document.createElement("div");
  const other = document.createElement("button");
  panel.append(drawer.closeButton);
  body.append(drawer.toggle, other, panel);
  drawer.bind(panel);
  drawer.open({ returnTo: other });
  assert.equal(document.activeElement, drawer.closeButton);
  assert.equal(other.inert, true);
  drawer.close();
  assert.equal(document.activeElement, other);
  assert.equal(other.inert, false);
  drawer.open();
  drawer.close({ restoreFocus: false });
  assert.notEqual(document.activeElement, drawer.toggle);
  drawer.cleanup();
});
