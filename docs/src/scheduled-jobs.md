# Scheduled jobs

Ask Koda in any thread to do something later, at a time or again and again:

```text
Every weekday at 9, check my open pull requests and tell me what needs me.
Remind me on Friday at 3 to renew the certificate.
Check the release build every 10 minutes until it passes.
```

Koda makes a **scheduled job** of it and shows when it runs, when next, and where. In the
desktop app that is a card, and **Undo** on it takes the job back. Changing and removing
one goes the same way: "make it 8:30 and skip Fridays", "stop checking the build".

## Where a job runs

| | Good for |
|---|---|
| **A new thread each time** | A standing job: a morning check, a weekly update |
| **Back in this thread** | A follow-up, a reminder, a wait: the run knows what was said |

A job works in the folder and with the model of the thread it was made in, always in
[Auto](./approval.md): nobody is there to go on from a plan. One made in a thread with a
[worktree of its own](./threads.md) works in the repository's own folder. A run that comes
back to a thread waits until that thread is at rest, and uses the thread's mode and model
as they are then. In a thread in Plan, it only looks.

**The [background server](./background-server.md) runs the jobs,** so no window has to
be open. While a job is active, the server doesn't stop for being idle. `koda exec`,
`koda --no-daemon` and `koda --oss` have servers of their own: Koda can't schedule there.

- **The computer has to be awake.** A run missed while it slept, or while no server ran,
  is made up for once, within a week.
- **After a restart** nothing runs until Koda is opened, unless the server
  [starts at login](./background-server.md#always-on).
- **A run is skipped** while the job's last one still works. One that only waits for you
  doesn't hold up the next. At most three runs work at once; the others wait.
- **Times are the computer's own.** "Every day at 9" is 9 where you are, also after you
  travel. A time that the clocks skip in spring runs an hour later that day; one that comes
  twice in autumn runs once.

## What a run may do

A run works as you do in a thread, but **nobody has to be there**:

- **Koda doesn't ask for a job you asked for.** On a Claude model over Anthropic's API, the
  [second model](./approval.md) checks that your words do ask for it. Koda asks first when
  they don't, when a run wants to make or change a job, whenever there is no second model,
  and in a thread in Plan, since the job runs in Auto.
- **In Auto,** what you said when you asked for the job counts each time it
  runs. "Push the fix" allows a push, and what Koda wrote into the job's instructions allows
  nothing.
- **A command that would ask is left out,** and the run goes on without it. You can still
  allow it for a day, in the run's thread. A question, a new website and an MCP server's
  question do wait for you, for up to a day.
- **A run says whether there is something to look at.** A check that found nothing keeps
  quiet.

Every run uses tokens. A job every minute is 1,440 runs a day.

## In the desktop app

**Scheduled**, in the sidebar, lists the jobs, with one that needs you or has something
new marked. **New job** makes one without asking Koda. A job's page has:

- **Its runs:** what each found, and **Open** for its thread. A job that comes back to a
  thread has that thread instead.
- **What it was told,** and what you said when you asked for it.
- **Run now, Edit and Active.** Turned off, a job runs only with **Run now**.

The runs' threads aren't in the sidebar's list of threads: **Scheduled runs**, below them,
has one row for each job. Removing a job archives its runs' threads.

The app notifies you when a run needs you, has something to tell or fails. It has to be
running for that, but [its window can be closed](./desktop-app.md#your-first-thread);
after an update it asks to be restarted. Its offer to **start at login** makes the
background server start then, so jobs run after a restart.

## In the terminal

Ask in words, as in the app. `/schedule` lists the jobs, when each runs next and what came of
its last run:

| Command | What it does |
|---|---|
| `/schedule run <name>` | Run it now |
| `/schedule pause <name>` | Stop its runs until you resume it |
| `/schedule resume <name>` | Let it run again |
| `/schedule remove <name>` | Remove it, for good |

The beginning of a name will do where only one job begins so; to remove one, type the whole
name. `/resume <id>`, as the list gives it, opens a run's thread.
