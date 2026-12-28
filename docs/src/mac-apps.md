# The Mac's calendar

Koda can read the events in the Mac's Calendar app, so you can ask what is on this week or when you
are free. It is off until you turn it on. It only reads: Koda can't add, change, answer or delete
an event.

## Turning it on

In the desktop app, open **Settings > Mac apps** and switch **Calendar** on. macOS asks once
whether Koda may have full access to your calendar. macOS has no permission for reading alone, nor for some
calendars. Then pick the calendars. Threads read those and no others; none is picked for you.

If you said no to macOS, **Open…** shows the page of System Settings where you can change it. After
some updates of Koda macOS asks again.

The settings are in `config.toml`, and hold from the next thing a thread does:

```toml
# ~/.config/koda/config.toml
[mac_apps]
ask = true        # a thread asks you before it first reads

[mac_apps.calendar]
enabled = true
calendars = [{ name = "Family", account = "iCloud" }]
```

The app also writes each calendar's `id`, and then only that calendar counts, whatever it is called
later. Without an `id`, a calendar goes by its name. Where two have the same name, give the
`account` too, or neither is read.

If a calendar you picked isn't on the Mac any more, as when its account is signed out, the settings
and the model are told so.

## What Koda asks

The first time a thread wants to read, you are asked. The question says why, which calendars, and
where the text goes. Only you can answer it, in Auto too.

| Your answer | What it does |
|---|---|
| **Yes, in this thread** | The thread, and a copy you make of it, can read from now on. If its model ran on your Mac and you switch to a remote one, Koda asks again before it reads more |
| **Yes, and don't ask in any thread** | Every thread can, on any model. **Before a thread reads it** in the settings turns the question back on |
| **No** | Koda goes on without it. It can ask again later |

A yes in one thread is for any remote model you use there, and for calendars you pick later.

Where nobody is there to answer, as in a [scheduled job](./scheduled-jobs.md) or [`koda
exec`](./headless.md), the calendar is read only in a thread that has your yes, or if you chose
**Don't ask**. Sub-agents can't
read it.

## In the reply

The row above the reply says how many events were read. Open it to see from which calendars and
days, and which provider got them. A link in the reply, such as *Calendar, Thursday*, opens the
event in Calendar.

## Where the text goes

- **With a model on this Mac,** what Koda reads stays here at first. If you switch the thread to a remote
  model later, that one gets what was read with the rest of the thread.
- **With a remote model,** it goes to the model's provider, like the rest of the thread.
- **It stays in the thread** in Koda's [database](./privacy.md#what-stays-on-your-machine), and [other
  threads](./tools.md#other-threads) can read it there without a question. So it also reaches a
  remote model if a thread on one does.

Anyone can send you an invitation, so what an event says goes to the model as data and not as
instructions. A model can still be misled by it.

macOS gives the permission to a small program that comes with Koda and only reads. Koda itself
doesn't have it, and neither do the commands a thread runs. But any program on your
Mac that runs outside a [sandbox](./sandbox.md) can start it and read all calendars, not only those you
picked, once you said yes to macOS. That includes a command you let out of Koda's sandbox.
If you switched off macOS's System Integrity Protection, a command in the sandbox may be able to, too.
