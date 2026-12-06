// The app's page reloading or crashing: the menu has no Reload or Force
// Reload but keeps Edit's items, and a new load or a process that ends lets
// go of what the old page held, with a crash also said to the user; a load
// that only started (one the window refuses) lets go of nothing.
import { EventEmitter } from 'node:events';
import type { MenuItemConstructorOptions } from 'electron';
import { describe, expect, it } from 'vitest';
import { menuTemplate } from '../src/main/app-menu';
import { type PageContents, releaseWithPage } from '../src/main/page-reset';

/** Every role in the menu, lowercased as Electron reads them. */
function roles(items: MenuItemConstructorOptions[]): string[] {
  return items.flatMap((item) => [
    ...(item.role ? [item.role.toLowerCase()] : []),
    ...(Array.isArray(item.submenu) ? roles(item.submenu) : []),
  ]);
}

describe('the menu bar', () => {
  it('has no Reload or Force Reload, keeps Edit, and Developer Tools only in a development build', () => {
    for (const [platform, developer] of [
      ['darwin', false],
      ['darwin', true],
      ['linux', false],
    ] as const) {
      const found = roles(menuTemplate(platform, developer, () => {}));
      const where = `${platform}, developer ${developer}`;
      expect(found, where).not.toContain('reload');
      expect(found, where).not.toContain('forcereload');
      // Electron's View menu role brings Reload with it.
      expect(found, where).not.toContain('viewmenu');
      expect(found, where).toEqual(expect.arrayContaining(['editmenu', 'windowmenu', 'help']));
      expect(found.includes('appmenu'), where).toBe(platform === 'darwin');
      expect(found.includes('toggledevtools'), where).toBe(developer);
    }
  });
});

describe('letting go of what the page held', () => {
  function page() {
    const contents = new EventEmitter();
    const said: string[] = [];
    releaseWithPage(contents as unknown as PageContents, { release: () => said.push('release'), crashed: (reason) => said.push(`crashed ${reason}`) });
    return { contents, said };
  }

  it('lets go once a new page has loaded, not when a load only starts', () => {
    // Electron's order for a load the window refuses (`will-navigate`
    // cancels it): it started, and nothing replaced the page.
    const refused = page();
    refused.contents.emit('did-start-navigation', { url: 'https://example.com/', isMainFrame: true, isSameDocument: false });
    refused.contents.emit('will-navigate', {}, 'https://example.com/');
    expect(refused.said).toEqual([]);
    // A reload: it starts, then the new page commits.
    const reloaded = page();
    reloaded.contents.emit('did-start-navigation', { url: 'app://koda/index.html', isMainFrame: true, isSameDocument: false });
    reloaded.contents.emit('did-navigate', {}, 'app://koda/index.html');
    expect(reloaded.said).toEqual(['release']);
  });

  it('lets go when the page’s process ends, and says so only when it crashed', () => {
    for (const [reason, expected] of [
      ['crashed', ['release', 'crashed crashed']],
      ['oom', ['release', 'crashed oom']],
      ['clean-exit', ['release']],
    ] as const) {
      const { contents, said } = page();
      contents.emit('render-process-gone', {}, { reason });
      expect(said, reason).toEqual(expected);
    }
  });
});
