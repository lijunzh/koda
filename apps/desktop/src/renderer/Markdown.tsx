// An agent's text as Markdown (react-markdown, GitHub's tables and lists,
// highlighted code). No raw HTML: react-markdown leaves it as text. A reply
// is split into chunks at block boundaries and finished chunks are kept, so
// a streaming reply re-parses only its last chunk on each update (from the
// Electron spike).
import { createContext, memo, type ReactNode, useContext, useEffect, useRef, useState } from 'react';
import ReactMarkdown, { type Components, defaultUrlTransform } from 'react-markdown';
import rehypeHighlight from 'rehype-highlight';
import remarkGfm from 'remark-gfm';
import { filePathIn, spacedPathIn, targetIn } from './filePath';

/**
 * Opening a file of the thread's folder in Files, as Claude Code's desktop
 * app does when a file path in the conversation is clicked; null where the
 * conversation has no Files pane.
 */
export const OpenFile = createContext<{
  /** Open `path`, a Markdown file at a heading when one is named. */
  open(path: string, heading?: string | null): void;
  /** Whether `path` is a file in the folder. */
  exists(path: string): Promise<boolean>;
  folder: string | null;
} | null>(null);

/** `children`, a button that opens `path` in Files. */
function OpenButton({ path, heading, children }: { path: string; heading?: string | null; children: ReactNode }) {
  const files = useContext(OpenFile);
  return (
    <button className="file-link" title={`Open ${path} in Files`} onClick={() => files?.open(path, heading)}>
      {children}
    </button>
  );
}

/**
 * `children`, inline code that opens the file it names in Files when there is
 * a Files pane. Words with a space in them may as well be a command: they are
 * a path once there is such a file.
 */
function FileLink({ text, children }: { text: string; children: ReactNode }) {
  const files = useContext(OpenFile);
  const path = files ? filePathIn(text, files.folder) : null;
  const spaced = files && !path ? spacedPathIn(text, files.folder) : null;
  const [found, setFound] = useState<string | null>(null);
  useEffect(() => {
    if (!files || !spaced) return;
    let shown = true;
    files.exists(spaced).then(
      (there) => shown && setFound(there ? spaced : null),
      () => {},
    );
    return () => {
      shown = false;
    };
  }, [files, spaced]);
  const open = path ?? (spaced && found === spaced ? spaced : null);
  return open ? <OpenButton path={open}>{children}</OpenButton> : <>{children}</>;
}

/** `children`, a link's words, that open the file of the folder its address names in Files. */
function FileTarget({ href, children }: { href: string; children: ReactNode }) {
  const files = useContext(OpenFile);
  const target = files ? targetIn(href, files.folder) : null;
  if (!target) return <span>{children}</span>;
  return (
    <OpenButton path={target.path} heading={target.heading}>
      <span>{children}</span>
    </OpenButton>
  );
}

const remarkPlugins = [remarkGfm];
const rehypePlugins = [[rehypeHighlight, { detect: false, plainText: ['diff'] }]] as never[];

/** Copies `text`, and says so for a moment. */
export function CopyButton({ text, label }: { text: string; label: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <button
      className="copy"
      aria-label={label}
      title={label}
      onClick={() => {
        void navigator.clipboard.writeText(text).then(
          () => {
            setCopied(true);
            setTimeout(() => setCopied(false), 1200);
          },
          () => {},
        );
      }}
    >
      {copied ? 'Copied' : 'Copy'}
    </button>
  );
}

/** The text inside a rendered code block. */
function textOf(node: ReactNode): string {
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(textOf).join('');
  if (node && typeof node === 'object' && 'props' in node) return textOf((node as { props: { children?: ReactNode } }).props.children);
  return '';
}

/** A code block, with a button that copies it. */
export const codeBlock: NonNullable<Exclude<Components['pre'], string>> = function CodeBlock({ children, node: _node, ...rest }) {
  return (
    <div className="code-block">
      <CopyButton text={textOf(children).replace(/\n$/, '')} label="Copy code" />
      <pre {...rest}>{children}</pre>
    </div>
  );
};

const components: Components = {
  pre: codeBlock,
  code({ className, children, node: _node, ...rest }) {
    if (className?.includes('language-diff')) return <DiffText text={String(children)} />;
    const code = (
      <code className={className} {...rest}>
        {children}
      </code>
    );
    // Inline code that names a file opens it in Files; a block is code.
    const text = textOf(children);
    return className || text.includes('\n') ? code : <FileLink text={text}>{code}</FileLink>;
  },
  // Links open in the browser, an event in Calendar or an email in Mail (the main process allows
  // nothing else),
  // and say where they go.
  a({ href, children }) {
    let host = '';
    try {
      host = href ? new URL(href).host : '';
    } catch {
      // Not a full URL: shown, not followed.
    }
    // A link to a file of the folder opens it in Files.
    if (!host) return <FileTarget href={href ?? ''}>{children}</FileTarget>;
    return (
      <a href={href} target="_blank" rel="noreferrer" title={href}>
        {children}
      </a>
    );
  },
  // The window loads nothing from outside; an image is its description.
  img({ alt, src }) {
    return <span className="md-image" title={src}>[image{alt ? `: ${alt}` : ''}]</span>;
  },
};

/** A unified diff's lines, coloured. */
export function DiffText({ text }: { text: string }) {
  return (
    <code className="diff">
      {text.split('\n').map((line, i) => {
        const tone =
          line.startsWith('+++') || line.startsWith('---')
            ? 'diff-file'
            : line.startsWith('@@')
              ? 'diff-hunk'
              : line.startsWith('+')
                ? 'diff-add'
                : line.startsWith('-')
                  ? 'diff-del'
                  : '';
        return (
          <span key={i} className={tone}>
            {line}
            {'\n'}
          </span>
        );
      })}
    </code>
  );
}

/** A link's address as it may be followed: a web page's, an event's in Calendar, an email's in Mail or a conversation's in Messages. The main process checks it again (`outside-links.ts`). */
export const linkAddress = (url: string) => (/^(ical:\/\/ekevent\/|message:\/\/%3C|imessage:\/\/[\w+])/i.test(url) ? url : defaultUrlTransform(url));

const Chunk = memo(function Chunk({ text }: { text: string }) {
  return (
    <ReactMarkdown remarkPlugins={remarkPlugins} rehypePlugins={rehypePlugins} components={components} urlTransform={linkAddress}>
      {text}
    </ReactMarkdown>
  );
});

/** A chunk closes at the first safe boundary past this many characters. */
const CHUNK_MIN = 1500;

interface Split {
  text: string;
  /** Where closed chunks end; text after the last is the open tail. */
  ends: number[];
  /** Where to go on scanning: the start of the line after the last one scanned. */
  scanFrom: number;
  inFence: boolean;
  fence: string;
  lastBlank: boolean;
}

const freshSplit = (): Split => ({ text: '', ends: [], scanFrom: 0, inFence: false, fence: '', lastBlank: false });

/** Extend a split over text that grew at its end; only the new lines are scanned. */
export function extendSplit(split: Split, text: string): Split {
  const s = text.startsWith(split.text) ? split : freshSplit();
  s.text = text;
  let pos = s.scanFrom;
  for (;;) {
    const nl = text.indexOf('\n', pos);
    if (nl < 0) break;
    const line = text.slice(pos, nl);
    const fence = /^ {0,3}(`{3,}|~{3,})/.exec(line);
    if (s.inFence) {
      if (fence && fence[1][0] === s.fence[0] && fence[1].length >= s.fence.length && !line.slice(fence[0].length).trim()) {
        s.inFence = false;
      }
      s.lastBlank = false;
    } else {
      const blank = line.trim() === '';
      // A boundary: a line that isn't indented, right after a blank one, outside code.
      if (!blank && s.lastBlank && !/^[ \t]/.test(line) && pos - (s.ends.at(-1) ?? 0) >= CHUNK_MIN) s.ends.push(pos);
      if (fence) {
        s.inFence = true;
        s.fence = fence[1];
      }
      s.lastBlank = blank;
    }
    pos = nl + 1;
  }
  s.scanFrom = pos;
  return s;
}

export function chunksOf(split: Split): string[] {
  const out: string[] = [];
  let start = 0;
  for (const end of split.ends) {
    out.push(split.text.slice(start, end));
    start = end;
  }
  if (start < split.text.length) out.push(split.text.slice(start));
  return out;
}

export const Markdown = memo(function Markdown({ text }: { text: string }) {
  const split = useRef<Split>(freshSplit());
  split.current = extendSplit(split.current, text);
  return (
    <div className="md">
      {chunksOf(split.current).map((chunk, i) => (
        <Chunk key={i} text={chunk} />
      ))}
    </div>
  );
});
