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

/** `text` below `folder`, `.` and a line number left out; null when it is outside, climbs out or isn't a file's name. */
function below(text: string, folder: string | null, name: RegExp): string | null {
  let path = text.trim();
  if (!path || path.length > 400) return null;
  // An address (`https:`, `mailto:`) or a flag isn't a file.
  if (/^[a-z][a-z0-9+.-]*:(?!\d)/i.test(path) || /^-/.test(path)) return null;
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
  // A bare `v1.2` or `0.8.8` is a version, not a file.
  if (/^v?\d+(\.\d+)+$/.test(path)) return null;
  return name.test(parts[parts.length - 1]) ? path : null;
}

/** A file: a name with an extension, or a dotfile. */
const FILE = /^(?:[\w@+-][\w@+.-]*\.[A-Za-z0-9]{1,10}|\.[\w.-]+)$/;
/** The same, of any characters: a note's name has spaces, brackets and accents. */
const NAMED_FILE = /^(?:[^.].*\.[A-Za-z0-9]{1,10}|\..+)$/;

/**
 * `text` as a path in `folder` the Files pane can open, relative to the
 * folder; or null when it isn't one: a command, a URL, a glob, a path
 * outside the folder or one that climbs out of it.
 */
export function filePathIn(text: string, folder: string | null): string | null {
  // A glob or a variable isn't a file.
  if (/[\s*?$<>|"'`{}()[\]]/.test(text.trim())) return null;
  return below(text, folder, FILE);
}

/**
 * The same for a path with a space in it, such as `Home/Seed List.md`. A
 * command can look like one (`cat notes.md`), so the caller asks whether there
 * is such a file.
 */
export function spacedPathIn(text: string, folder: string | null): string | null {
  if (!/ /.test(text.trim()) || /[*?$<>|"`{}\n\t]/.test(text)) return null;
  return below(text, folder, NAMED_FILE);
}

/** The file in `folder` that a Markdown link's address names, and the heading after its `#`; null when it names none. */
export function targetIn(href: string, folder: string | null): { path: string; heading: string | null } | null {
  const [address, ...after] = href.split('#');
  const decoded = (words: string) => {
    try {
      return decodeURIComponent(words);
    } catch {
      return words;
    }
  };
  const path = below(decoded(address), folder, NAMED_FILE);
  return path ? { path, heading: decoded(after.join('#')) || null } : null;
}
