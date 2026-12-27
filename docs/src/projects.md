# Projects

A project keeps threads that belong together, with a folder they start in and
instructions they all get. Projects are in the [desktop app](./desktop-app.md).

**To make one,** press **+** beside **Projects** in the sidebar. It has:

- **A name, an icon and a color.**
- **Instructions:** what the project is for, and how to work. Koda gives them to every
  thread of the project, after your own instructions and beside the `AGENTS.md` of
  [the folder](./memory.md) the thread works in. Several projects can use one folder and
  still tell their threads different things.
- **A main folder,** where its threads start.

## The project's page

Click a project to open its page. The box at the top starts a thread in the project.
Under it are the project's threads:

| Group | What is in it |
|---|---|
| **Needs you** | Threads with a question, an approval or a plan for you, and those that stopped on an error |
| **Working** | Threads at work now |
| **Idle** | The others; a blue dot marks what came since you last looked |
| **Archived** | Threads you put away |

Each has a line under its name: the question it asks, the step of its plan it is at, or
how it ended. Koda takes the line from what the model wrote, so a question it only asked in
passing can be under **Idle**.

A thread opens beside the page, and goes with it when you click another project; what it is
doing goes on. What you typed on a project's page is still there when you come back. In the
sidebar, a number on a project says how many of its latest 100 threads need you.

## Moving threads

A thread's **…** menu has **Move to project**, and **No project** to take it out again. The
thread stays in its folder. A fork is in its source's project.

A [scheduled job](./scheduled-jobs.md) that you make in a thread of a project gives its runs
the project's instructions, until you delete that thread. The runs are on the job's page,
not on the project's.

## Messages between threads

Ask Koda to pass something on, and it writes to another thread or starts one: "pass this on
to the weather app", "have the tests written in a thread of their own". You can name a
project or a thread; without one, a new thread starts in the same project.

What goes is a short text that Koda writes, the message in which you asked for it, the
paths of files with the details, and the names of your thread and its project. The rest of
the conversation stays, and so does everything you allowed in it.

- **To another project, Koda asks you every time,** in Auto too. The question shows all that
  goes, where, and which model reads it there. You can change the text and take your own
  words out before you send it.
- **Within a project** a message goes at once when you asked for it, on a Claude model over
  Anthropic's API: the [second model](./approval.md) checks that your words do ask for it.
  Koda asks you when they don't, whenever there is no second model, when a thread in Plan
  writes to one in Auto, and when the sender could read [private folders](./private-folders.md)
  that are closed to the other. Threads without a project count as one here.
- **A text with `[confidential]` in it isn't sent.** Put that beside something that mustn't
  leave its thread.

A new thread starts in the project's main folder, or in the same folder when it stays in the
project. It has the model of the thread that started it and never a wider
[mode](./approval.md). A thread that is busy reads its message once it is idle, also after a
restart. If you archived it meanwhile, moved it to another project, or switched it to Auto or
to another provider's model, the message isn't delivered, and the thread that sent it says so.

The other thread sees whose words are whose. Your own words there count for what they plainly
ask; what Koda wrote permits nothing, and what needs your yes is asked as usual. A message
can be answered, but the thread that got it can't write to a third one until you write in it.

This needs the [background server](./background-server.md), which the desktop app and the
terminal use unless you turned it off.

## What other threads can read

Koda can [search and read your other threads](./tools.md#other-threads). A project's
threads are kept out of that: only the threads of the same project can read them. Threads
without a project can be read from every thread, and can't read a project's.

A thread that could read a [private folder](./private-folders.md) is read only by threads
that can read it too, whatever their projects.

What its threads may read of your [private folders](./private-folders.md) is in its settings, too.

To open a project to all other threads, turn on **Let other projects read this one** in its
settings. Only you can; the model can't. Turned off again, it is closed at once, but what a
thread has read stays in that thread.

## Changing and removing a project

The **Settings** tab on its page changes everything above, and the project's **…** menu
renames it.

- **To reorder projects,** drag one to its new place. With the keys, click a project first:
  ⇧↑ and ⇧↓ move it, and ↑ and ↓ go to another, which Enter opens.
- **New instructions** reach new threads at once, and one that is open when it is next
  opened.
- **Deleting a project** keeps its threads, listed by their folders again, and its files.
