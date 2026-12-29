// Makes everything outside a modal drawer inert: every sibling along the drawer's ancestor chain, except its backdrop.

export function createBackgroundBlocker(panel, backdrop) {
  const blocked = [];
  return {
    block() {
      for (let node = panel; node && node !== document.body && node.parentElement; node = node.parentElement) {
        for (const sibling of node.parentElement.children) {
          if (sibling === node || sibling === backdrop || sibling.inert) continue;
          sibling.inert = true;
          blocked.push(sibling);
        }
      }
    },
    restore() {
      for (const node of blocked.splice(0)) node.inert = false;
    },
  };
}
