// Settings › Mac apps: what threads may read of the Mac's own apps, and whether
// they ask first. Reading only: nothing here lets Koda send or change anything.
import { type Part, partsOf } from '../main/mac-apps';
import type { MacApp, MacAppAccess, MacAppsResponse } from '../protocol/types.gen';
import { Choice } from './Choice';
import { MacAppIcon } from './MacAppIcon';
import { Switch } from './Settings';
import { useAnswer } from './useAnswer';

const ASK = { value: 'ask', label: 'Ask me' } as const;
const DONT = { value: 'dont', label: 'Don’t ask' } as const;

const APPS: Array<{ app: MacApp; name: string }> = [
  { app: 'calendar', name: 'Calendar' },
  { app: 'mail', name: 'Mail' },
  { app: 'messages', name: 'Messages' },
];

/** The line under an app, and whether something keeps Koda from reading it. */
export function appNote(app: MacApp, { enabled, ask, access, error }: { enabled: boolean; ask: boolean; access: MacAppAccess; error?: string | null }, parts: readonly Part[]): { text: string; blocked: boolean } {
  const part = app === 'calendar' ? 'calendar' : 'account';
  if (!enabled) return { text: 'Off', blocked: false };
  if (error) return { text: `Koda couldn’t look: ${error}`, blocked: true };
  if (access === 'refused') return { text: 'macOS doesn’t let Koda read it', blocked: true };
  // macOS doesn't ask for this one: the user turns it on.
  if (access === 'notAsked') return { text: app === 'calendar' ? 'Needs your yes to macOS' : 'Waiting for Full Disk Access in System Settings', blocked: true };
  const freely = ask ? '' : ', without asking';
  if (app === 'messages') return { text: `All conversations${freely}`, blocked: false };
  if (!parts.some((one) => one.chosen)) return { text: `Pick the ${part}s Koda may read`, blocked: false };
  const there = parts.filter((one) => !one.missing);
  return { text: `${there.filter((one) => one.chosen).length} of ${there.length} ${part}${there.length === 1 ? '' : 's'}${freely}`, blocked: false };
}

/** `apps` with a part of one picked, or not. */
export function withChoice(apps: MacAppsResponse, { app, id, name, more, chosen }: { app: MacApp; id: string; name: string; more: string; chosen: boolean }): MacAppsResponse {
  const calendars = apps.calendar.calendars.map((one) => (app === 'calendar' && one.id === id && one.name === name && one.account === more ? { ...one, chosen } : one));
  const accounts = apps.mail.accounts.map((one) => (app === 'mail' && one.id === id && one.name === name && one.address === more ? { ...one, chosen } : one));
  return { ...apps, calendar: { ...apps.calendar, calendars }, mail: { ...apps.mail, accounts } };
}

/** An app: its switch, what keeps Koda from reading it, and what of it Koda may read. */
function AppRow({ apps, at, run }: { apps: MacAppsResponse; at: (typeof APPS)[number]; run(action: () => Promise<MacAppsResponse>, meanwhile?: MacAppsResponse): void }) {
  const { app, name } = at;
  const state = apps[app];
  const parts = partsOf(apps, app);
  const note = appNote(app, state, parts);
  const blocked = state.enabled && state.access !== 'granted' && !state.error;
  return (
    <li>
      <div className="mac-app">
        <MacAppIcon app={app} />
        <span className="mac-app-name">
          {name}
          <span className={note.blocked ? 'private-goes' : 'meta'}>{note.text}</span>
          {blocked && app !== 'calendar' && <span className="meta">If Koda is already in the list, remove it with − first. Then drag Koda from the Finder window into the list and switch it on.</span>}
        </span>
        {blocked && app === 'calendar' && state.access === 'notAsked' && <button onClick={() => run(() => window.koda.setMacAppOn({ app, on: true }))}>Ask…</button>}
        {blocked && (app !== 'calendar' || state.access === 'refused') && <button onClick={() => run(() => window.koda.openMacAppPrivacy(app).then(() => window.koda.macApps()))}>Open…</button>}
        <Switch
          label={name}
          on={state.enabled}
          onToggle={(on) => {
            // Shown at once: macOS may be asking for a while.
            run(() => window.koda.setMacAppOn({ app, on }), { ...apps, [app]: { ...state, enabled: on } });
          }}
        />
      </div>
      {state.enabled && parts.length > 0 && (
        <div className="mac-app-parts" role="group" aria-label={`${app === 'calendar' ? 'Calendars' : 'Accounts'} Koda may read`}>
          {parts.map(({ id, name, more, chosen, missing }) => (
            <label key={`${id} ${name} ${more}`}>
              <input
                type="checkbox"
                checked={chosen}
                onChange={() => {
                  // Shown at once, as a tick is.
                  const change = { app, id, name, more, chosen: !chosen };
                  run(() => window.koda.chooseMacAppPart(change), withChoice(apps, change));
                }}
              />
              <span>
                {name}
                {more && <span className="meta"> {more}</span>}
                {missing && <span className="private-goes"> not on this Mac now</span>}
              </span>
            </label>
          ))}
        </div>
      )}
    </li>
  );
}

export function MacApps() {
  const [apps, error, run] = useAnswer(() => window.koda.macApps(), '', true);
  return (
    <section>
      <h2>Mac apps</h2>
      <p className="meta">Let Koda read what these apps have on this Mac. It can’t send, change or delete anything.</p>
      {apps && !apps.supported && <p className="meta">This Koda can’t read them.</p>}
      {apps?.supported && (
        <>
          <ul className="mac-apps" data-testid="mac-apps">
            {APPS.map((at) => (
              <AppRow key={at.app} apps={apps} at={at} run={run} />
            ))}
          </ul>
          <div className="setting">
            <span>
              Before a thread reads them
              <span className="setting-description">Ask me: one question in each thread, for each app. Turn one off and on to be asked about it again in threads that don’t have your yes.</span>
            </span>
            <Choice label="Before a thread reads them" value={apps.ask ? 'ask' : 'dont'} choices={[ASK, DONT]} onPick={(to) => run(() => window.koda.setMacAppsAsk(to === 'ask'))} />
          </div>
          <div className="mac-apps-goes">
            <strong>Where the text goes</strong>
            <span className="meta">
              <b className="private-goes">A remote model,</b> such as Claude or GPT: what Koda reads is sent to its provider, like the rest of the thread.
            </span>
            <span className="meta">
              <b>A model on this Mac:</b> it stays here, unless a remote model later goes on with the thread or reads it.
            </span>
          </div>
        </>
      )}
      {error && (
        <p className="problem" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
