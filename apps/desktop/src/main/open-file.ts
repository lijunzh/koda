// Opening a document in the app the computer has for its kind: `.pdf` in
// Preview, say. Not simply `open file`, which asks the file: one can carry the
// name of another app (the attribute `com.apple.LaunchServices.OpenWith`), and
// a command in the sandbox can write that, Terminal for a `.pdf`, before the
// user clicks. So macOS is asked by the ending alone, and that app is given
// the file, whatever the file says or has become since. And only an app from
// where apps are installed: one that a command left in a project, and macOS
// came to know of, isn't started.
import { execFile } from 'node:child_process';
import path from 'node:path';

/** Prints the path of the app for files that end in its argument, or nothing. */
const APP_FOR = `
ObjC.import('AppKit');
function run([ending]) {
  $.NSBundle.bundleWithPath('/System/Library/Frameworks/UniformTypeIdentifiers.framework').load;
  const type = $.NSClassFromString('UTType').typeWithFilenameExtension(ending);
  if (type.isNil()) return '';
  const app = $.NSWorkspace.sharedWorkspace.URLForApplicationToOpenContentType(type);
  return app.isNil() ? '' : ObjC.unwrap(app.path);
}`;

/** Runs a program of the system's and gives what it printed. */
export type Run = (program: string, args: string[]) => Promise<string>;
export const run: Run = (program, args) =>
  new Promise((resolve, reject) => execFile(program, args, { timeout: 15_000 }, (error, out) => (error ? reject(error) : resolve(out))));

/** Where a command in the sandbox can't put one: `/System/Volumes/Data` is the whole disk again, and `~/Applications` the user's. */
const INSTALLED = /^\/(?:Applications|System\/(?!Volumes\/)[^/]+)\/.+\.app$/;

/** The app for files that end in `ending`: null when there is none. */
export async function appFor(ending: string, runs: Run = run): Promise<string | null> {
  const app = (await runs('/usr/bin/osascript', ['-l', 'JavaScript', '-e', APP_FOR, ending])).trim();
  return INSTALLED.test(app) && !app.includes('/../') ? app : null;
}

/** Open `file`, an absolute path, in the app for its ending; false when there is none. */
export async function openByKind(file: string, runs: Run = run): Promise<boolean> {
  const app = await appFor(path.extname(file).slice(1).toLowerCase(), runs);
  if (!app) return false;
  await runs('/usr/bin/open', ['-a', app, file]);
  return true;
}
