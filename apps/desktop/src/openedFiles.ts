// Which files a click opens in their own app: ones to read, look at or listen
// to. Any other could be a program (`.command`, `.app`, a script), and a
// repository can name one anything, so it is shown in Finder instead. The
// main process decides by it; the page words its button by it.
const OPENED = new Set(
  'pdf docx xlsx pptx pages numbers key odt ods odp rtf csv tsv png jpg jpeg gif webp avif bmp heic tiff mp4 mov m4v webm mp3 m4a wav'.split(' '),
);

/** Whether a click opens `file` in its own app, by its ending. */
export const opensOutside = (file: string) => OPENED.has(/[^/]\.([^./]+)$/.exec(file)?.[1].toLowerCase() ?? '');

export const MARKDOWN = /\.(?:md|mdx|markdown)$/i;
/** Whether Files opens `path` as a page: the endings Claude Code's desktop app renders. */
export const isMarkdown = (path: string) => MARKDOWN.test(path);
