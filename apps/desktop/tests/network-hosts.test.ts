// Settings > Network: the hosts allowed or refused for good, which the main
// process reads from and writes to config.toml through the server.
import { describe, expect, it } from 'vitest';
import { type NetworkHostsDeps, readNetworkHosts, removeNetworkHost } from '../src/main/network-hosts';

function deps(stored: Record<string, string>) {
  const sent: Array<[string, unknown]> = [];
  let domains: Record<string, string> | null = { ...stored };
  const all: NetworkHostsDeps = {
    request: async (method, params) => {
      sent.push([method, params]);
      if (method === 'config/batchWrite') {
        domains = (params as { edits: Array<{ value: Record<string, string> | null }> }).edits[0].value;
      }
      return { config: { sandbox: { network: { domains: domains ?? {} } } } };
    },
  };
  return { all, sent };
}

describe('the hosts allowed or refused for good', () => {
  it('lists allowed hosts first, then refused ones, each by name', async () => {
    const { all } = deps({ 'tracker.example': 'deny', 'github.com': 'allow', 'api.github.com': 'allow' });
    expect(await readNetworkHosts(all)).toEqual([
      { host: 'api.github.com', permission: 'allow' },
      { host: 'github.com', permission: 'allow' },
      { host: 'tracker.example', permission: 'deny' },
    ]);
  });

  it('writes the table whole without the host removed, a host being one key', async () => {
    const { all, sent } = deps({ 'github.com': 'allow', 'tracker.example': 'deny' });
    expect(await removeNetworkHost(all, 'github.com')).toEqual([{ host: 'tracker.example', permission: 'deny' }]);
    const write = sent.find(([method]) => method === 'config/batchWrite')?.[1] as { edits: unknown[] };
    expect(write.edits).toEqual([{ keyPath: 'sandbox.network.domains', value: { 'tracker.example': 'deny' }, mergeStrategy: 'replace' }]);
    // The last one removes the table.
    expect(await removeNetworkHost(all, 'tracker.example')).toEqual([]);
    expect((sent.at(-2)?.[1] as { edits: Array<{ value: unknown }> }).edits[0].value).toBeNull();
    await expect(removeNetworkHost(all, '')).rejects.toThrow(/a host/);
  });
});
