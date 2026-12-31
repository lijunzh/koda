// What threads may read of the Mac's own apps: Settings, which the main process
// writes in config.toml through the server, the question in a thread, and what a
// reply says was read.
import { describe, expect, it } from 'vitest';
import { answerRefusal } from '../src/main/answers';
import { chooseMacAppPart, type MacAppsDeps, openPrivacy, partsOf, privacyPage, readMacApps, setMacAppOn, setMacAppsAsk } from '../src/main/mac-apps';
import { opensOutside } from '../src/main/outside-links';
import type { CalendarEntry, MacApp, MacAppAccess, MacAppReading, MacAppsRequest, MacAppsResponse } from '../src/protocol/types.gen';
import { appNote, withChoice } from '../src/renderer/MacApps';
import { linkAddress } from '../src/renderer/Markdown';
import { macAppsQuestion, readingLines } from '../src/renderer/requests';
import { fromThread, turnRows, type TurnView } from '../src/renderer/transcript';

const LINK = 'ical://ekevent/20270107T230000Z/5A2B-C%3A1?method=show&options=more';

const EMAIL = 'message://%3Ctrip%2B1%40school.example%3E';
const FAMILY = { id: '1', name: 'Family', account: 'iCloud' };
const OTHER = { id: '2', name: 'Family', account: 'Google' };
const GONE: CalendarEntry = { id: '', name: 'Travel', account: 'Work', chosen: true, missing: true };
const MINE = { id: 'm', name: 'iCloud', address: 'me@example.com' };
const THEIRS = { id: 't', name: 'iCloud', address: 'other@example.com' };

/** A server on a Mac with two calendars and two mail accounts, whose user answers macOS with `answer`. */
function server(answer: MacAppAccess = 'granted') {
  const state = {
    ask: true,
    on: { calendar: false, mail: false, messages: false },
    access: { calendar: 'notAsked', mail: 'notAsked', messages: 'notAsked' } as Record<MacApp, MacAppAccess>,
    picked: [] as string[],
    written: [] as unknown[],
  };
  const deps: MacAppsDeps = {
    request: async (method, params) => {
      await new Promise((resolve) => setTimeout(resolve, 1));
      if (method === 'config/batchWrite') {
        for (const { keyPath, value } of (params as { edits: Array<{ keyPath: string; value: unknown }> }).edits) {
          state.written.push([keyPath, value]);
          const app = keyPath.split('.')[1] as MacApp;
          if (keyPath === 'mac_apps.ask') state.ask = value as boolean;
          else if (keyPath.endsWith('.enabled')) state.on[app] = value as boolean;
          else if (!keyPath.endsWith('.ask')) state.picked = (value as Array<{ id: string }>).map((one) => one.id);
        }
        return {};
      }
      if (method === 'macApps/access/request') state.access[(params as { app: MacApp }).app] = answer;
      else if (method !== 'macApps/read') throw new Error(method);
      const there = <T extends { id: string }>(app: MacApp, all: T[]) => (state.access[app] === 'granted' ? all.map((one) => ({ ...one, chosen: state.picked.includes(one.id) })) : []);
      return {
        supported: true,
        reader: '/koda/reader/Koda.app',
        ask: state.ask,
        calendar: { enabled: state.on.calendar, ask: state.ask, access: state.access.calendar, calendars: there('calendar', [FAMILY, OTHER]) },
        mail: { enabled: state.on.mail, ask: state.ask, access: state.access.mail, accounts: there('mail', [MINE, THEIRS]) },
        messages: { enabled: state.on.messages, ask: state.ask, access: state.access.messages },
      };
    },
  };
  return { deps, state };
}

const calendar = (one: { id: string; name: string; account: string }, chosen?: boolean) => ({ app: 'calendar', id: one.id, name: one.name, more: one.account, chosen });
const on = (app: MacApp, on = true) => ({ app, on });
const note = (apps: MacAppsResponse, app: MacApp = 'calendar') => appNote(app, apps[app], partsOf(apps, app));

describe('Mac apps in Settings', () => {
  it('shows the program in Finder, and System Settings in front of it', async () => {
    const { deps } = server();
    const seen: string[] = [];
    const ways = { show: (path: string) => void seen.push(path), open: async (url: string) => void seen.push(url.split('?')[1]) };
    for (const app of ['mail', 'messages', 'calendar']) await openPrivacy(deps, app, ways);
    const reader = '/koda/reader/Koda.app';
    expect(seen).toEqual([reader, 'Privacy_AllFiles', reader, 'Privacy_AllFiles', 'Privacy_Calendars']);
    const none: MacAppsDeps = { request: () => Promise.reject(new Error('no server')) };
    await openPrivacy(none, 'mail', ways);
    expect(seen.slice(5)).toEqual(['Privacy_AllFiles']);
  });

  it('has macOS ask when Calendar is turned on, and picks nothing by itself', async () => {
    const { deps, state } = server();
    expect((await readMacApps(deps)).calendar.access).toBe('notAsked');
    const apps = await setMacAppOn(deps, on('calendar'));
    expect(partsOf(apps, 'calendar').map((one) => one.chosen)).toEqual([false, false]);
    expect(note(apps).text).toBe('Pick the calendars Koda may read');
    expect(note(apps, 'mail').text).toBe('Off');
    await setMacAppOn(deps, on('calendar', false));
    expect(state.written).toEqual([
      ['mac_apps.calendar.enabled', true],
      ['mac_apps.calendar.enabled', false],
      ['mac_apps.calendar.ask', true],
    ]);
  });

  it('keeps the calendars picked, also when two are picked at once, and tells two of one name apart', async () => {
    const { deps, state } = server();
    await setMacAppOn(deps, on('calendar'));
    await Promise.all([chooseMacAppPart(deps, calendar(FAMILY, true)), chooseMacAppPart(deps, calendar(OTHER, true))]);
    expect(state.picked).toEqual(['1', '2']);
    const apps = await chooseMacAppPart(deps, calendar(FAMILY, false));
    expect(state.written.at(-1)).toEqual(['mac_apps.calendar.calendars', [OTHER]]);
    expect(note(apps).text).toBe('1 of 2 calendars');
  });

  it('lets one mail account be read and leaves the other out', async () => {
    const { deps, state } = server();
    await setMacAppOn(deps, on('mail'));
    const apps = await chooseMacAppPart(deps, { app: 'mail', id: 'm', name: 'iCloud', more: 'me@example.com', chosen: true });
    expect(state.written.at(-1)).toEqual(['mac_apps.mail.accounts', [MINE]]);
    expect(note(apps, 'mail').text).toBe('1 of 2 accounts');
    // What shows until the server answers: that one, and not the other of its name.
    const both = withChoice(apps, { app: 'mail', id: 't', name: 'iCloud', more: 'other@example.com', chosen: true });
    expect(both.mail.accounts.map((one) => one.chosen)).toEqual([true, true]);
    const none = withChoice(apps, { app: 'mail', id: 'm', name: 'iCloud', more: 'me@example.com', chosen: false });
    expect(none.mail.accounts.map((one) => one.chosen)).toEqual([false, false]);
  });

  it('reads Messages whole, with nothing to pick', async () => {
    const { deps, state } = server();
    const apps = await setMacAppOn(deps, on('messages'));
    expect(state.written).toEqual([['mac_apps.messages.enabled', true]]);
    expect(note(apps, 'messages').text).toBe('All conversations');
    await expect(chooseMacAppPart(deps, { app: 'messages', id: '1', name: 'Dana', more: '', chosen: true })).rejects.toThrow('refused');
  });

  it('keeps a pick that isn’t on the Mac now, and says so', async () => {
    const { deps, state } = server();
    await setMacAppOn(deps, on('calendar'));
    const request = async (method: string, params: unknown) => {
      const answer = (await deps.request(method, params)) as { calendar?: { calendars: CalendarEntry[] } };
      answer.calendar?.calendars.push(GONE);
      return answer;
    };
    const apps = await chooseMacAppPart({ request }, calendar(FAMILY, true));
    expect(state.written.at(-1)).toEqual(['mac_apps.calendar.calendars', [FAMILY, { name: 'Travel', account: 'Work' }]]);
    expect(note(apps).text).toBe('1 of 2 calendars');
    await chooseMacAppPart({ request }, calendar(GONE, false));
    expect(state.written.at(-1)).toEqual(['mac_apps.calendar.calendars', [FAMILY]]);
  });

  it('writes nothing for what isn’t on the Mac', async () => {
    const { deps, state } = server();
    const family = calendar(FAMILY, true);
    for (const sent of [family, { ...family, id: '9' }, { ...family, app: 'notes' }, calendar(FAMILY), null]) await expect(chooseMacAppPart(deps, sent)).rejects.toThrow('refused');
    for (const sent of [{ app: 'notes', on: true }, { app: 'mail', on: 'yes' }, null]) await expect(setMacAppOn(deps, sent)).rejects.toThrow('refused');
    await expect(setMacAppsAsk(deps, null)).rejects.toThrow('refused');
    expect(state.written).toEqual([]);
  });

  it('says what keeps Koda from reading, and where that is changed', async () => {
    const apps = await setMacAppOn(server('refused').deps, on('calendar'));
    expect(note(apps)).toEqual({ text: 'macOS doesn’t let Koda read it', blocked: true });
    const state = (change: object) => note({ ...apps, calendar: { ...apps.calendar, ...change } });
    expect(state({ access: 'notAsked' })).toEqual({ text: 'Needs your yes to macOS', blocked: true });
    expect(state({ error: 'it broke' }).text).toContain('it broke');
    expect(state({ enabled: false })).toEqual({ text: 'Off', blocked: false });
    const freely = { access: 'granted', calendars: [{ ...FAMILY, chosen: true }], ask: false };
    const free = { ...apps, calendar: { ...apps.calendar, ...freely } } as MacAppsResponse;
    expect(note(free).text).toBe('1 of 1 calendar, without asking');
    const mail = await setMacAppOn(server('notAsked').deps, on('mail'));
    expect(note(mail, 'mail')).toEqual({ text: 'Waiting for Full Disk Access in System Settings', blocked: true });
    expect(privacyPage('calendar')).toMatch(/Privacy_Calendars$/);
    expect(privacyPage('mail')).toMatch(/Privacy_AllFiles$/);
  });
});

const request: MacAppsRequest = {
  app: 'calendar',
  names: ['Family', 'Home'],
  reason: 'To see what is planned this week.',
  model: 'claude-opus-5-6',
  modelProvider: 'anthropic',
  place: 'provider',
};

describe('the question before a thread reads', () => {
  it('is about one app, with where its text goes and three answers', () => {
    const remote = macAppsQuestion(request, 'Claude Opus');
    expect(remote.question).toBe('Let Koda read your calendar?');
    expect(remote.goes).toBe('Sent to Anthropic');
    expect(remote.answers.map(({ say, mark, then, decision }) => [[say, mark, then].filter(Boolean).join(' '), decision])).toEqual([
      ['Allow in this thread', 'acceptForSession'],
      ['Allow in all threads', 'acceptAlways'],
      ['Don’t allow in any thread', 'declineAlways'],
    ]);
    const behind = (question: typeof remote) => question.details.map(({ about, text }) => `${about} ${text}`);
    expect(behind(remote)[0]).toBe('What it can read: the calendars Family and Home. Koda can’t change anything.');
    expect(behind(remote)[1]).toContain('runs on Claude Opus, so what Koda reads goes to Anthropic');
    expect(behind(remote)).toHaveLength(2);
    const messages = macAppsQuestion({ ...request, app: 'messages', names: [], place: 'thisComputer' }, 'Qwen');
    expect(messages.question).toBe('Let Koda read your messages?');
    expect([messages.leaves, messages.goes]).toEqual([null, 'Stays on this Mac']);
    expect(messages.answers[1].description).toBe('Koda doesn’t ask about Messages again, also on a remote model');
    expect(remote.answers[1].description).toBe('Koda doesn’t ask about Calendar again');
    expect(messages.answers[2].description).toBe('Turns Messages off. Turn it back on in Settings > Mac apps');
    expect(behind(messages)[0]).toBe('What it can read: all your conversations. Koda can’t send or change anything.');
    expect(behind(messages)[1]).toContain('Qwen, runs on this Mac. If you switch the thread to a remote model');
    expect(behind(macAppsQuestion({ ...request, app: 'mail', names: ['iCloud'] }, 'Opus'))[0]).toContain('the mail account iCloud.');
    // Not the provider's own servers.
    expect(macAppsQuestion({ ...request, host: 'proxy.example.com' }, 'Opus').goes).toBe('Sent to proxy.example.com');
    expect(macAppsQuestion({ ...request, place: 'network' }, 'Qwen').goes).toBe('Stays in your network');
  });

  it('is the only one that “in any thread” answers', () => {
    const asked = (params: Record<string, unknown>) => ({ method: 'item/toolCall/requestApproval', params });
    expect(answerRefusal(asked({ macApps: request }), { decision: 'acceptAlways' })).toBeNull();
    expect(answerRefusal(asked({ macApps: request }), { decision: 'declineAlways' })).toBeNull();
    for (const decision of ['acceptAlways', 'declineAlways']) expect(answerRefusal(asked({ command: 'ls', repository: '/r' }), { decision })).toContain('no "in any thread"');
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

  const line = (change: object) => readingLines([{ ...reading, ...change }])[0];

  it('is how much, from where, and who got it', () => {
    expect(line({})).toEqual({ app: 'calendar', name: 'Calendar', what: 'Family and Home, Monday to Sunday', count: '7 events', wentTo: 'Anthropic' });
    expect(line({ count: 1, to: '2027-01-04', place: 'thisComputer' })).toMatchObject({ what: 'Family and Home, Monday', count: '1 event', wentTo: null });
    // A week later is another Monday.
    expect(line({ to: '2027-01-11' }).what).toBe('Family and Home, January 4 to January 11');
    // Also over the day that is an hour short.
    expect(line({ from: '2027-03-08', to: '2027-03-15' }).what).toContain('March 8 to March 15');
    expect(line({ from: '2026-12-30', to: '2027-01-12' }).what).toBe('Family and Home, December 30, 2026 to January 12, 2027');
  });

  const search: MacAppReading = { ...reading, app: 'mail', names: ['iCloud'], count: 0, found: 19, unanswered: true };
  const whole: MacAppReading = { ...reading, app: 'mail', names: ['iCloud'], count: 3, from: undefined, to: undefined };

  it('puts the emails read in the line of the search that found them', () => {
    const lines = readingLines([reading, search, whole, { ...whole, count: 1 }]);
    expect(lines.map((one) => [one.name, one.what, one.count])).toEqual([
      ['Calendar', 'Family and Home, Monday to Sunday', '7 events'],
      ['Mail', 'iCloud, Monday to Sunday, not answered', '19 found, 4 read'],
    ]);
    // Read by another provider's model, or with no search before it: a line of its own.
    expect(readingLines([search, { ...whole, place: 'thisComputer' }]).map((one) => one.count)).toEqual(['19 found', '3 emails']);
    expect(readingLines([whole])[0]).toMatchObject({ what: 'iCloud', count: '3 emails' });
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
    expect(label(call({ macAppReading: { ...reading, count: 0 } }))).toBe('Looked through your calendar');
    expect(label(call({ status: 'inProgress' }))).toBe('Looking through your calendar…');
    expect(label(call({ status: 'declined' }))).toBe('Used 1 tool');
    const [found, read] = [call({ id: 's', tool: 'SearchMail', macAppReading: search }), call({ id: 'r', tool: 'ReadMail', macAppReading: whole })];
    expect(label(call({ macAppReading: reading }), found, read)).toBe('Read 7 events and 3 emails');
    const talk = call({ id: 'm', tool: 'ReadMessages', macAppReading: { ...reading, app: 'messages', names: [], count: 2, unanswered: true } });
    expect(label(call({ macAppReading: reading }), found, read, talk)).toBe('Read 7 events, 3 emails and 2 conversations');
    expect(line({ app: 'messages', names: [], count: 2, unanswered: true, unread: true })).toMatchObject({ what: 'all conversations, Monday to Sunday, not answered, unread', count: '2 conversations' });
    expect(line({ search: 'dentist' }).what).toBe('Family and Home, Monday to Sunday, “dentist”');
    expect(line({ app: 'messages', names: [], count: 1, with: 'Dana' })).toMatchObject({ what: 'with “Dana”, Monday to Sunday', count: '1 conversation' });
    expect(label(found)).toBe('Looked through your mail');
  });
});

describe('a link to an event', () => {
  it('opens in Calendar, and no other scheme does', () => {
    for (const url of [LINK, EMAIL, 'imessage://+15551234567', 'imessage://dana@example.com', 'ical://ekevent/5A2B-C1?method=show&options=more', 'https://example.com', 'http://example.com']) expect(opensOutside(url)).toBe(true);
    for (const url of [
      'ical://example.com/feed.ics',
      'ical://ekevent/../x?method=show&options=more',
      'ical://ekevent/5A2B?method=delete',
      'message://%3Ca%3E?x=1',
      'message:compose',
      'imessage://+15551234567&body=hi',
      'imessage://+1555?body=hi',
      'sms:+15551234567',
      'imessage://open',
      'imessage://+15551234567%3Fbody%3Dhi',
      'file:///etc/passwd',
      'x-apple.systempreferences:com.apple.preference.security',
      'shortcuts://run-shortcut?name=x',
    ])
      expect(opensOutside(url)).toBe(false);
    expect(linkAddress(LINK)).toBe(LINK);
    expect(linkAddress(EMAIL)).toBe(EMAIL);
    expect(linkAddress('shortcuts://run')).toBe('');
  });
});
