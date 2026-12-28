// Settings › Mac apps: what threads may read of the Mac's own apps, and whether
// they ask first. Reading only: nothing here lets Koda send or change anything.
import type { CalendarState } from '../protocol/types.gen';
import { Choice } from './Choice';
import { CalendarIcon } from './Icons';
import { Switch } from './Settings';
import { useAnswer } from './useAnswer';

const ASK = { value: 'ask', label: 'Ask me' } as const;
const DONT = { value: 'dont', label: 'Don’t ask' } as const;

/** The line under Calendar, and whether something keeps Koda from reading it. */
export function calendarNote({ enabled, access, calendars, error }: CalendarState): { text: string; blocked: boolean } {
  if (!enabled) return { text: 'Off', blocked: false };
  if (error) return { text: `Koda couldn’t look: ${error}`, blocked: true };
  if (access === 'refused') return { text: 'macOS doesn’t let Koda read it', blocked: true };
  if (access === 'notAsked') return { text: 'Needs your yes to macOS', blocked: true };
  const there = calendars.filter((one) => !one.missing).length;
  const chosen = calendars.filter((one) => one.chosen && !one.missing).length;
  if (!calendars.some((one) => one.chosen)) return { text: 'Pick the calendars Koda may read', blocked: false };
  return { text: `${chosen} of ${there} calendar${there === 1 ? '' : 's'}`, blocked: false };
}

export function MacApps() {
  const [apps, error, run] = useAnswer(() => window.koda.macApps(), '');
  const calendar = apps?.calendar;
  const note = calendar && calendarNote(calendar);
  return (
    <section>
      <h2>Mac apps</h2>
      <p className="meta">Let Koda read what these apps have on this Mac. It can’t send, change or delete anything.</p>
      {apps && !apps.supported && <p className="meta">This Koda can’t read them.</p>}
      {apps?.supported && calendar && note && (
        <>
          <ul className="mac-apps" data-testid="mac-apps">
            <li>
              <div className="mac-app">
                <CalendarIcon size={16} />
                <span className="mac-app-name">
                  Calendar
                  <span className={note.blocked ? 'private-goes' : 'meta'}>{note.text}</span>
                </span>
                {calendar.enabled && calendar.access === 'refused' && <button onClick={() => run(() => window.koda.openCalendarPrivacy().then(() => window.koda.macApps()))}>Open…</button>}
                {calendar.enabled && calendar.access === 'notAsked' && <button onClick={() => run(() => window.koda.setCalendarOn(true))}>Ask…</button>}
                <Switch
                  label="Calendar"
                  on={calendar.enabled}
                  onToggle={(on) => {
                    // Shown at once: macOS may be asking for a while.
                    run(() => window.koda.setCalendarOn(on), { ...apps, calendar: { ...calendar, enabled: on } });
                  }}
                />
              </div>
              {calendar.enabled && calendar.calendars.length > 0 && (
                <div className="mac-app-parts" role="group" aria-label="Calendars Koda may read">
                  {calendar.calendars.map(({ id, name, account, chosen, missing }) => (
                    <label key={`${id} ${name} ${account}`}>
                      <input
                        type="checkbox"
                        checked={chosen}
                        onChange={() => {
                          // Shown at once, as a tick is.
                          const calendars = calendar.calendars.map((one) => (one.id === id && one.name === name && one.account === account ? { ...one, chosen: !chosen } : one));
                          run(() => window.koda.chooseCalendar({ id, name, account, chosen: !chosen }), { ...apps, calendar: { ...calendar, calendars } });
                        }}
                      />
                      <span>
                        {name}
                        {account && <span className="meta"> {account}</span>}
                        {missing && <span className="private-goes"> not on this Mac now</span>}
                      </span>
                    </label>
                  ))}
                </div>
              )}
            </li>
          </ul>
          <div className="setting">
            <span>
              Before a thread reads it
              <span className="setting-description">Ask me: one question in each thread.</span>
            </span>
            <Choice label="Before a thread reads it" value={apps.ask ? 'ask' : 'dont'} choices={[ASK, DONT]} onPick={(to) => run(() => window.koda.setMacAppsAsk(to === 'ask'))} />
          </div>
          <div className="mac-apps-goes">
            <strong>Where the text goes</strong>
            <span className="meta">
              <b className="private-goes">A remote model,</b> such as Claude or GPT: what Koda reads is sent to its provider, like the rest of the thread.
            </span>
            <span className="meta">
              <b>A model on this Mac:</b> it stays here.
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
