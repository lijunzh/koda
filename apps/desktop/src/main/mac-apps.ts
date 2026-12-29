// The Mac's own apps in Settings: whether threads may read Calendar and Mail,
// and which calendars and accounts (`[mac_apps]` in Koda's config.toml). The server reads what
// there is; the main process writes the settings, as the page can't touch
// Koda's config. Changes go one after the other, since a list is
// written whole.
import type { MacApp, MacAppsResponse } from '../protocol/types.gen';

export interface MacAppsDeps {
  request(method: string, params: unknown): Promise<unknown>;
}

const read = async (deps: MacAppsDeps) => (await deps.request('macApps/read', {})) as MacAppsResponse;

async function write(deps: MacAppsDeps, ...settings: Array<[keyPath: string, value: unknown]>): Promise<void> {
  await deps.request('config/batchWrite', { edits: settings.map(([keyPath, value]) => ({ keyPath, value, mergeStrategy: 'replace' })) });
}

/** The change under way, which the next one waits for. */
let changing: Promise<unknown> = Promise.resolve();

function next<T>(change: () => Promise<T>): Promise<T> {
  const done = changing.then(change);
  changing = done.catch(() => {});
  return done;
}

export const readMacApps = read;

const APPS = new Set<unknown>(['calendar', 'mail', 'messages']);

/**
 * Turn an app on or off. On, macOS asks the user whether Koda may read Calendar, the
 * first time; for Mail and Messages, some versions of it put Koda on the list in
 * System Settings, where they can.
 */
export async function setMacAppOn(deps: MacAppsDeps, sent: unknown): Promise<MacAppsResponse> {
  const { app, on } = (sent ?? {}) as { app?: unknown; on?: unknown };
  if (!APPS.has(app) || typeof on !== 'boolean') throw new Error('refused: an app of the Mac’s, on or off');
  const table = `mac_apps.${app as MacApp}`;
  // Turned on again, a thread asks about it again, also where it doesn't about the others.
  await next(() => write(deps, [`${table}.enabled`, on], ...(on ? [] : [[`${table}.ask`, true] as [string, boolean]])));
  // Not one after the other: the user may take minutes to answer, and can turn it off meanwhile.
  return on ? ((await deps.request('macApps/access/request', { app })) as MacAppsResponse) : read(deps);
}

/** What of an app the user picks: a calendar, or a mail account. */
export interface Part {
  id: string;
  name: string;
  /** What tells two of one name apart: a calendar's account, a mail account's address. */
  more: string;
  chosen: boolean;
  missing: boolean;
}

/** The parts of an app, the same for each; none for Messages, which is read whole. */
export function partsOf(apps: MacAppsResponse, app: MacApp): Part[] {
  const parts =
    app === 'calendar'
      ? apps.calendar.calendars.map(({ account, ...one }) => ({ ...one, more: account }))
      : app === 'messages'
        ? []
        : apps.mail.accounts.map(({ address, ...one }) => ({ ...one, more: address }));
  return parts.map(({ missing, ...one }) => ({ ...one, missing: missing ?? false }));
}

/** Let threads read a part of an app, as the page was given it, or not. */
export function chooseMacAppPart(deps: MacAppsDeps, sent: unknown): Promise<MacAppsResponse> {
  const { app, id, name, more, chosen } = (sent ?? {}) as { app?: unknown; id?: unknown; name?: unknown; more?: unknown; chosen?: unknown };
  return next(async () => {
    const parts = APPS.has(app) ? partsOf(await read(deps), app as MacApp) : [];
    const meant = (one: Part) => one.id === id && one.name === name && one.more === more;
    if (typeof chosen !== 'boolean' || !parts.some(meant)) throw new Error('refused: a calendar or account of this Mac, and yes or no');
    // Those that aren't on the Mac now stay picked, as their account may come back.
    const picked = parts.filter((one) => (meant(one) ? chosen : one.chosen));
    const [key, field] = app === 'calendar' ? ['mac_apps.calendar.calendars', 'account'] : ['mac_apps.mail.accounts', 'address'];
    await write(deps, [key, picked.map((one) => ({ ...(one.id && { id: one.id }), name: one.name, [field]: one.more }))]);
    return read(deps);
  });
}

/** Whether a thread asks before it first reads each of them, whatever was answered about one. */
export async function setMacAppsAsk(deps: MacAppsDeps, ask: unknown): Promise<MacAppsResponse> {
  if (typeof ask !== 'boolean') throw new Error('refused: ask or not');
  const own = [...APPS].map((app): [string, null] => [`mac_apps.${app as MacApp}.ask`, null]);
  await next(() => write(deps, ['mac_apps.ask', ask], ...own));
  return read(deps);
}

/**
 * Show where in System Settings the user lets Koda read `app`. For Mail and Messages,
 * also the program that reads them, in Finder: macOS 27.3 leaves it to the user to
 * bring it into the list. The settings last, as they are to be in front.
 */
export async function openPrivacy(deps: MacAppsDeps, app: unknown, { show, open }: { show(path: string): void; open(url: string): Promise<void> }): Promise<void> {
  // Without an answer, System Settings alone.
  const reader = app === 'calendar' ? null : await read(deps).then((apps) => apps.reader, () => null);
  if (reader) show(reader);
  await open(privacyPage(app));
}

/** The page of System Settings where the user lets Koda read `app`. */
export const privacyPage = (app: unknown) =>
  `x-apple.systempreferences:com.apple.preference.security?${app === 'calendar' ? 'Privacy_Calendars' : 'Privacy_AllFiles'}`;
