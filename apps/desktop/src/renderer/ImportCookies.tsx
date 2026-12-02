// "Import cookies…" and "Manage imported cookies", from the Browser's "⋯",
// as Claude Code's desktop app has them (read from its bundle, 2026-12-02):
// choose a browser profile, agree, choose the sites, import. The main
// process reads the browser and writes into the pane's browser
// (`main/browser-import.ts`, `main/browser-views.ts`); this is the dialog.
import { useEffect, useMemo, useState } from 'react';
import type { KeepCookies } from '../main/browser-storage';
import type { ImportProfile, ImportSite } from '../main/browser-views';
import { CloseIcon } from './Icons';

const clean = (e: unknown) => String((e as Error)?.message ?? e).replace(/^(Error invoking remote method '[^']+': )?(Error: )?/, '');

function Dialog({ label, onClose, children }: { label: string; onClose(): void; children: React.ReactNode }) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);
  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="import-cookies" role="dialog" aria-modal="true" aria-label={label} data-testid="import-cookies">
        <header>
          <strong>{label}</strong>
          <button className="icon-button" aria-label="Close" onClick={onClose}>
            <CloseIcon />
          </button>
        </header>
        {children}
      </div>
    </div>
  );
}

const TAGS: Record<'payments' | 'sign-in', string> = { payments: 'Bank or payments', 'sign-in': 'Sign-in provider' };

const profileLabel = (p: ImportProfile) => `${p.browserName} — ${p.name === 'Default' ? 'Default profile' : p.name}`;

interface ImportProps {
  /** The pane whose browser gets the cookies. */
  browser: string;
  keep: KeepCookies | null;
  onClose(): void;
}

/** Claude's "Import cookies from your browser". */
export function ImportCookies({ browser, keep, onClose }: ImportProps) {
  const [profiles, setProfiles] = useState<ImportProfile[] | null>(null);
  const [profile, setProfile] = useState('');
  const [keepSignedIn, setKeepSignedIn] = useState(false);
  const [listed, setListed] = useState<{ ticket: string; profile: { name: string; browserName: string }; sites: ImportSite[] } | null>(null);
  const [chosen, setChosen] = useState<Set<string>>(new Set());
  const [filter, setFilter] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<string[] | null>(null);

  useEffect(() => {
    void window.koda.browserImportProfiles().then(
      (list) => {
        setProfiles(list);
        setProfile(list.find((p) => p.lastUsed)?.id ?? list[0]?.id ?? '');
      },
      (e) => setError(clean(e)),
    );
  }, []);

  const picked = profiles?.find((p) => p.id === profile);
  const shown = useMemo(() => {
    const f = filter.trim().toLowerCase();
    return (listed?.sites ?? []).filter((s) => !f || s.site.includes(f));
  }, [listed, filter]);

  const list = () => {
    setBusy(true);
    setError(null);
    void window.koda
      .browserImportSites(browser, profile)
      .then(
        (r) => {
          if (r.ok) setListed(r);
          else if (r.error) setError(r.error);
        },
        (e) => setError(clean(e)),
      )
      .finally(() => setBusy(false));
  };

  const run = () => {
    if (!listed) return;
    setBusy(true);
    setError(null);
    void window.koda
      .browserImportRun(browser, listed.ticket, [...chosen], keepSignedIn)
      .then(
        (r) => {
          if (r.ok) setDone(r.messages);
          else {
            setError(r.error);
            setListed(null);
            setChosen(new Set());
          }
        },
        (e) => setError(clean(e)),
      )
      .finally(() => setBusy(false));
  };

  const browserName = listed?.profile.browserName ?? picked?.browserName ?? 'your browser';

  return (
    <Dialog label="Import cookies from your browser" onClose={onClose}>
      <div className="import-body">
        {done ? (
          done.map((m) => <p key={m}>{m}</p>)
        ) : listed ? (
          <>
            <h3>Choose sites to import</h3>
            <p className="meta">
              Sites with cookies in your {listed.profile.browserName} profile “{listed.profile.name}”.
            </p>
            <input className="import-filter" aria-label="Filter sites" placeholder="Filter sites" value={filter} onChange={(e) => setFilter(e.target.value)} />
            <ul className="import-sites" aria-label="Sites">
              {shown.length === 0 && <li className="meta">No sites match.</li>}
              {shown.map((s) => (
                <li key={s.site}>
                  <label>
                    <input
                      type="checkbox"
                      checked={chosen.has(s.site)}
                      onChange={(e) => {
                        const next = new Set(chosen);
                        if (e.target.checked) next.add(s.site);
                        else next.delete(s.site);
                        setChosen(next);
                      }}
                    />
                    <span className="import-site">{s.site}</span>
                    {s.sensitive && <span className="import-tag">{TAGS[s.sensitive]}</span>}
                    <span className="meta">
                      {s.cookieCount} {s.cookieCount === 1 ? 'cookie' : 'cookies'}
                    </span>
                  </label>
                </li>
              ))}
            </ul>
            {busy && listed.profile.browserName !== 'Firefox' && (
              <p className="meta">
                macOS may ask for your Mac login password to unlock {browserName}’s cookies. Enter it and choose Allow, not Always Allow.
              </p>
            )}
          </>
        ) : (
          <>
            <p className="meta">Import cookies from your browser so your sites open signed in here.</p>
            {profiles && profiles.length === 0 && <p>No browser found</p>}
            {profiles && profiles.length > 0 && (
              <label className="import-field">
                Choose a browser
                <select aria-label="Choose a browser" value={profile} onChange={(e) => setProfile(e.target.value)}>
                  {profiles.map((p) => (
                    <option key={p.id} value={p.id}>
                      {profileLabel(p)}
                    </option>
                  ))}
                </select>
              </label>
            )}
            <label className="import-field import-check">
              <input
                type="checkbox"
                checked={keep !== 'none' || keepSignedIn}
                disabled={keep !== 'none'}
                onChange={(e) => setKeepSignedIn(e.target.checked)}
              />
              <span>
                Keep me signed in between sessions
                <span className="meta">
                  {keep === 'session'
                    ? 'Keep cookies is set to Per session'
                    : keep === 'shared'
                      ? 'Keep cookies is already on'
                      : keepSignedIn
                        ? 'Sets Keep cookies to Shared'
                        : 'Keeps you signed in until you quit the app.'}
                </span>
              </span>
            </label>
            <p className="meta">{picked?.browser === 'firefox' ? 'Cookies only. Passwords aren’t imported.' : 'Cookies and site data only. Passwords aren’t imported.'}</p>
          </>
        )}
        {error && (
          <p className="problem" role="alert">
            {error}
          </p>
        )}
      </div>
      <footer className="import-foot">
        {done ? (
          <button className="primary" onClick={onClose}>
            Done
          </button>
        ) : (
          <>
            <button onClick={onClose}>Cancel</button>
            {listed ? (
              <button className="primary" disabled={busy || chosen.size === 0} onClick={run}>
                {busy ? 'Importing…' : chosen.size === 0 ? 'Choose a site' : 'Import'}
              </button>
            ) : (
              <button className="primary" disabled={busy || !picked} onClick={list}>
                Continue
              </button>
            )}
          </>
        )}
      </footer>
    </Dialog>
  );
}

interface ManageProps {
  browser: string;
  onImport(): void;
  onClose(): void;
}

/** Claude's "Manage imported cookies": the sites imported into this browser, each removable. */
export function ManageImported({ browser, onImport, onClose }: ManageProps) {
  const [sites, setSites] = useState<Array<{ site: string; at: string }> | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    void window.koda.browserImported(browser).then(setSites, (e) => setError(clean(e)));
  }, [browser]);
  return (
    <Dialog label="Manage imported cookies" onClose={onClose}>
      <div className="import-body">
        <p className="meta">Sites you’ve imported into Koda’s browser pane.</p>
        {sites && sites.length === 0 && <p>No imported sites.</p>}
        <ul className="import-sites" aria-label="Imported sites">
          {sites?.map((s) => (
            <li key={s.site}>
              <span className="import-site">{s.site}</span>
              <span className="meta">{new Date(s.at).toLocaleDateString()}</span>
              <button
                className="link"
                aria-label={`Remove ${s.site}`}
                onClick={() => void window.koda.browserRemoveImported(browser, s.site).then(setSites, () => setError('Couldn’t remove that site. Try again.'))}
              >
                Remove
              </button>
            </li>
          ))}
        </ul>
        {error && (
          <p className="problem" role="alert">
            {error}
          </p>
        )}
      </div>
      <footer className="import-foot">
        <button onClick={onImport}>Import more</button>
        <button className="primary" onClick={onClose}>
          Done
        </button>
      </footer>
    </Dialog>
  );
}
