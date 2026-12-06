// The app's menu bar, as Claude Code's desktop app has one: the Mac's app
// menu, File, Edit, View, Window and Help, without Electron's Reload and
// Force Reload. Electron's default menu has both (Cmd+R, Shift+Cmd+R), and
// reloading the page throws away what it shows (drafts, panes) while the
// main process still holds what it opened (`page-reset.ts` lets those go
// when a load starts anyway). Edit keeps Undo, Cut, Copy, Paste and Select
// All, which a Mac's text fields take from the menu. Toggle Developer Tools
// is there only in a build that isn't packaged.
import type { MenuItemConstructorOptions } from 'electron';

/** Where Help's item opens. */
export const HELP_URL = 'https://lijunzh.github.io/koda';

/** The menu bar for `platform`; `developer` adds Toggle Developer Tools. */
export function menuTemplate(platform: NodeJS.Platform, developer: boolean, openHelp: () => void): MenuItemConstructorOptions[] {
  const mac = platform === 'darwin';
  const view: MenuItemConstructorOptions[] = [
    ...(developer ? [{ role: 'toggleDevTools' } as const, { type: 'separator' } as const] : []),
    { role: 'resetZoom' },
    { role: 'zoomIn' },
    { role: 'zoomOut' },
    { type: 'separator' },
    { role: 'togglefullscreen' },
  ];
  return [
    ...(mac ? [{ role: 'appMenu' } as const] : []),
    { role: 'fileMenu' },
    { role: 'editMenu' },
    { label: 'View', submenu: view },
    { role: 'windowMenu' },
    { role: 'help', submenu: [{ label: 'Koda Documentation', click: openHelp }] },
  ];
}
