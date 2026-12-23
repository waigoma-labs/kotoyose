import { desktopSwitch } from './console/components/desktop-switch.js';
import { text } from './text.js';

// Inside the desktop app's window the name at the top left is a menu that goes back to the Console. In a browser it
// stays a name.
export function bindDesktopSwitch(mayLeave) {
  if (window.kotoyoseDesktop?.child !== true || typeof window.ipc?.postMessage !== 'function') return;
  const brand = document.querySelector('.brand');
  brand.replaceChildren(desktopSwitch({
    mark: brand.querySelector('.brand-mark'),
    name: text.appName,
    label: text.switchApp,
    apps: [
      {
        name: text.desktopName,
        onSelect: async () => {
          if (await mayLeave()) window.ipc.postMessage(JSON.stringify({ type: 'open_console' }));
        },
      },
      { name: text.appName, current: true },
    ],
  }));
}
