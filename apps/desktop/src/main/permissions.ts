// What the app's own page may use of the browser's permissions: writing the
// clipboard, which its Copy buttons, `/copy` and the terminal's copy on
// select do with `navigator.clipboard.writeText`. Everything else is refused,
// to the page and to anything else on the default session. Reading the
// clipboard stays refused: Cmd+V pastes without it.

/** Whether `permission`, asked or checked for `url`, is granted: only the clipboard write, only to the page at `origin`. */
export function pageMayUse(permission: string, url: string, origin: string): boolean {
  return permission === 'clipboard-sanitized-write' && (url === origin || url.startsWith(origin + '/'));
}
