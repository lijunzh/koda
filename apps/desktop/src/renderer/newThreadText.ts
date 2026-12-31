// What is typed on each New thread page, by its pane: kept while the page isn't
// drawn, as when the server's page stands in its place, and stored for the
// app's next start. It goes when its pane shows a thread, or another new page.
const KEY = 'koda.newThread';
const DICTATED_KEY = 'koda.newThread.dictated';

const texts = new Map<number, string>();
/** What of them was dictated (`dictatedText.ts`). */
const dictated = new Map<number, string[]>();

/** What was typed as the app quit, for the first page drawn now. */
let left = (() => {
  try {
    return localStorage.getItem(KEY) ?? '';
  } catch {
    return '';
  }
})();
let leftDictated = ((): string[] => {
  try {
    const found = JSON.parse(localStorage.getItem(DICTATED_KEY) ?? '[]') as unknown;
    return Array.isArray(found) ? found.filter((one) => typeof one === 'string') : [];
  } catch {
    return [];
  }
})();

function store() {
  const [pane, last] = [...texts].filter(([, text]) => text).at(-1) ?? [];
  const said = pane === undefined ? [] : newThreadDictated(pane);
  try {
    if (last) localStorage.setItem(KEY, last);
    else localStorage.removeItem(KEY);
    if (said.length) localStorage.setItem(DICTATED_KEY, JSON.stringify(said));
    else localStorage.removeItem(DICTATED_KEY);
  } catch {
    // held until the app closes
  }
}

/** What the page in `pane` starts with. */
export function newThreadText(pane: number): string {
  if (!texts.has(pane)) {
    texts.set(pane, left);
    dictated.set(pane, leftDictated);
    left = '';
    leftDictated = [];
  }
  return texts.get(pane)!;
}

export function keepNewThreadText(pane: number, text: string): void {
  texts.delete(pane);
  texts.set(pane, text);
  // An empty box holds nothing that was dictated.
  if (!text) dictated.delete(pane);
  store();
}

/** What was dictated into the page in `pane` since it was empty. */
export const newThreadDictated = (pane: number): string[] => dictated.get(pane) ?? [];

/** `said` was dictated into the page in `pane`; its text is kept as it is drawn. */
export function addNewThreadDictated(pane: number, said: string): void {
  dictated.set(pane, [...newThreadDictated(pane), said]);
}

/** Only `panes` show a New thread page now. */
export function onlyNewThreads(panes: readonly number[]): void {
  const gone = [...texts.keys()].filter((pane) => !panes.includes(pane));
  for (const pane of gone) {
    texts.delete(pane);
    dictated.delete(pane);
  }
  if (gone.length) store();
}
