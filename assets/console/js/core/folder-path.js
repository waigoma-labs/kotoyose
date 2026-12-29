/** The path of a new folder named `name` inside `current`, keeping the separator style of `current`. */
export function newFolderPath(current, name) {
  const separator = /\\/.test(current) ? "\\" : "/";
  return /[/\\]$/.test(current) ? current + name : current + separator + name;
}
