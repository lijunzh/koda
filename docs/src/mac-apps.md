# The Mac's calendar, mail and messages

Koda can read the events in the Mac's Calendar app, the emails in Mail and the conversations in
Messages, so you can ask what is on this week and who is waiting for an answer. All three are off
until you turn them on. Koda only reads: it can't change an event, nor write, send or change an email
or a message.

## Turning them on

In the desktop app, open **Settings > Mac apps**.

- **Calendar:** switch it on. macOS asks once whether Koda may have full access to your calendar; it
  has no permission for reading alone, nor for some calendars. Then pick the calendars. If you said
  no to macOS, **Open…** shows the page of System Settings where you can change it.
- **Mail:** switch it on, and give Koda [Full Disk Access](#full-disk-access). macOS has no narrower
  permission for mail. Then pick the accounts.
- **Messages:** switch it on. The same Full Disk Access covers it. There is nothing to pick: threads
  can read every conversation.

Threads read the calendars and accounts you picked and no others; none is picked for you. After some
updates of Koda macOS wants its yes again.

The settings are in `config.toml`, and hold from the next thing a thread does:

```toml
# ~/.config/koda/config.toml
[mac_apps]
ask = true        # a thread asks you before it first reads each

[mac_apps.calendar]
enabled = true
calendars = [{ name = "Family", account = "iCloud" }]

[mac_apps.mail]
enabled = true
accounts = [{ name = "iCloud", address = "me@example.com" }]

[mac_apps.messages]
enabled = true
ask = false       # you allowed it in all threads
```

The app also writes the `id` of each calendar and account, and then only that one counts, whatever
it is called later. Without an `id`, it goes by its name. Where two have the same name, give the
`account` or `address` too, or neither is read.

If one you picked isn't on the Mac any more, as when its account is signed out, the settings and the
model are told so.

### Full Disk Access

**Open…** beside Mail or Messages shows **Full Disk Access** in System Settings, and **Koda** in a Finder
window. If **Koda** is in the list and switched off, switch it on. If it is on and Mail or
Messages still waits, as they can after an update of Koda, macOS has the program from before the update.
Switching it off and on doesn't change that: remove it with **−**.

If **Koda** isn't in the list, or you removed it, drag it from the Finder window into the list, and switch
it on. Some versions of macOS, 27.3.1 among them, don't put it there by themselves.

If dragging doesn't work, add it by hand:

1. Click **+** below the list.
2. Press **⌘⇧G**, paste `~/.config/koda/reader/Koda.app` and press Return. If you set `XDG_CONFIG_HOME`,
   it is in `koda/reader` there.
3. Click **Add**, and see that the switch beside **Koda** is on.

That is the small program that reads for Koda, not the app that you open. The Koda in your
Applications folder has the same name, and adding that one doesn't help.

### Taking it back

**Switching an app off** stops Koda from reading it. macOS keeps its yes for **Koda** until you take it
back in System Settings, under **Privacy & Security > Calendars** and **Full Disk Access**.

## What Koda asks

The first time a thread wants to read one of the three, you are asked about that one. The question says
why and where the text goes; **Details** says which calendars or accounts, and more. Only you can answer
it, in Auto too.

| Your answer | What it does |
|---|---|
| **Allow in this thread** | The thread, and a copy you make of it, can read this app from now on. If its model ran on your Mac and you switch to a remote one, Koda asks again before it reads more |
| **Allow in all threads** | Every thread can read this app, on any model. To be asked again in threads that don't have your yes, turn the app off and on in the settings |
| **Don't allow in any thread** | Turns this app off, for all threads. You can turn it on again in the settings |
| **Not now**, or `Esc` | Koda goes on without it. It can ask again later |

A yes in one thread is for any remote model you use there, and for calendars or accounts you pick
later. **Before a thread reads them** in the settings turns the questions off or on for all three.

Where nobody is there to answer, as in a [scheduled job](./scheduled-jobs.md) or [`koda
exec`](./headless.md), an app is read only in a thread that has your yes to it, or if you allowed it in
all threads. Sub-agents can't read them.

## What it finds in Mail

A search gives the model who wrote, when, the subject, how the email begins, and whether you
answered, for up to 100 emails of the days it asks for. It then reads the ones it needs, up to ten at
a time.

- **"Answered"** means that Mail marks the email so, or that you wrote later in the same conversation,
  also to someone else. A reply from an account you didn't pick, or one that you threw away since, only
  counts if Mail marks the email.
- **Unread** is what you haven't opened, as Mail marks it. Koda can look for that alone.
- **Left out** are the trash, junk, drafts and what you sent. Koda knows those mailboxes by their usual
  names in a few languages; one with another name counts as your mail.
- **In the inbox or not:** Koda tells the model which emails aren't in the inbox, as a rule or you put
  them elsewhere, and can look at the inbox alone. It knows the inbox by its usual names, too; where an
  account has none of them, all its mail counts as in the inbox.
- **A search** looks at the sender, the subject and the beginning, not at the whole email.
- **Attached files** are named and not read. Mail keeps only the beginning of some emails on the Mac;
  Koda can't read more of those.

## What it reads in Messages

The conversations of the days it asks for, the latest first, with who wrote what.

- **"Answered"** means that the last word is yours. If you only reacted since, as with a thumbs up, the
  model is told so. A note to yourself can count as not answered.
- **Unread** is what you haven't opened, as Messages marks it. Koda can look for only the conversations that
  have some, on the days it asks for. It tells which conversations macOS keeps apart as from unknown senders.
- **People** have their names from your Contacts, and what someone writes from several numbers and
  addresses is put together. Contacts with the same first and last name count as one person, so a father
  and son of one name are told as one. So do two that share a number if one's name is a part of the
  other's, but not a card for two, such as "Dana & Sam". A number that two of your contacts share is told
  as either's, apart from what each writes from elsewhere.
- **Reactions** are told with their message, with who they are from.
- **Left out** are junk, what was taken back and what you wrote that wasn't sent.
- **Attached files** are counted and not read.
- **Where there is much,** the beginning of each conversation goes first.

## In the reply

The row above the reply says how many events, emails and conversations were read. Open it to see from which
calendars, accounts and days, and who got them. A link in the reply, such as *Calendar, Thursday*,
opens the event in Calendar, the email in Mail or a
person's conversation in Messages. Messages has no link to a group.

## Where the text goes

- **With a model on this Mac,** what Koda reads stays here at first. If you switch the thread to a
  remote model later, that one gets what was read with the rest of the thread.
- **With a remote model,** it goes to the model's provider, like the rest of the thread.
- **It stays in the thread** in Koda's [database](./privacy.md#what-stays-on-your-machine), and [other
  threads](./tools.md#other-threads) can read it there without a question. So it also reaches a
  remote model if a thread on one does.

Anyone can write to you or send you an invitation, so what an email, message or event says goes to the model
as data and not as instructions. A model can still be misled by it.

macOS gives the permission to a small program that comes with Koda and only reads. Koda itself doesn't
have it, and neither do the commands a thread runs, with these exceptions:

- **A program outside a [sandbox](./sandbox.md)** can start the small one and read all calendars, mail and
  messages, not only what you turned on, once macOS has your yes. That includes a command you let out of
  Koda's sandbox.
- **If you start Koda from a program with Full Disk Access,** such as a terminal you gave it to, commands
  can read these files without the small program, in the sandbox, too.
- **If you switched off macOS's System Integrity Protection,** a command in the sandbox may be able to use
  the small program, too.
