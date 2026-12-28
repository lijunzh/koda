// What threads may read of the Mac's own apps: Settings, which the main process
// writes in config.toml through the server, the question in a thread, and what a
// reply says was read.
import { describe, expect, it } from 'vitest';
import { answerRefusal } from '../src/main/answers';
import { chooseCalendar, type MacAppsDeps, readMacApps, setCalendarOn, setMacAppsAsk } from '../src/main/mac-apps';
import { opensOutside } from '../src/main/outside-links';
import type { CalendarEntry, MacAppAccess, MacAppReading, MacAppsRequest } from '../src/protocol/types.gen';
import { calendarNote } from '../src/renderer/MacApps';
import { linkAddress } from '../src/renderer/Markdown';
import { macAppsQuestion, readingLine } from '../src/renderer/requests';
import { fromThread, turnRows, type TurnView } from '../src/renderer/transcript';

const LINK = 'ical://ekevent/20270107T230000Z/5A2B-C%3A1?method=show&options=more';

const FAMILY = { id: '1', name: 'Family', account: 'iCloud' };
const OTHER = { id: '2', name: 'Family', account: 'Google' };
const GONE: CalendarEntry = { id: '', name: 'Travel', account: 'Work', chosen: true, missing: true };

/** A server on a Mac with two calendars, whose user answers macOS with `answer`. */
function server(answer: MacAppAccess = 'granted') {
  const state = { enabled: false, ask: true, access: 'notAsked' as MacAppAccess, picked: [] as string[], written: [] as unknown[] };
  const names = [FAMILY, OTHER];
  const deps: MacAppsDeps = {
    request: async (method, params) => {
      await new Promise((resolve) => setTimeout(resolve, 1));
      if (method === 'config/batchWrite') {
        const [{ keyPath, value }] = (params as { edits: Array<{ keyPath: string; value: unknown }> }).edits;
        state.written.push([keyPath, value]);
        if (keyPath === 'mac_apps.ask') state.ask = value as boolean;
        else if (keyPath === 'mac_apps.calendar.enabled') state.enabled = value as boolean;
        else state.picked = (value as Array<{ id: string }>).map((one) => one.id);
        return {};
      }
      if (method === 'macApps/access/request') state.access = answer;
      else if (method !== 'macApps/read') throw new Error(method);
      const calendars: CalendarEntry[] = state.access === 'granted' ? names.map((one) => ({ ...one, chosen: state.picked.includes(one.id) })) : [];
      return { supported: true, ask: state.ask, calendar: { enabled: state.enabled, access: state.access, calendars } };
    },
  };
  return { deps, state };
}

describe('Mac apps in Settings', () => {
  it('has macOS ask when Calendar is turned on, and picks nothing by itself', async () => {
    const { deps, state } = server();
    expect((await readMacApps(deps)).calendar.access).toBe('notAsked');
    const { calendar } = await setCalendarOn(deps, true);
    expect(calendar.calendars.map((one) => one.chosen)).toEqual([false, false]);
    expect(calendarNote(calendar).text).toBe('Pick the calendars Koda may read');
    await setCalendarOn(deps, false);
    expect(state.written).toEqual([
      ['mac_apps.calendar.enabled', true],
      ['mac_apps.calendar.enabled', false],
    ]);
  });

  it('keeps the calendars picked, also when two are picked at once, and tells two of one name apart', async () => {
    const { deps, state } = server();
    await setCalendarOn(deps, true);
    await Promise.all([chooseCalendar(deps, { ...FAMILY, chosen: true }), chooseCalendar(deps, { ...OTHER, chosen: true })]);
    expect(state.picked).toEqual(['1', '2']);
    const { calendar } = await chooseCalendar(deps, { ...FAMILY, chosen: false });
    expect(state.written.at(-1)).toEqual(['mac_apps.calendar.calendars', [{ id: '2', name: 'Family', account: 'Google' }]]);
    expect(calendarNote(calendar).text).toBe('1 of 2 calendars');
  });

  it('keeps a pick that isn’t on the Mac now, and says so', async () => {
    const { deps, state } = server();
    await setCalendarOn(deps, true);
    const request = async (method: string, params: unknown) => {
      const answer = (await deps.request(method, params)) as { calendar?: { calendars: CalendarEntry[] } };
      answer.calendar?.calendars.push(GONE);
      return answer;
    };
    const { calendar } = await chooseCalendar({ request }, { ...FAMILY, chosen: true });
    expect(state.written.at(-1)).toEqual(['mac_apps.calendar.calendars', [FAMILY, { name: 'Travel', account: 'Work' }]]);
    expect(calendarNote(calendar).text).toBe('1 of 2 calendars');
    await chooseCalendar({ request }, { ...GONE, chosen: false });
    expect(state.written.at(-1)).toEqual(['mac_apps.calendar.calendars', [FAMILY]]);
  });

  it('writes nothing for what isn’t a calendar of the Mac', async () => {
    const { deps, state } = server();
    for (const sent of [{ ...FAMILY, chosen: true }, { ...FAMILY, id: '9', chosen: true }, FAMILY, null]) await expect(chooseCalendar(deps, sent)).rejects.toThrow('refused');
    await expect(setCalendarOn(deps, 'yes')).rejects.toThrow('refused');
    await expect(setMacAppsAsk(deps, null)).rejects.toThrow('refused');
    expect(state.written).toEqual([]);
  });

  it('says what keeps Koda from reading', async () => {
    const { calendar } = await setCalendarOn(server('refused').deps, true);
    expect(calendarNote(calendar)).toEqual({ text: 'macOS doesn’t let Koda read it', blocked: true });
    expect(calendarNote({ ...calendar, access: 'notAsked' }).blocked).toBe(true);
    expect(calendarNote({ ...calendar, error: 'it broke' }).text).toContain('it broke');
    expect(calendarNote({ ...calendar, enabled: false })).toEqual({ text: 'Off', blocked: false });
  });
});

const request: MacAppsRequest = {
  apps: [{ app: 'calendar', names: ['Family', 'Home'] }],
  reason: 'To see what is planned this week.',
  model: 'claude-opus-5-6',
  modelProvider: 'anthropic',
  place: 'provider',
};

describe('the question before a thread reads', () => {
  it('says what it could read and where that goes', () => {
    const remote = macAppsQuestion(request, 'Claude Opus');
    expect(remote.question).toBe('Let this thread read your calendar?');
    expect(remote.apps).toEqual([{ app: 'calendar', name: 'Calendar', what: 'Family and Home' }]);
    expect(remote.leaves! + remote.goes).toBe('Anthropic: this thread runs on Claude Opus');
    expect(remote.answers.map((answer) => answer.decision)).toEqual(['acceptForSession', 'acceptAlways', 'decline']);
    const here = macAppsQuestion({ ...request, place: 'thisComputer' }, 'Qwen');
    expect(here.leaves).toBeNull();
    expect(here.goes).toContain('Stays on this Mac: this thread runs on Qwen. What was read leaves it if');
    expect(here.answers[1].description).toContain('Also on a remote model');
    expect(remote.answers[1].description).toBe('You can change it in Settings');
    // Not the provider's own servers.
    expect(macAppsQuestion({ ...request, host: 'proxy.example.com' }, 'Opus').leaves).toBe('proxy.example.com');
    expect(macAppsQuestion({ ...request, place: 'network' }, 'Qwen').goes).toContain('Stays in your network');
  });

  it('is the only one that “in any thread” answers', () => {
    const asked = (params: Record<string, unknown>) => ({ method: 'item/toolCall/requestApproval', params });
    expect(answerRefusal(asked({ macApps: request }), { decision: 'acceptAlways' })).toBeNull();
    expect(answerRefusal(asked({ command: 'ls', repository: '/r' }), { decision: 'acceptAlways' })).toContain('no "in any thread"');
  });
});

describe('what a reply says was read', () => {
  const reading: MacAppReading = {
    app: 'calendar',
    names: ['Family', 'Home'],
    count: 7,
    from: '2027-01-04',
    to: '2027-01-10',
    modelProvider: 'anthropic',
    place: 'provider',
  };

  it('is how much, from where, and who got it', () => {
    expect(readingLine(reading)).toEqual({ app: 'calendar', name: 'Calendar', what: 'Family and Home, Monday to Sunday', count: '7 events', wentTo: 'Anthropic' });
    expect(readingLine({ ...reading, count: 1, to: '2027-01-04', place: 'thisComputer' })).toMatchObject({ what: 'Family and Home, Monday', count: '1 event', wentTo: null });
    // A week later is another Monday.
    expect(readingLine({ ...reading, to: '2027-01-11' }).what).toBe('Family and Home, January 4 to January 11');
    // Also over the day that is an hour short.
    expect(readingLine({ ...reading, from: '2027-03-08', to: '2027-03-15' }).what).toContain('March 8 to March 15');
    expect(readingLine({ ...reading, from: '2026-12-30', to: '2027-01-12' }).what).toBe('Family and Home, December 30, 2026 to January 12, 2027');
  });

  it('counts the events in the row of work', () => {
    const call = (over: object) => ({ type: 'toolCall', id: 'c', tool: 'ReadCalendar', arguments: {}, effect: 'readOnly', status: 'completed', output: '', title: '', ...over });
    const label = (...items: object[]) => {
      const turn = { id: 't', status: 'completed', items } as unknown as TurnView;
      const row = turnRows(turn, 'normal')[0];
      return row.kind === 'lookups' ? row.label : row.kind;
    };
    expect(fromThread({ id: 'x' } as never).turns).toEqual([]);
    expect(label(call({ macAppReading: reading }), call({ id: 'd', macAppReading: { ...reading, count: 2 } }))).toBe('Read 9 events');
    expect(label(call({ macAppReading: { ...reading, count: 0 } }))).toBe('Read no events');
    expect(label(call({ status: 'inProgress' }))).toBe('Reading your calendar…');
    expect(label(call({ status: 'declined' }))).toBe('Used 1 tool');
  });
});

describe('a link to an event', () => {
  it('opens in Calendar, and no other scheme does', () => {
    for (const url of [LINK, 'ical://ekevent/5A2B-C1?method=show&options=more', 'https://example.com', 'http://example.com']) expect(opensOutside(url)).toBe(true);
    for (const url of [
      'ical://example.com/feed.ics',
      'ical://ekevent/../x?method=show&options=more',
      'ical://ekevent/5A2B?method=delete',
      'file:///etc/passwd',
      'x-apple.systempreferences:com.apple.preference.security',
      'shortcuts://run-shortcut?name=x',
    ])
      expect(opensOutside(url)).toBe(false);
    expect(linkAddress(LINK)).toBe(LINK);
    expect(linkAddress('shortcuts://run')).toBe('');
  });
});
