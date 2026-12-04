// Settings' API keys: a key for each provider that needs one, and Brave
// Search's for WebSearch, as the TUI's `/key` sets them. Claude Code's app
// signs in to one account and has no such section; Koda runs many
// providers, each with its own key. A key goes through the main process
// (`main/keys.ts`) to Koda's server and never comes back: the section says
// only whether one is set.
import { useCallback, useEffect, useState } from 'react';
import type { ModelProviderSummary } from '../protocol/types.gen';
import { call } from './bridge';

interface Row {
  /** A provider's id, or `webSearch` for Brave Search. */
  id: string;
  name: string;
  envKey: string;
  set: boolean;
}

/** The rows: providers that need a key, then WebSearch's. */
export function keyRows(providers: readonly ModelProviderSummary[], webSearch: { name: string; envKey: string; hasApiKey: boolean } | null): Row[] {
  const rows: Row[] = providers.filter((p) => p.requiresApiKey).map((p) => ({ id: p.id, name: p.name, envKey: p.envKey, set: p.hasApiKey }));
  if (webSearch) rows.push({ id: 'webSearch', name: `${webSearch.name} (WebSearch)`, envKey: webSearch.envKey, set: webSearch.hasApiKey });
  return rows;
}

export function ApiKeys() {
  const [rows, setRows] = useState<Row[] | null>(null);
  const [editing, setEditing] = useState<string | null>(null);
  const [key, setKey] = useState('');
  const [status, setStatus] = useState<string | null>(null);
  const load = useCallback(() => {
    Promise.all([call('modelProvider/list', {}), call('webSearch/apiKey/read', {}).catch(() => null)]).then(
      ([providers, web]) => setRows(keyRows(providers.data, web)),
      (e: Error) => setStatus(e.message),
    );
  }, []);
  useEffect(load, [load]);
  const save = (row: Row) => {
    const apiKey = key.trim();
    if (!apiKey) return;
    window.koda.setApiKey(row.id, apiKey).then(
      () => {
        setEditing(null);
        setKey('');
        setStatus(`Saved the key for ${row.name}.`);
        load();
      },
      (e: Error) => setStatus(`Not saved: ${e.message}`),
    );
  };
  const remove = (row: Row) => {
    window.koda.removeApiKey(row.id).then(
      (removed) => {
        if (!removed) return;
        setStatus(`Removed the stored key for ${row.name}. One set in ${row.envKey} still counts.`);
        load();
      },
      (e: Error) => setStatus(e.message),
    );
  };
  return (
    <section data-testid="api-keys">
      <h2>API keys</h2>
      <p className="meta">
        Each provider Koda can use, and whether its key is set. Keys are stored by Koda's server and never shown again; one set
        in the provider's environment variable is used too.
      </p>
      {(rows ?? []).map((row) => (
        <div key={row.id} className="setting" data-testid="api-key">
          <span>
            {row.name}
            <span className="setting-description">
              {row.set ? 'Set' : 'Not set'} · {row.envKey}
            </span>
          </span>
          {editing === row.id ? (
            <span className="setting-actions">
              <input
                type="password"
                aria-label={`API key for ${row.name}`}
                autoFocus
                value={key}
                onChange={(e) => setKey(e.target.value)}
                onKeyDown={(e) => e.key === 'Enter' && save(row)}
              />
              <button className="primary" disabled={!key.trim()} onClick={() => save(row)}>
                Save
              </button>
              <button
                onClick={() => {
                  setEditing(null);
                  setKey('');
                }}
              >
                Cancel
              </button>
            </span>
          ) : (
            <span className="setting-actions">
              <button onClick={() => setEditing(row.id)}>{row.set ? 'Replace' : 'Set key'}</button>
              {row.set && <button onClick={() => remove(row)}>Remove</button>}
            </span>
          )}
        </div>
      ))}
      {status && (
        <p className="meta" role="status">
          {status}
        </p>
      )}
    </section>
  );
}
