// A finished review (`exitedReviewMode`) as Claude Code's desktop app shows
// one: a Code review card in the conversation, its findings grouped by file,
// with Walk through in changes and Apply fixes; in Changes, each finding at
// its line with Fix this one and Dismiss. The item carries the review as text
// in Codex's words (Codex's v2 item has no structured findings), which the
// server writes from the reviewer's findings (`render_review_output_text` in
// koda-core): the reviewer's verdict, then each finding as
// `- Title — /abs/path:start-end` with its body indented below.
import { call } from './bridge';
import { runningTurn, type TranscriptState } from './transcript';

export interface Finding {
  /** The finding's place in the review, its id with the review item's. */
  index: number;
  /** As the reviewer titled it, its priority (`[P1]`) included. */
  title: string;
  body: string;
  /** The file, as the reviewer gave it (absolute), when it gave one. */
  path: string | null;
  start: number | null;
  end: number | null;
}

export interface ParsedReview {
  /** The reviewer's verdict, or the whole text when it has no findings block. */
  explanation: string;
  findings: Finding[];
}

const HEADINGS = new Set(['Full review comments:', 'Review comment:']);
const PLACE = /^(.*):(\d+)-(\d+)$/;

/** The review's text as its verdict and findings. */
export function parseReview(text: string): ParsedReview {
  const lines = text.split('\n');
  const at = lines.findIndex((line) => HEADINGS.has(line.trim()));
  if (at < 0) return { explanation: text.trim(), findings: [] };
  const findings: Finding[] = [];
  let body: string[] = [];
  const close = () => {
    const last = findings.at(-1);
    if (last) last.body = body.join('\n').trim();
    body = [];
  };
  for (const line of lines.slice(at + 1)) {
    if (line.startsWith('- ')) {
      close();
      const head = line.slice(2);
      const dash = head.lastIndexOf(' — ');
      const place = dash >= 0 ? PLACE.exec(head.slice(dash + 3)) : null;
      findings.push({
        index: findings.length,
        title: (place ? head.slice(0, dash) : head).trim(),
        body: '',
        path: place ? place[1] : null,
        start: place ? Number(place[2]) : null,
        end: place ? Number(place[3]) : null,
      });
    } else if (findings.length) {
      body.push(line.startsWith('  ') ? line.slice(2) : line);
    }
  }
  close();
  return { explanation: lines.slice(0, at).join('\n').trim(), findings };
}

/** `path` relative to the session's folder when it is inside it. */
export function shownPath(path: string, cwd: string | null): string {
  if (cwd && path.startsWith(`${cwd.replace(/\/$/, '')}/`)) return path.slice(cwd.replace(/\/$/, '').length + 1);
  return path;
}

/** The findings by file, in the order the review gives them; those without a file last. */
export function byFile(findings: readonly Finding[]): Array<{ path: string | null; findings: Finding[] }> {
  const groups: Array<{ path: string | null; findings: Finding[] }> = [];
  for (const f of findings) {
    const group = groups.find((g) => g.path === f.path);
    if (group) group.findings.push(f);
    else groups.push({ path: f.path, findings: [f] });
  }
  return [...groups.filter((g) => g.path !== null), ...groups.filter((g) => g.path === null)];
}

function described(f: Finding, cwd: string | null): string {
  const where = f.path ? ` — ${shownPath(f.path, cwd)}:${f.start}-${f.end}` : '';
  const body = f.body ? `\n${f.body.replace(/^/gm, '  ')}` : '';
  return `- ${f.title}${where}${body}`;
}

/** The prompt that asks Koda to fix `findings`: one ("Fix this one") or all still open ("Apply fixes"). */
export function fixMessage(findings: readonly Finding[], cwd: string | null): string {
  const list = findings.map((f) => described(f, cwd)).join('\n\n');
  return findings.length === 1 ? `Fix this finding from the code review:\n\n${list}` : `Fix these findings from the code review:\n\n${list}`;
}

/**
 * Send `text` as the user's: into the running turn, or as a new one, as review comments are sent.
 * Not marked as typed: the reviewer model wrote what is in it, and an address in typed text opens unasked.
 */
export async function sendText(sessionId: string, transcript: TranscriptState | null, text: string): Promise<void> {
  const input = [{ type: 'text' as const, text }];
  const running = transcript ? runningTurn(transcript) : null;
  if (running) {
    try {
      await call('turn/steer', { sessionId, expectedTurnId: running.id, input });
      return;
    } catch {
      // The turn ended meanwhile: this starts the next one.
    }
  }
  await call('turn/start', { sessionId, input });
}

/** The findings of review `itemId` the user dismissed, kept across launches. */
export function loadDismissed(storage: Pick<Storage, 'getItem'>, itemId: string): number[] {
  try {
    const kept = JSON.parse(storage.getItem(`koda.review.dismissed.${itemId}`) ?? '[]') as unknown;
    return Array.isArray(kept) ? kept.filter((n): n is number => Number.isInteger(n)) : [];
  } catch {
    return [];
  }
}

export function saveDismissed(storage: Pick<Storage, 'setItem'>, itemId: string, dismissed: readonly number[]): void {
  storage.setItem(`koda.review.dismissed.${itemId}`, JSON.stringify(dismissed));
}
