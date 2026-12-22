// デスクトップアプリの偽物: `chrome.webview` で `File` を受け、`kotoyose:file-placed` で答える。
// `installFakeDom` の `window` に足し、`remove` で元に戻す。

export function fakeDesktopApp({ files = true } = {}) {
  const listeners = [];
  const posted = [];
  const ipc = [];
  const app = {
    posted, ipc, listeners,
    /** `postMessageWithAdditionalObjects` を投げさせる。 */
    broken: false,
    /** 直前に渡された `{message, objects}` の id。 */
    get id() { return posted.at(-1)?.message.id; },
    async emit(detail) {
      for (const listener of [...listeners]) listener({ detail });
      for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
    },
    remove() {
      for (const name of ["addEventListener", "removeEventListener", "kotoyoseDesktop", "chrome", "ipc"]) delete window[name];
    },
  };
  Object.assign(window, {
    addEventListener(name, listener) { if (name === "kotoyose:file-placed") listeners.push(listener); },
    removeEventListener(name, listener) {
      const at = name === "kotoyose:file-placed" ? listeners.indexOf(listener) : -1;
      if (at >= 0) listeners.splice(at, 1);
    },
    kotoyoseDesktop: { version: "2.6.0", toast: true, files },
    chrome: {
      webview: {
        postMessageWithAdditionalObjects(message, objects) {
          if (app.broken) throw new Error("unsupported object");
          // wry の受け口が文字列しか読めないので、アプリも文字列だけを受ける。
          if (typeof message !== "string") throw new Error("the app reads strings only");
          posted.push({ message: JSON.parse(message), objects });
        },
      },
    },
    ipc: { postMessage: (text) => ipc.push(JSON.parse(text)) },
  });
  return app;
}
