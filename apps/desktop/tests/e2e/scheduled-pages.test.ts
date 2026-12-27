// The scheduled jobs' pages, against a real `koda serve` and a scripted model:
// a job made with the form, run, looked at, changed, paused and removed; and
// the app without its window.
import { mkdirSync, realpathSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import type { BrowserWindow } from 'electron';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { koda, type OpenApp, openApp, shutDown, stopServer } from './app';
import { type Model, type Reply, scriptedModel, useModel } from './model';

let open: OpenApp | undefined;
let model: Model | undefined;
const homes: string[] = [];

afterEach(async () => {
  await shutDown(open, homes.splice(0));
  open = undefined;
  model?.close();
  model = undefined;
});

async function start(replies: Reply[], env: Record<string, string> = {}) {
  const home = scratch();
  homes.push(home);
  model = await scriptedModel(replies);
  useModel(home, model);
  const project = path.join(home, 'weather-app');
  mkdirSync(project);
  open = await openApp(home, env);
  const { app, page } = open;
  await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
  // The system's dialogs: this folder, and yes.
  await app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    dialog.showMessageBox = (async () => ({ response: 0, checkboxChecked: false })) as unknown as typeof dialog.showMessageBox;
  }, realpathSync(project));
  return { app, page };
}

const shot = async (name: string) => {
  if (process.env.KODA_SHOTS) await open!.page.screenshot({ path: path.join(process.env.KODA_SHOTS, `${name}.png`) });
};

describe.skipIf(!koda)('the scheduled jobs', () => {
  it('are made, run, looked at, changed, paused and removed', async () => {
    const report = (found: string, summary: string) => ({ tool: 'ScheduleJob', args: { action: 'report', found, summary } });
    const { app, page } = await start([
      report('something', '2 packages can be updated'),
      { text: 'Two packages can be updated: a and b.' },
      report('nothing', 'All up to date'),
      { text: 'Nothing to update.' },
    ], { KODA_TEST_LOGIN: '1' });
    await page.getByRole('button', { name: 'Scheduled', exact: true }).click();
    await page.getByText('It shows up here.').waitFor();
    await page.getByRole('button', { name: 'New job' }).click();
    const form = page.getByTestId('job-dialog');
    await form.getByRole('button', { name: 'Create job' }).click();
    await form.getByText('Give the job a name.').waitFor();
    await form.getByLabel('Name').fill('Update dependencies');
    await form.getByLabel('Instructions').fill('Update what is safe to update, and run the tests.');
    await form.getByLabel('Repeats').selectOption('days');
    await form.getByLabel('Time').fill('10:00');
    await form.getByRole('button', { name: 'Folder' }).click();
    await form.getByRole('menuitem', { name: 'Open folder…' }).click();
    await form.getByRole('button', { name: 'Folder' }).getByText('weather-app').waitFor();
    await shot('job-form');
    await form.getByRole('button', { name: 'Create job' }).click();

    // Its page: run it, and see what came of it.
    const job = page.getByTestId('job-page');
    await job.getByText('It hasn’t run yet.').waitFor();
    expect(await job.textContent()).toContain('Mondays at 10:00 AM');
    await job.getByRole('button', { name: 'Run now' }).click();
    const runs = job.getByTestId('job-run');
    await runs.getByText('2 packages can be updated').waitFor({ timeout: 30_000 });
    await runs.getByRole('img', { name: 'new result' }).waitFor();
    // One row in the sidebar for the job, not one a run, with the same dot.
    const side = page.getByTestId('scheduled-runs');
    await side.getByText('Update dependencies').waitFor();
    await side.getByRole('img', { name: 'new result' }).waitFor();
    expect(await page.getByTestId('folder-group').count()).toBe(0);
    await shot('job-page');

    // Its thread: the job's prompt isn't drawn as the user's.
    await runs.getByRole('button', { name: 'Open' }).click();
    await page.getByTestId('scheduled-prompt').getByText('Update what is safe to update, and run the tests.').waitFor();
    expect(await page.getByTestId('user-message').count()).toBe(0);
    await page.getByTestId('agent-message').getByText('Two packages can be updated').waitFor();
    await page.getByTestId('scheduled-prompt').getByRole('button', { name: 'Update dependencies' }).click();
    await job.getByRole('button', { name: 'Run now' }).click();
    await runs.getByText('Nothing needed you').waitFor({ timeout: 30_000 });
    expect(await runs.getByRole('img', { name: 'new result' }).count()).toBe(0);

    await job.getByRole('button', { name: 'Edit' }).click();
    expect(await form.getByLabel('Repeats').inputValue()).toBe('days');
    await form.getByRole('button', { name: 'Thu' }).click();
    await form.getByLabel('Until (optional)').fill('the release');
    await form.getByRole('button', { name: 'Save' }).click();
    await job.getByText('Mondays and Thursdays at 10:00 AM, until the release').waitFor();
    await job.getByRole('switch', { name: 'Active' }).click();
    await job.getByText('Paused', { exact: true }).waitFor();

    await job.getByRole('button', { name: 'Scheduled' }).click();
    const list = page.getByTestId('scheduled-page');
    await list.getByRole('heading', { name: 'Paused' }).waitFor();
    // Asked once.
    await list.getByTestId('login-offer').getByRole('button', { name: 'Start at login' }).click();
    await list.getByTestId('login-offer').waitFor({ state: 'detached' });
    await list.getByRole('button', { name: 'Actions for Update dependencies' }).click();
    await list.getByRole('menuitem', { name: 'Delete' }).click();
    await list.getByText('It shows up here.').waitFor();
    expect(await side.count()).toBe(0);
    // The two results: the first was new to tell of, the second kept quiet.
    const told = await app.evaluate(() => (globalThis as { kodaTestNotices?: Array<{ title: string; body: string }> }).kodaTestNotices ?? []);
    expect(told).toEqual([{ title: 'Update dependencies', body: '2 packages can be updated' }]);
  });

  it('keep what needs the user in sight, count every run, and lose nothing that was changed elsewhere', async () => {
    const { app, page } = await start([]);
    const home = homes[0];
    const ask = (method: string, params: object) =>
      app.evaluate(
        (_e, [m, p]) => (globalThis as unknown as { kodaTestConnection: { request(m: string, p: object): Promise<unknown> } }).kodaTestConnection.request(m, p),
        [method, params] as const,
      ) as Promise<{ job: { id: string; name: string; prompt: string; scheduleText: string; status: string } }>;
    const { job } = await ask('job/create', {
      name: 'Watch the build',
      prompt: 'Look at the last build.',
      schedule: { type: 'cron', expression: '30 8 * * 1-4' },
      cwd: realpathSync(path.join(home, 'weather-app')),
      mode: 'auto',
      modelProvider: 'lm-studio',
      model: 'stub',
    });
    // Sixty quiet runs this hour, after one that left something for the user.
    const db = new DatabaseSync(path.join(home, 'koda', 'db', 'koda.db'));
    const now = Math.floor(Date.now() / 1000);
    const run = db.prepare(
      'INSERT INTO scheduled_runs (id, job_id, due_at, status, thread_id, summary, needs_user, tokens, started_at, ended_at, quiet) VALUES (?,?,?,?,?,?,?,?,?,?,?)',
    );
    for (let i = 0; i <= 60; i++) run.run(`r${i}`, job.id, now - 100 + i, 'completed', `t${i}`, 'Seen', i ? 0 : 1, 1000, now - 100 + i, now - 99 + i, i ? 1 : 0);
    db.close();
    await page.getByRole('button', { name: 'Scheduled', exact: true }).click();
    const list = page.getByTestId('scheduled-page');
    const row = list.getByTestId('job-row');
    // Listed as the job was made: once more, with its runs.
    await page.reload();
    await page.getByRole('button', { name: 'Scheduled', exact: true }).click();
    await row.getByText('needs you').waitFor();
    await row.getByText('Watch the build').click();
    const page_ = page.getByTestId('job-page');
    const month = new Date((now - 100) * 1000).getMonth() === new Date().getMonth();
    if (month) await page_.getByText('61 runs this month, 61k tokens').waitFor();

    // The connection goes and comes back: nothing shows less.
    const between = new DatabaseSync(path.join(home, 'koda', 'db', 'koda.db'));
    between.exec(
      "INSERT INTO scheduled_runs (id, job_id, due_at, status, thread_id, summary, needs_user, tokens, started_at, ended_at, quiet) SELECT 'late', job_id, due_at + 61, status, thread_id, summary, 0, tokens, started_at, ended_at, 1 FROM scheduled_runs WHERE id = 'r0'",
    );
    between.exec("UPDATE scheduled_jobs SET description = 'Changed while it was away'");
    between.close();
    const restarted = page.evaluate(() => new Promise<void>((resolve) => window.koda.onStatus((s) => s.state === 'connected' && resolve())));
    stopServer(home);
    await restarted;
    // Asked for again on the page as it stands: a run that came meanwhile, and all before it.
    if (month) await page_.getByText('62 runs this month, 62k tokens').waitFor();
    await page.getByRole('button', { name: 'Back' }).click();
    await row.getByText('Changed while it was away').waitFor();
    await row.getByText('needs you').waitFor();
    await row.getByText('Watch the build').click();
    if (month) await page_.getByText('62 runs this month, 62k tokens').waitFor();

    // Changed elsewhere while the form is open: the form changes only its own.
    await page_.getByRole('button', { name: 'Edit' }).click();
    const form = page.getByTestId('job-dialog');
    await ask('job/update', { jobId: job.id, prompt: 'Look twice.', schedule: { type: 'cron', expression: '0 7 * * *' } });
    // The page behind the form has it, and the form mustn't take it for its own change.
    await page_.getByText('Every day at 7:00 AM').waitFor();
    await form.getByLabel('Name').fill('Watch it');
    await form.getByRole('button', { name: 'Save' }).click();
    await page_.getByRole('heading', { name: 'Watch it', level: 2 }).waitFor();
    const { job: saved } = await ask('job/read', { jobId: job.id });
    expect(saved).toMatchObject({ name: 'Watch it', prompt: 'Look twice.', scheduleText: 'Every day at 7:00 AM' });
  });

  it.skipIf(process.platform !== 'darwin')('go on with the window closed, which the Dock brings back as it was', async () => {
    const { app, page } = await start([]);
    await page.getByRole('textbox', { name: 'Prompt' }).fill('half a thought');
    const visible = () => app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().map((w: BrowserWindow) => w.isVisible()));
    await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].close());
    await expect.poll(visible).toEqual([false]);
    // Its banner can't be seen: that the server is gone for good is notified, once.
    const told = () => app.evaluate(() => ((globalThis as { kodaTestNotices?: Array<{ title: string }> }).kodaTestNotices ?? []).map((n) => n.title));
    const says = (state: string) =>
      app.evaluate((_e, s) => void (globalThis as unknown as { kodaTestConnection: { emit(e: string, s: object): void } }).kodaTestConnection.emit('status', { state: s }), state);
    await says('reconnecting');
    expect(await told()).toEqual([]);
    await says('unreachable');
    expect(await told()).toEqual(['Koda lost its server']);
    await app.evaluate(({ app }) => void app.emit('activate'));
    await expect.poll(visible).toEqual([true]);
    await says('unreachable');
    expect(await told()).toHaveLength(1);
    // It was there all along.
    await app.evaluate(() => {
      const { kodaTestConnection: conn } = globalThis as unknown as { kodaTestConnection: { status: object; emit(e: string, s: object): void } };
      conn.emit('status', conn.status);
    });
    expect(await page.getByRole('textbox', { name: 'Prompt' }).inputValue()).toBe('half a thought');
    // Quitting still quits.
    const gone = new Promise((resolve) => app.process().once('exit', resolve));
    await app.evaluate(({ app }) => app.quit()).catch(() => {});
    await gone;
  });
});
