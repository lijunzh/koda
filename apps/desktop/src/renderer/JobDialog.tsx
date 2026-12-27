// The form for a new scheduled job, and to change one: what it is called and
// told to do, when, and where and with what it runs. The main process checks
// what is sent (`main/jobs.ts`); the server, the times.
import { type ReactNode, useEffect, useId, useState } from 'react';
import type { Job } from '../protocol/types.gen';
import { call, type JobForm } from './bridge';
import { ChevronDownIcon, CloseIcon, FolderIcon } from './Icons';
import { reason } from './jobs';
import { type Entry, MenuButton } from './Menu';
import { DAYS, MINUTES, newSchedule, type Repeat, REPEATS, type ScheduleForm, scheduleForm, scheduleOf } from './schedules';
import { type Mode, ModelMenu, ModeMenu } from './ThreadControls';
import { byFolder, folderName, type ThreadsState } from './threads';
import { useDialog } from './useDialog';

interface With {
  provider: string;
  model: string;
  effort: string | null;
  mode: Mode;
}

function Field({ label, children }: { label: string; children: (id: string) => ReactNode }) {
  const id = useId();
  return (
    <div className="field">
      <label htmlFor={id}>{label}</label>
      {children(id)}
    </div>
  );
}

function When({ form, onForm }: { form: ScheduleForm; onForm(form: ScheduleForm): void }) {
  const set = (change: Partial<ScheduleForm>) => onForm({ ...form, ...change });
  const daily = form.repeat === 'daily' || form.repeat === 'weekdays' || form.repeat === 'days';
  return (
    <>
      <div className="field-row">
        <select aria-label="Repeats" value={form.repeat} onChange={(e) => set({ repeat: e.target.value as Repeat })}>
          {REPEATS.map((r) => (
            <option key={r.value} value={r.value}>
              {r.label}
            </option>
          ))}
        </select>
        {daily && <input type="time" aria-label="Time" value={form.time} onChange={(e) => set({ time: e.target.value })} />}
        {form.repeat === 'hourly' && (
          <label className="meta">
            at minute{' '}
            <input
              type="number"
              aria-label="Minute"
              min={0}
              max={59}
              value={Number(form.time.split(':')[1])}
              onChange={(e) => set({ time: `00:${String(Math.min(59, Math.max(0, Number(e.target.value)))).padStart(2, '0')}` })}
            />
          </label>
        )}
        {form.repeat === 'minutes' && (
          <select aria-label="Minutes" value={form.minutes} onChange={(e) => set({ minutes: Number(e.target.value) })}>
            {MINUTES.map((n) => (
              <option key={n} value={n}>
                {n} minutes
              </option>
            ))}
          </select>
        )}
        {form.repeat === 'once' && <input type="datetime-local" aria-label="Day and time" value={form.at} onChange={(e) => set({ at: e.target.value })} />}
        {form.repeat === 'cron' && (
          <input type="text" className="mono" aria-label="Cron expression" value={form.cron} onChange={(e) => set({ cron: e.target.value })} />
        )}
      </div>
      {form.repeat === 'days' && (
        <div className="field-row" role="group" aria-label="Days">
          {DAYS.map((name, day) => {
            const on = form.days.includes(day);
            return (
              <button
                key={name}
                type="button"
                className="day"
                aria-pressed={on}
                onClick={() => set({ days: on ? form.days.filter((d) => d !== day) : [...form.days, day] })}
              >
                {name}
              </button>
            );
          })}
        </div>
      )}
    </>
  );
}

/** What of `now` isn't as it `was`; undefined when all is. */
function changed<T extends object>(now: T, was: T): Partial<T> | undefined {
  const keys = (Object.keys(now) as Array<keyof T>).filter((key) => now[key] !== was[key]);
  return keys.length ? (Object.fromEntries(keys.map((key) => [key, now[key]])) as Partial<T>) : undefined;
}

/**
 * What the form changed about `job`, if anything. Only that is sent: the rest
 * may have been changed elsewhere since the form opened, and a schedule comes
 * back from its fields in other words, which would start a finished job again.
 */
export function changes(job: Job, now: Required<Pick<JobForm, 'name' | 'prompt' | 'until' | 'schedule'>> & Pick<JobForm, 'runsWith'>): JobForm | null {
  const { schedule, runsWith, ...words } = now;
  const said = changed(words, { name: job.name, prompt: job.prompt, until: job.until ?? '' });
  const moved = JSON.stringify(schedule) !== JSON.stringify(scheduleOf(scheduleForm(job.schedule)));
  const was = { cwd: job.cwd, mode: job.mode, modelProvider: job.modelProvider, model: job.model, effort: job.effort ?? undefined };
  const works = runsWith && changed(runsWith, was);
  if (works && ('effort' in works || works.model)) Object.assign(works, { model: runsWith.model, effort: runsWith.effort });
  if (!said && !moved && !works) return null;
  return { id: job.id, ...said, ...(moved ? { schedule } : {}), ...(works ? { runsWith: works } : {}) };
}

interface Props {
  /** The job to change; without one, the form makes one. */
  job?: Job;
  threads: ThreadsState;
  onClose(): void;
  onSaved?(job: Job): void;
}

export function JobDialog({ job: current, threads, onClose, onSaved }: Props) {
  // As it was when the form opened: what changes elsewhere since isn't the form's.
  const [job] = useState(current);
  const dialog = useDialog(onClose);
  const folders = byFolder(threads).flatMap((group) => (group.folder ? [group.folder] : []));
  const [name, setName] = useState(job?.name ?? '');
  const [prompt, setPrompt] = useState(job?.prompt ?? '');
  const [until, setUntil] = useState(job?.until ?? '');
  const [when, setWhen] = useState(() => (job ? scheduleForm(job.schedule) : newSchedule()));
  const [folder, setFolder] = useState<string | null>(job?.cwd ?? folders[0] ?? null);
  const [works, setWorks] = useState<With | null>(
    job ? { provider: job.modelProvider, model: job.model, effort: job.effort ?? null, mode: job.mode === 'plan' ? 'plan' : 'auto' } : null,
  );
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // A new job starts from what a new thread would.
  useEffect(() => {
    if (job) return;
    let live = true;
    void call('state/read', {}).then(
      (state) =>
        live &&
        setWorks(
          (now) =>
            now ?? { provider: state.modelProvider, model: state.model, effort: state.effort ?? null, mode: state.mode === 'plan' ? 'plan' : 'auto' },
        ),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [job]);

  // What was wrong may be right now.
  useEffect(() => setError(null), [name, prompt, when, folder, works]);

  const own = !job?.threadId;
  const folderEntries: Entry[] = [
    ...folders.map((f): Entry => ({ type: 'item', id: f, label: folderName(f), detail: f, checked: f === folder, onPick: () => setFolder(f) })),
    ...(folders.length ? [{ type: 'separator' } as Entry] : []),
    { type: 'item', id: 'open', label: 'Open folder…', onPick: () => void window.koda.pickFolder().then((f) => f && setFolder(f)) },
  ];

  const save = async () => {
    const schedule = scheduleOf(when);
    if (!name.trim()) return setError('Give the job a name.');
    if (!prompt.trim()) return setError('Say what each run is to do.');
    if (typeof schedule === 'string') return setError(schedule);
    if (own && !folder) return setError('Choose a folder.');
    if (own && !works) return setError('Koda isn’t ready yet.');
    const words = { name: name.trim(), prompt: prompt.trim(), until: when.repeat === 'once' ? '' : until.trim() };
    const runsWith = own && works ? { cwd: folder!, mode: works.mode, modelProvider: works.provider, model: works.model, effort: works.effort ?? undefined } : undefined;
    const sent = job ? changes(job, { ...words, schedule, runsWith }) : { ...words, schedule, runsWith };
    if (!sent) return onClose();
    setSaving(true);
    setError(null);
    try {
      const saved = await window.koda.saveJob(sent);
      onClose();
      onSaved?.(saved);
    } catch (e) {
      setError(reason(e));
      setSaving(false);
    }
  };

  const label = job ? 'Edit job' : 'New job';
  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div ref={dialog} tabIndex={-1} className="job-dialog" role="dialog" aria-modal="true" aria-label={label} data-testid="job-dialog">
        <header>
          <h1>{label}</h1>
          <button className="icon-button" aria-label="Close" onClick={onClose}>
            <CloseIcon />
          </button>
        </header>
        <div className="job-form">
          <Field label="Name">
            {(id) => <input id={id} type="text" value={name} maxLength={100} placeholder="Check my pull requests" onChange={(e) => setName(e.target.value)} />}
          </Field>
          <Field label="Instructions">
            {(id) => (
              <textarea
                id={id}
                rows={5}
                value={prompt}
                maxLength={20_000}
                placeholder="What each run is to do, and what is worth telling you"
                onChange={(e) => setPrompt(e.target.value)}
              />
            )}
          </Field>
          <div className="field">
            <span className="field-label">When</span>
            <When form={when} onForm={setWhen} />
          </div>
          {when.repeat !== 'once' && (
            <Field label="Until (optional)">
              {(id) => <input id={id} type="text" value={until} maxLength={200} placeholder="the build passes" onChange={(e) => setUntil(e.target.value)} />}
            </Field>
          )}
          {own ? (
            <div className="field">
              <span className="field-label">Runs in a new thread each time</span>
              <div className="field-row">
                <MenuButton label="Folder" entries={folderEntries}>
                  <FolderIcon /> {folder ? folderName(folder) : 'Choose a folder'} <ChevronDownIcon />
                </MenuButton>
                {works && (
                  <>
                    <ModelMenu
                      provider={works.provider}
                      model={works.model}
                      effort={works.effort}
                      onModel={(model) => setWorks({ ...works, model, effort: null })}
                      onEffort={(effort) => setWorks({ ...works, effort })}
                      onOther={(provider, model) => setWorks({ ...works, provider, model, effort: null })}
                    />
                    <ModeMenu mode={works.mode} onMode={(mode) => setWorks({ ...works, mode })} />
                  </>
                )}
              </div>
            </div>
          ) : (
            <p className="meta">It runs in its thread, with that thread’s folder, mode and model.</p>
          )}
          {error && <p className="problem">{error}</p>}
        </div>
        <footer>
          <button onClick={onClose}>Cancel</button>
          <button className="primary" disabled={saving} onClick={() => void save()}>
            {job ? 'Save' : 'Create job'}
          </button>
        </footer>
      </div>
    </div>
  );
}
