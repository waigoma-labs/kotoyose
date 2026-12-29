// The two menus at the left of a phone's screen: the Console's pages ("console") and the chat list ("chat"). The switch
// at the top of each shows the other one in its place.

const openers = new Map();
// Asked for before its page was there: a chat list exists only on the Chat page.
let wanted = null;

/** The page or the shell offers its menu. `open(options)` shows it. Returns the function that takes it back. */
export function provideMenu(name, open) {
  openers.set(name, open);
  if (wanted === name) showMenu(name);
  return () => {
    if (openers.get(name) === open) openers.delete(name);
  };
}

/** Shows a menu where the other one was, without sliding; one that is not there yet, as soon as it is. */
export function showMenu(name, options = {}) {
  const open = openers.get(name);
  wanted = open ? null : name;
  open?.({ ...options, slide: false });
}

/** The page a menu was asked for with did not come: it must not open by itself on a later visit. */
export function forgetMenu() {
  wanted = null;
}
