// What is typed on each New thread page, by its pane: kept while the page isn't
// drawn, as when the server's page stands in its place, and stored for the
// app's next start. It goes when its pane shows a thread, or another new page.
const KEY = 'koda.newThread';

const texts = new Map<number, string>();

/** What was typed as the app quit, for the first page drawn now. */
let left = (() => {
  try {
    return localStorage.getItem(KEY) ?? '';
  } catch {
    return '';
  }
})();

function store() {
  const last = [...texts.values()].filter(Boolean).at(-1);
  try {
    if (last) localStorage.setItem(KEY, last);
    else localStorage.removeItem(KEY);
  } catch {
    // held until the app closes
  }
}

/** What the page in `pane` starts with. */
export function newThreadText(pane: number): string {
  if (!texts.has(pane)) {
    texts.set(pane, left);
    left = '';
  }
  return texts.get(pane)!;
}

export function keepNewThreadText(pane: number, text: string): void {
  texts.delete(pane);
  texts.set(pane, text);
  store();
}

/** Only `panes` show a New thread page now. */
export function onlyNewThreads(panes: readonly number[]): void {
  const gone = [...texts.keys()].filter((pane) => !panes.includes(pane));
  for (const pane of gone) texts.delete(pane);
  if (gone.length) store();
}
