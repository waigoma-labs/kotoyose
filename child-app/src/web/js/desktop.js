import { desktopSwitch } from './console/components/desktop-switch.js';
import { text } from './text.js';

// Inside the desktop app's window the mark at the top left goes back to the Console. In a browser it stays a mark.
export function bindDesktopSwitch(mayLeave) {
  if (window.kotoyoseDesktop?.child !== true || typeof window.ipc?.postMessage !== 'function') return;
  const mark = document.querySelector('.brand .brand-mark');
  const button = desktopSwitch({
    mark: mark.cloneNode(true),
    label: text.switchToConsole,
    onSwitch: async () => {
      if (await mayLeave()) window.ipc.postMessage(JSON.stringify({ type: 'open_console' }));
    },
  });
  mark.replaceWith(button);
}
