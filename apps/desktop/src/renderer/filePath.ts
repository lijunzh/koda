// A file path in the conversation, as Claude Code's desktop app makes one a
// link that opens the file in Files: inline code or a link's target that
// names a file in the thread's folder, relative to it or absolute inside it,
// with an optional `:line` or `:line:column` after it.

/** The absolute path `file` relative to `folder`, or null when it isn't in it. */
export function insideFolder(file: string, folder: string | null): string | null {
  if (!folder) return null;
  const root = folder.endsWith('/') ? folder : `${folder}/`;
  return file.startsWith(root) ? file.slice(root.length) || null : null;
}

/**
 * `text` as a path in `folder` the Files pane can open, relative to the
 * folder; or null when it isn't one: a command, a URL, a glob, a path
 * outside the folder or one that climbs out of it.
 */
export function filePathIn(text: string, folder: string | null): string | null {
  let path = text.trim();
  if (!path || /\s/.test(path) || path.length > 400) return null;
  // A URL, a flag, a glob or a variable isn't a file.
  if (/^[a-z][a-z0-9+.-]*:\/\//i.test(path) || /^-/.test(path) || /[*?$<>|"'`{}()[\]]/.test(path)) return null;
  // `src/main.ts:42` or `src/main.ts:42:7`: the file.
  path = path.replace(/:\d+(?::\d+)?$/, '');
  if (path.startsWith('/')) {
    if (!folder) return null;
    const root = folder.endsWith('/') ? folder : `${folder}/`;
    if (!path.startsWith(root)) return null;
    path = path.slice(root.length);
  }
  path = path.replace(/^(\.\/)+/, '');
  if (!path || path.startsWith('~') || path.endsWith('/')) return null;
  const parts = path.split('/');
  if (parts.some((part) => part === '' || part === '.' || part === '..')) return null;
  // A file: a name with an extension, or a dotfile, in any folder.
  const name = parts[parts.length - 1];
  if (!/^[\w@+.-]+$/.test(name)) return null;
  const hasExtension = /^[^.].*\.[A-Za-z0-9]{1,10}$/.test(name);
  const dotfile = /^\.[\w.-]+$/.test(name);
  if (!hasExtension && !dotfile) return null;
  // A bare `v1.2` or `0.8.8` is a version, not a file.
  if (parts.length === 1 && /^v?\d+(\.\d+)+$/.test(name)) return null;
  return path;
}
