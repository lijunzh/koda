// Telling one Terminal's shell from another's, and whether it still runs.
//
// On Linux a sandboxed shell counts processes in a namespace of its own:
// `$$` is a small number there, which the next Terminal's shell prints too,
// and it names some other process out here. So a shell says its namespace as
// well. macOS has no `/proc`, and no such namespaces: the number stands alone.
import { readdirSync, readFileSync, readlinkSync } from 'node:fs';

/** Typed into a Terminal, has its shell print the line `shellIn` reads. */
export const SAY_SHELL = 'echo shell-$$@$(readlink /proc/self/ns/pid)\n';

/** The shell that a Terminal's text names, as it said last. */
export const shellIn = (text: string): string | undefined => [...text.matchAll(/^shell-(\d+@\S*)$/gm)].at(-1)?.[1];

/** Whether the shell `shellIn` named is still running. */
export function shellAlive(shell: string): boolean {
  const [pid, namespace] = shell.split('@');
  if (!namespace) {
    try {
      process.kill(Number(pid), 0);
      return true;
    } catch {
      return false;
    }
  }
  return readdirSync('/proc').some((entry) => {
    if (!/^\d+$/.test(entry)) return false;
    try {
      // `NSpid` ends with the number the process has in its own namespace.
      const status = readFileSync(`/proc/${entry}/status`, 'utf8');
      return status.match(/^NSpid:.*\s(\d+)$/m)?.[1] === pid && readlinkSync(`/proc/${entry}/ns/pid`) === namespace;
    } catch {
      return false; // it ended meanwhile, or belongs to another user
    }
  });
}
