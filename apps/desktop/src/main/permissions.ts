// What the app's own page may use of the browser's permissions: writing the
// clipboard, which its Copy buttons, `/copy` and the terminal's copy on
// select do with `navigator.clipboard.writeText`, and, where dictation is
// offered, the microphone, without the camera. Everything else is refused,
// to the page and to anything else on the default session. Reading the
// clipboard stays refused: Cmd+V pastes without it.

/** What of the camera and microphone is asked for, as Electron's handlers say it. */
export interface MediaAsked {
  isMainFrame?: boolean;
  /** In a request. */
  mediaTypes?: readonly string[];
  /** In a check. */
  mediaType?: string;
}

/**
 * Whether `permission`, asked or checked for `url`, is granted: only to the
 * page at `origin`, only the clipboard write, and the microphone when
 * `dictation` is offered.
 */
export function pageMayUse(permission: string, url: string, origin: string, asked: MediaAsked = {}, dictation = false): boolean {
  if (url !== origin && !url.startsWith(origin + '/')) return false;
  if (permission === 'clipboard-sanitized-write') return true;
  const media = asked.mediaTypes ?? [asked.mediaType];
  return permission === 'media' && dictation && asked.isMainFrame === true && media.length === 1 && media[0] === 'audio';
}
