// The app window's marker, injected into every page before its own scripts (see page.rs, which calls it with the
// app's version, whether it can show toasts and whether a Child is installed next to it). The node tests run this file as it is.
(function (version, toast, child) {
  Object.defineProperty(window, "kotoyoseDesktop", {
    value: Object.freeze({
      version: version,
      get toast() { return toast; },
      // True when the window can switch between the Console and this computer's Child (see child.rs).
      child: child,
      // True once the app can take a `File` (see place.rs, which sets the mark after it registers the handler).
      get files() { return window.__kotoyoseDesktopFiles === true; },
    }),
    enumerable: true,
  });
  // The app calls this once it cannot show toasts. `failed`, when given, is a notification it could not show:
  // `{id, kind, conversation_title, conversation_key, tag}`, for the page to show its own way.
  Object.defineProperty(window, "__kotoyoseToastOff", {
    value: function (failed) {
      toast = false;
      if (failed) window.dispatchEvent(new CustomEvent("kotoyose:toast-failed", { detail: failed }));
    },
  });
})
