// A job's schedule as its form has it: the common ones by name, with a time,
// and anything else as the cron expression it is.
import type { JobSchedule } from '../protocol/types.gen';

export type Repeat = 'daily' | 'weekdays' | 'days' | 'hourly' | 'minutes' | 'once' | 'cron';

export const REPEATS: ReadonlyArray<{ value: Repeat; label: string }> = [
  { value: 'daily', label: 'Every day' },
  { value: 'weekdays', label: 'On weekdays' },
  { value: 'days', label: 'On certain days' },
  { value: 'hourly', label: 'Every hour' },
  { value: 'minutes', label: 'Every few minutes' },
  { value: 'once', label: 'Once' },
  { value: 'cron', label: 'Custom (cron)' },
];

export const DAYS = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'] as const;

/** The steps that divide an hour: cron starts over at each, so "every 25 minutes" would be a lie. */
export const MINUTES: readonly number[] = [5, 10, 15, 20, 30];

export interface ScheduleForm {
  repeat: Repeat;
  /** `HH:MM`, for a day's time; its minutes alone, for every hour. */
  time: string;
  /** 0 for Sunday. */
  days: readonly number[];
  /** Every so many minutes. */
  minutes: number;
  /** `YYYY-MM-DDTHH:MM`, on this computer's clock. */
  at: string;
  cron: string;
}

const two = (n: number) => String(n).padStart(2, '0');

/** `at` as a date field has it. */
function dateField(at: Date): string {
  return `${at.getFullYear()}-${two(at.getMonth() + 1)}-${two(at.getDate())}T${two(at.getHours())}:${two(at.getMinutes())}`;
}

/** A new job's: every weekday at 9, and tomorrow at 9 for one that runs once. */
export function newSchedule(now: Date = new Date()): ScheduleForm {
  const tomorrow = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1, 9, 0);
  return { repeat: 'weekdays', time: '09:00', days: [1], minutes: 10, at: dateField(tomorrow), cron: '0 9 * * 1-5' };
}

/** `1-4`, `1,3` or `5` as days; null for more than that. */
function daysOf(field: string): number[] | null {
  const days = new Set<number>();
  for (const part of field.split(',')) {
    const range = /^([0-6])(?:-([0-6]))?$/.exec(part);
    if (!range) return null;
    const [from, to] = [Number(range[1]), Number(range[2] ?? range[1])];
    if (to < from) return null;
    for (let day = from; day <= to; day++) days.add(day);
  }
  return [...days].sort();
}

export function scheduleForm(schedule: JobSchedule, now?: Date): ScheduleForm {
  const start = newSchedule(now);
  if (schedule.type === 'once') return { ...start, repeat: 'once', at: dateField(new Date(schedule.runAt * 1000)) };
  const cron = schedule.expression;
  const form = { ...start, cron };
  const every = /^\*\/(\d+) \* \* \* \*$/.exec(cron);
  if (every && MINUTES.includes(Number(every[1]))) return { ...form, repeat: 'minutes', minutes: Number(every[1]) };
  const hourly = /^(\d+) \* \* \* \*$/.exec(cron);
  if (hourly) return { ...form, repeat: 'hourly', time: `00:${two(Number(hourly[1]))}` };
  const daily = /^(\d+) (\d+) \* \* (\S+)$/.exec(cron);
  if (!daily) return { ...form, repeat: 'cron' };
  const time = `${two(Number(daily[2]))}:${two(Number(daily[1]))}`;
  if (daily[3] === '*') return { ...form, repeat: 'daily', time };
  if (daily[3] === '1-5') return { ...form, repeat: 'weekdays', time };
  const days = daysOf(daily[3]);
  return days ? { ...form, repeat: 'days', time, days } : { ...form, repeat: 'cron' };
}

/** The form's schedule, or what is missing. The server checks the rest. */
export function scheduleOf(form: ScheduleForm): JobSchedule | string {
  const cron = (expression: string): JobSchedule => ({ type: 'cron', expression });
  const [hour, minute] = form.time.split(':').map(Number);
  const timed = Number.isInteger(hour) && Number.isInteger(minute);
  switch (form.repeat) {
    case 'once': {
      const at = new Date(form.at).getTime();
      return Number.isNaN(at) ? 'Choose the day and the time.' : { type: 'once', runAt: Math.floor(at / 1000) };
    }
    case 'cron':
      return form.cron.trim() ? cron(form.cron.trim()) : 'Enter a cron expression, such as 0 9 * * 1-5.';
    case 'minutes':
      return cron(`*/${form.minutes} * * * *`);
    case 'hourly':
      return timed ? cron(`${minute} * * * *`) : 'Choose the minute.';
    default: {
      if (!timed) return 'Choose the time.';
      if (form.repeat === 'days' && !form.days.length) return 'Choose at least one day.';
      const days = form.repeat === 'daily' ? '*' : form.repeat === 'weekdays' ? '1-5' : [...form.days].sort().join(',');
      return cron(`${minute} ${hour} * * ${days}`);
    }
  }
}
