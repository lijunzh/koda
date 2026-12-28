// The Mac's own apps in Settings: whether threads may read Calendar, and which
// of its calendars (`[mac_apps]` in Koda's config.toml). The server reads the
// calendars; the main process writes the settings, as the page can't touch
// Koda's config. Changes go one after the other, since the list of calendars
// is written whole.
import type { CalendarEntry, MacAppsResponse } from '../protocol/types.gen';

export interface MacAppsDeps {
  request(method: string, params: unknown): Promise<unknown>;
}

const read = async (deps: MacAppsDeps) => (await deps.request('macApps/read', {})) as MacAppsResponse;

async function write(deps: MacAppsDeps, keyPath: string, value: unknown): Promise<void> {
  await deps.request('config/batchWrite', { edits: [{ keyPath, value, mergeStrategy: 'replace' }] });
}

/** The change under way, which the next one waits for. */
let changing: Promise<unknown> = Promise.resolve();

function next<T>(change: () => Promise<T>): Promise<T> {
  const done = changing.then(change);
  changing = done.catch(() => {});
  return done;
}

export const readMacApps = read;

/** Turn Calendar on or off. On, macOS asks the user whether Koda may read it, the first time. */
export async function setCalendarOn(deps: MacAppsDeps, on: unknown): Promise<MacAppsResponse> {
  if (typeof on !== 'boolean') throw new Error('refused: on or off');
  await next(() => write(deps, 'mac_apps.calendar.enabled', on));
  // Not one after the other: the user may take minutes to answer, and can turn it off meanwhile.
  return on ? ((await deps.request('macApps/access/request', { app: 'calendar' })) as MacAppsResponse) : read(deps);
}

/** Let threads read a calendar, as the page was given it, or not. */
export function chooseCalendar(deps: MacAppsDeps, sent: unknown): Promise<MacAppsResponse> {
  const { id, name, account, chosen } = (sent ?? {}) as { id?: unknown; name?: unknown; account?: unknown; chosen?: unknown };
  return next(async () => {
    const { calendar } = await read(deps);
    const meant = (one: CalendarEntry) => one.id === id && one.name === name && one.account === account;
    if (typeof chosen !== 'boolean' || !calendar.calendars.some(meant)) throw new Error('refused: a calendar of this Mac, and yes or no');
    // Those that aren't on the Mac now stay picked, as their account may come back.
    const picked = calendar.calendars.filter((one) => (meant(one) ? chosen : one.chosen));
    await write(deps, 'mac_apps.calendar.calendars', picked.map(({ id, name, account }) => ({ ...(id && { id }), name, account })));
    return read(deps);
  });
}

/** Whether a thread asks before it first reads them. */
export async function setMacAppsAsk(deps: MacAppsDeps, ask: unknown): Promise<MacAppsResponse> {
  if (typeof ask !== 'boolean') throw new Error('refused: ask or not');
  await next(() => write(deps, 'mac_apps.ask', ask));
  return read(deps);
}
