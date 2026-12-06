// The app's page reloading or crashing: the menu has no Reload or Force
// Reload but keeps Edit's items, and a new load or a process that ends lets
// go of what the old page held, with a crash also said to the user.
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

  it('lets go when the page loads again, not for a frame or a link in the page', () => {
    const cases: Array<[{ isMainFrame: boolean; isSameDocument: boolean }, string[]]> = [
      [{ isMainFrame: true, isSameDocument: false }, ['release']],
      [{ isMainFrame: true, isSameDocument: true }, []],
      [{ isMainFrame: false, isSameDocument: false }, []],
    ];
    for (const [details, expected] of cases) {
      const { contents, said } = page();
      contents.emit('did-start-navigation', details);
      expect(said, JSON.stringify(details)).toEqual(expected);
    }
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
