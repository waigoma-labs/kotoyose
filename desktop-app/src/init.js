// The app window's marker, injected into every page before its own scripts (see page.rs, which calls it with the
// app's version and whether it can show toasts). The node tests run this file as it is.
(function (version, toast) {
  Object.defineProperty(window, "kotoyoseDesktop", {
    value: Object.freeze({
      version: version,
      get toast() { return toast; },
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
