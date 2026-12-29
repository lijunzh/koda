// Settings, as a window over the app, as Claude Code's desktop app has
// them, with the sections Koda has something behind: Appearance (the theme,
// the conversation's width), Conversation (the view the app opens in), Notes
// (the notes vault, kept in Koda's config.toml), Browser (Keep cookies, kept
// by the main process), the desktop app itself
// (notifications, keeping the computer awake, versions) and the keyboard
// shortcuts.
import { Choice } from './Choice';
import { MacApps } from './MacApps';
import { PrivateFolders } from './PrivateFolders';
import { ApiKeys } from './ApiKeys';
import { Logo } from './Logo';
import { type ReactNode, useEffect, useState } from 'react';
import type { DefaultView, Prefs, Theme, Width } from './prefs';
import { useDictationOffered } from './dictation';
import { ChevronDownIcon, CloseIcon } from './Icons';
import { type Entry, MenuButton } from './Menu';
import { chosenOf, type ChosenMicrophone, microphones } from './microphone';
import { KEEP_COOKIES, useKeepCookies } from './BrowserPane';
import { folderName } from './requests';
import { SHORTCUTS } from './shortcuts';
import { useDialog } from './useDialog';

interface Props {
  prefs: Prefs;
  onPrefs(prefs: Prefs): void;
  /** The app's and the server's versions, when connected. */
  appVersion: string | null;
  version: string | null;
  onClose(): void;
  /** The section it opens at: API keys for `/key`, shortcuts for Cmd+/. */
  initialSection?: Section;
}

export type Section = 'appearance' | 'conversation' | 'notes' | 'network' | 'private' | 'macApps' | 'keys' | 'browser' | 'app' | 'shortcuts';

const SECTIONS: Array<{ id: Section; label: string }> = [
  { id: 'appearance', label: 'Appearance' },
  { id: 'conversation', label: 'Conversation' },
  { id: 'notes', label: 'Notes' },
  { id: 'network', label: 'Permissions' },
  { id: 'private', label: 'Private folders' },
  { id: 'macApps', label: 'Mac apps' },
  { id: 'keys', label: 'API keys' },
  { id: 'browser', label: 'Browser' },
  { id: 'app', label: 'Desktop app' },
  { id: 'shortcuts', label: 'Keyboard shortcuts' },
];

const THEMES: Array<{ value: Theme; label: string; icon: string }> = [
  { value: 'system', label: 'System', icon: '▭' },
  { value: 'light', label: 'Light', icon: '☀' },
  { value: 'dark', label: 'Dark', icon: '☾' },
];
const WIDTHS: Array<{ value: Width; label: string }> = [
  { value: 'narrow', label: 'Narrow' },
  { value: 'wide', label: 'Wide' },
];
const VIEWS: Array<{ value: DefaultView; label: string }> = [
  { value: 'normal', label: 'Normal' },
  { value: 'thinking', label: 'Thinking' },
  { value: 'verbose', label: 'Verbose' },
];

function Setting({ label, description, children }: { label: string; description?: string; children: ReactNode }) {
  return (
    <div className="setting">
      <span>
        {label}
        {description && <span className="setting-description">{description}</span>}
      </span>
      {children}
    </div>
  );
}

/** Keep cookies, as Claude's Settings › Browser has it, with its description. */
function BrowserSettings() {
  const [keep, setKeep] = useKeepCookies();
  return (
    <Setting
      label="Keep cookies"
      description="Save cookies, local storage, and login sessions for Browser tabs across app restarts. Shared uses the same data for every thread in a project. Per thread gives each thread its own copy, so threads never see each other’s logins. Changing it deletes what the earlier setting saved."
    >
      {keep && <Choice label="Keep cookies" value={keep} choices={[...KEEP_COOKIES]} onPick={setKeep} />}
    </Setting>
  );
}

function ImportSetting() {
  return (
    <Setting
      label="Import cookies from other browsers"
      description="Import cookies from your browser so your sites open signed in. In the Browser, open ⋯ and choose Import cookies… or Manage imported cookies."
    >
      {null}
    </Setting>
  );
}

export function Switch({ label, on, onToggle }: { label: string; on: boolean; onToggle(on: boolean): void }) {
  return (
    <button className="switch" role="switch" aria-checked={on} aria-label={label} onClick={() => onToggle(!on)}>
      <span />
    </button>
  );
}

/** Prompt suggestions, in Koda's config.toml through the main process. */
function PromptSuggestions() {
  // `undefined` until read.
  const [on, setOn] = useState<boolean | undefined>(undefined);
  const [error, setError] = useState<string | null>(null);
  const run = (action: () => Promise<boolean>) => {
    setError(null);
    action().then(setOn, (e: unknown) => setError(e instanceof Error ? e.message : String(e)));
  };
  useEffect(() => run(() => window.koda.promptSuggestions()), []);
  return (
    <>
      <Setting
        label="Prompt suggestions"
        description="After Koda replies, suggest your next prompt as gray text in the empty prompt box; Tab or → takes it. Each suggestion is one short extra request to the model. Threads use the change when they next start or resume."
      >
        <Switch label="Prompt suggestions" on={on ?? true} onToggle={(next) => run(() => window.koda.setPromptSuggestions(next))} />
      </Setting>
      {error && (
        <p className="meta" role="alert">
          {error}
        </p>
      )}
    </>
  );
}

/** What dictation is heard with: `chosen`, or null for whatever input macOS has at the time. */
function MicrophoneSetting({ chosen, onChoose }: { chosen: ChosenMicrophone | null; onChoose(microphone: ChosenMicrophone | null): void }) {
  const offered = useDictationOffered();
  const [there, setThere] = useState<Awaited<ReturnType<typeof microphones>>>({ system: null, named: [] });
  useEffect(() => {
    if (!offered) return;
    const { mediaDevices } = navigator;
    const read = () => void microphones().then(setThere, () => {});
    read();
    // One is plugged in or out, or the system's is another.
    mediaDevices.addEventListener('devicechange', read);
    return () => mediaDevices.removeEventListener('devicechange', read);
  }, [offered]);
  if (!offered) return null;

  const system = there.system ? `System (${there.system})` : 'System';
  const now = chosen && (chosenOf(there.named, chosen) ?? chosen);
  // The chosen one stays listed while it is unplugged.
  const named = now && !there.named.includes(now) ? [...there.named, now] : there.named;
  const entry = (one: ChosenMicrophone | null): Entry => ({
    type: 'item',
    id: one?.id ?? 'system',
    label: one?.name ?? system,
    checked: now?.id === one?.id,
    onPick: () => onChoose(one),
  });
  return (
    <Setting label="Microphone" description="For dictation. System follows the input chosen in macOS.">
      <MenuButton label="Microphone" entries={[null, ...named].map(entry)} className="menu-button bordered" right>
        {now?.name ?? system}
        <span className="caret" aria-hidden>
          <ChevronDownIcon size={14} />
        </span>
      </MenuButton>
    </Setting>
  );
}

/**
 * The notes vault, from Koda's config.toml through the main process: the
 * folder is picked in the system's dialog, and Clear removes the setting.
 */
function NotesVault() {
  // `undefined` until read.
  const [vault, setVault] = useState<string | null | undefined>(undefined);
  const [error, setError] = useState<string | null>(null);
  const run = (action: () => Promise<string | null>) => {
    setError(null);
    action().then(setVault, (e: unknown) => setError(e instanceof Error ? e.message : String(e)));
  };
  useEffect(() => run(() => window.koda.notesVault()), []);
  return (
    <>
      <Setting
        label="Notes vault"
        description="A folder of your notes, such as an Obsidian vault. Koda searches it before asking about something you wrote down, and asks before writing there; “for this thread” then covers the whole vault. New threads use the change."
      >
        <div className="setting-actions">
          <code data-testid="notes-vault">{vault === undefined ? '…' : (vault ?? 'Not set')}</code>
          <button onClick={() => run(() => window.koda.pickNotesVault())}>Choose…</button>
          {vault && <button onClick={() => run(() => window.koda.clearNotesVault())}>Clear</button>}
        </div>
      </Setting>
      {error && (
        <p className="meta" role="alert">
          {error}
        </p>
      )}
    </>
  );
}

/**
 * The commands that leave the sandbox without asking, by repository: what an
 * approval's "don't ask again in …" kept, and any set in config.toml.
 */
function AllowedCommands() {
  const [allowed, setAllowed] = useState<Array<{ repository: string; command: string }> | undefined>(undefined);
  const [error, setError] = useState<string | null>(null);
  const run = (action: () => Promise<Array<{ repository: string; command: string }>>) => {
    setError(null);
    action().then(setAllowed, (e: unknown) => setError(e instanceof Error ? e.message : String(e)));
  };
  useEffect(() => run(() => window.koda.allowedCommands()), []);
  return (
    <>
      <Setting
        label="Commands allowed outside the sandbox"
        description="These run outside the sandbox without asking, each in its own repository. “Yes, and don't ask again” in a repository adds them here. A star stands for whatever follows. Deletes, forced pushes and sudo always ask."
      >
        {allowed === undefined ? (
          <span className="meta">…</span>
        ) : allowed.length === 0 ? (
          <span className="meta" data-testid="allowed-commands-empty">
            None yet
          </span>
        ) : (
          <ul className="network-hosts" data-testid="allowed-commands">
            {allowed.map((one) => (
              <li key={`${one.repository}\n${one.command}`}>
                <code>{one.command}</code>
                <span className="meta" title={one.repository}>
                  {folderName(one.repository)}
                </span>
                <button aria-label={`Remove ${one.command} in ${folderName(one.repository)}`} onClick={() => run(() => window.koda.removeAllowedCommand(one))}>
                  Remove
                </button>
              </li>
            ))}
          </ul>
        )}
      </Setting>
      {error && (
        <p className="meta" role="alert">
          {error}
        </p>
      )}
    </>
  );
}

/**
 * The hosts commands reach or are refused without asking: what a network
 * approval's "Yes, and don't ask again" saved, and any set in config.toml.
 * Removing one makes commands ask about it again.
 */
function NetworkHosts() {
  const [hosts, setHosts] = useState<Array<{ host: string; permission: 'allow' | 'deny' }> | undefined>(undefined);
  const [error, setError] = useState<string | null>(null);
  const run = (action: () => Promise<Array<{ host: string; permission: 'allow' | 'deny' }>>) => {
    setError(null);
    action().then(setHosts, (e: unknown) => setError(e instanceof Error ? e.message : String(e)));
  };
  useEffect(() => run(() => window.koda.networkHosts()), []);
  return (
    <>
      <Setting
        label="Allowed and refused hosts"
        description="Sandboxed commands reach an allowed host without asking, and never reach a refused one. “Yes, always” on a request to reach one adds it here. Remove one to be asked again; threads that are open keep it until they end."
      >
        {hosts === undefined ? (
          <span className="meta">…</span>
        ) : hosts.length === 0 ? (
          <span className="meta" data-testid="network-hosts-empty">
            None yet
          </span>
        ) : (
          <ul className="network-hosts" data-testid="network-hosts">
            {hosts.map(({ host, permission }) => (
              <li key={host}>
                <code>{host}</code>
                <span className="meta">{permission === 'allow' ? 'Allowed' : 'Refused'}</span>
                <button aria-label={`Remove ${host}`} onClick={() => run(() => window.koda.removeNetworkHost(host))}>
                  Remove
                </button>
              </li>
            ))}
          </ul>
        )}
      </Setting>
      {error && (
        <p className="meta" role="alert">
          {error}
        </p>
      )}
    </>
  );
}

export function Settings({ prefs, onPrefs, appVersion, version, onClose, initialSection }: Props) {
  const [section, setSection] = useState<Section>(initialSection ?? 'appearance');
  useEffect(() => {
    if (initialSection) setSection(initialSection);
  }, [initialSection]);
  const dialog = useDialog(onClose);
  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div ref={dialog} tabIndex={-1} className="settings" role="dialog" aria-modal="true" aria-label="Settings" data-testid="settings">
        <header>
          <strong>Settings</strong>
          <button className="icon-button" aria-label="Close settings" onClick={onClose}>
            <CloseIcon />
          </button>
        </header>
        <div className="settings-body">
          <nav aria-label="Settings sections">
            {SECTIONS.map((s) => (
              <button
                key={s.id}
                className={s.id === section ? 'thread selected' : 'thread'}
                aria-current={s.id === section ? 'true' : undefined}
                onClick={() => setSection(s.id)}
              >
                {s.label}
              </button>
            ))}
          </nav>
          {section === 'appearance' && (
            <section>
              <h2>Appearance</h2>
              <Setting label="Theme">
                <Choice label="Theme" value={prefs.theme} choices={THEMES} onPick={(theme) => onPrefs({ ...prefs, theme })} />
              </Setting>
              <Setting label="Transcript width">
                <Choice label="Transcript width" value={prefs.width} choices={WIDTHS} onPick={(width) => onPrefs({ ...prefs, width })} />
              </Setting>
              <p className="meta">Motion follows your system's Reduce motion setting.</p>
            </section>
          )}
          {section === 'conversation' && (
            <section>
              <h2>Conversation</h2>
              <Setting label="Default transcript view" description="How much detail the app shows when it opens. Ctrl+O changes it at any time.">
                <Choice label="Default transcript view" value={prefs.view} choices={VIEWS} onPick={(view) => onPrefs({ ...prefs, view })} />
              </Setting>
              <PromptSuggestions />
              <MicrophoneSetting chosen={prefs.microphone} onChoose={(microphone) => onPrefs({ ...prefs, microphone })} />
            </section>
          )}
          {section === 'notes' && (
            <section>
              <h2>Notes</h2>
              <NotesVault />
            </section>
          )}
          {section === 'network' && (
            <section>
              <h2>Permissions</h2>
              <AllowedCommands />
              <NetworkHosts />
            </section>
          )}
          {section === 'private' && <PrivateFolders />}
          {section === 'macApps' && <MacApps />}
          {section === 'keys' && <ApiKeys />}
          {section === 'browser' && (
            <section>
              <h2>Browser</h2>
              <BrowserSettings />
              <ImportSetting />
            </section>
          )}
          {section === 'app' && (
            <section>
              <h2>Desktop app</h2>
              <div className="about">
                <Logo size={48} />
                <div>
                  <strong>Koda</strong>
                  <span className="meta">An AI coding agent, on your machine</span>
                </div>
              </div>
              <Setting label="Notifications" description="Say when Koda needs you or has finished, while the app isn't in front.">
                <Switch label="Notifications" on={prefs.notifications} onToggle={(notifications) => onPrefs({ ...prefs, notifications })} />
              </Setting>
              <Setting
                label="Keep computer awake"
                description="Keep the computer from idle-sleeping while the app is open, so a long turn can finish. The display can still turn off."
              >
                <Switch label="Keep computer awake" on={prefs.keepAwake} onToggle={(keepAwake) => onPrefs({ ...prefs, keepAwake })} />
              </Setting>
              <Setting label="Desktop app version">
                <span className="meta">{appVersion ?? '—'}</span>
              </Setting>
              <Setting label="Server version" description="The app and Koda's background server always run one version.">
                <span className="meta">{version ?? 'not connected'}</span>
              </Setting>
            </section>
          )}
          {section === 'shortcuts' && (
            <section>
              <h2>Keyboard shortcuts</h2>
              <dl className="shortcuts">
                {SHORTCUTS.map(([keys, what]) => (
                  <div key={keys} className="setting">
                    <dt>{what}</dt>
                    <dd>
                      <kbd>{keys}</kbd>
                    </dd>
                  </div>
                ))}
              </dl>
            </section>
          )}
        </div>
      </div>
    </div>
  );
}
