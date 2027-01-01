# Changelog

All notable changes to Koda are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/).

## [Unreleased]

### Fixed

- **Koda stops a command that is filling the disk,** and says why. A command that wrote without end, such as a `grep` whose output file is also one of the files it searches, went on until its time was up or the disk was full. Now it is stopped with all it started, in the background too, once less than 10 GB is free, or half of what was free if that is less. Other commands go on. See [A command that fills the disk](https://lijunzh.github.io/koda/tools.html#a-command-that-fills-the-disk).
- **Removing the last MCP server keeps the comment above a bare `[mcp_servers]` header** in `config.toml`. It went with the section, which the removal left empty. Only a comment directly above the header goes with it. Thanks to [jay23606](https://github.com/jay23606).
- **Koda says in words why it didn't compact,** in the terminal and the desktop app, as in "Not compacting: there is too little to summarize yet." It showed a code such as `too_short`. Thanks to [kr1shhna](https://github.com/kr1shhna).
- **The desktop app says why it couldn't delete or rename a thread,** as it does for Archive, for example while another Koda is writing it. Nothing happened, and a refused name just went back to the old one. What such a message said goes when you do something else to a thread. Thanks to [dinhkarate](https://github.com/dinhkarate).
- **Removing an entry of `config.toml` keeps the comment above it however it is written:** inline, with dotted keys, or with a dot in its quoted name, and also the one above a section inside it, such as `[mcp_servers.notes.env]`. Thanks to [dinhkarate](https://github.com/dinhkarate).
- **The terminal no longer says to open "Implement this plan?" again** when Koda starts a turn by itself and the question closes. Nothing opens it again, so the message says how to leave Plan mode. Thanks to [dinhkarate](https://github.com/dinhkarate).

## [0.10.8] - 2026-12-31

### Added

- **You can dictate a prompt in the desktop app.** Click the microphone in the prompt box or press ⌘D, and the words appear as you speak, in English. Koda turns speech into text on your Mac and keeps no recording. The first time, it asks before it downloads a model of 1.1 GB. It usually writes the names of your project and its files as they are spelled, but check them before you send. The model is told that a prompt was dictated, so that it can take a word that sounds like another for the one that fits; it can still guess wrong, and doesn't always say so. It needs an Apple Silicon Mac with macOS 13.3 or later, and `koda-dictation`, a program that now comes with Koda from Homebrew, in the release archive and inside the app. See [Dictating a prompt](https://lijunzh.github.io/koda/desktop-conversation.html#dictating-a-prompt).

### Changed

- **Git that Koda runs for itself stays on this machine and out of submodules:** the thread's summary of the repository, `/diff`, `/review`, the diff to the remote and worktrees. In a partial clone, a diff or a new worktree that needs what isn't downloaded yet fails instead of fetching it: the thread's summary leaves it out, and `/diff` says so. A submodule shows only when its commit changed, not its uncommitted edits. A worktree with a submodule checked out, or a submodule's repository left in it by `git submodule deinit`, is kept when its thread is archived, as git keeps it (with other work there, discarding it deletes the submodule's repository too, which the refusal says), and a helper's is kept, unsaved, for you to look at. Folders in `PATH` and Koda's other settings for git that aren't absolute are left out, and `LD_LIBRARY_PATH` isn't passed on.
- **A thread knows what its project is called,** so you can speak of the project by its name. The model was told it only in projects with instructions.

### Fixed

- **Replies that explain tool call tags keep their full text.** Koda could hide everything between `<tool_call>` and `</tool_call>` when a slash or a period followed the opening tag. Thanks to [SuNeK9](https://github.com/SuNeK9).
- **`/resume` in the terminal takes a thread's name too,** as in `/resume budget`, and says so when no thread matches or when several have that name. With anything but an ID it did nothing. Thanks to [jay23606](https://github.com/jay23606).
- **Removing the first section or setting of `config.toml` keeps the comment above it,** as with `koda mcp remove`. Only a comment directly above what is removed goes with it. Thanks to [jay23606](https://github.com/jay23606).
- **`koda --oss` says so when `llama-server` stops while it starts,** as with a broken model file or too little memory, and shows the end of its log. It went on saying that the model was still loading. Thanks to [dinhkarate](https://github.com/dinhkarate).
- **Koda names the folder it can't open.** `koda -C` with a folder that doesn't exist said only "No such file or directory", and in a folder that was deleted, such as an old worktree, Koda crashed. Thanks to [dinhkarate](https://github.com/dinhkarate).
- **The terminal shows a running command's output in its colours,** and only the last state of a progress line. It showed codes such as `[32m`, and `10%50%100%`, until the command ended. Thanks to [dinhkarate](https://github.com/dinhkarate).
- **A large photo from a phone reaches the model upright.** Koda scaled it down without the note that says how to turn it, so the model saw it on its side and read text in it badly. Thanks to [dinhkarate](https://github.com/dinhkarate).
- **Llama 4 and Fireworks' Llama 3 models get a context window of 128,000 tokens,** as does any new Llama from a provider with an API key. Koda took them for models with 4,096 tokens, less than its own prompt, and compacted at every turn. Thanks to [dinhkarate](https://github.com/dinhkarate).
- **`/mcp` says why a server failed,** such as "No such file or directory" for a command that doesn't exist. The model and the error for a `required` server say it too. They said only that the server's process couldn't be started. Thanks to [dinhkarate](https://github.com/dinhkarate).
- **Settings and the manual say to remove an old Koda from the Full Disk Access list first.** After an update that changes the program that reads Mail and Messages, Koda stays in the list and switched on, but macOS means the old program and refuses the new one. Switching it off and on doesn't help. See [Full Disk Access](https://lijunzh.github.io/koda/mac-apps.html#full-disk-access).

### For programs that speak to `koda serve`

- `dictation/*` turns speech into text on the shared server: the sound goes in as it is recorded, and `dictation/updated` has the words so far.
- A prompt's text can say `dictated: true` when some of it was dictated. The model is told so with that message, and so is the one that reviews risky commands.
- `thread/archive`'s refusal data says `submodule: true` when discarding would also delete a submodule's repository.

## [0.10.7] - 2026-12-28

### Added

- **Koda can look for unread emails and messages.** Ask for unread ones, and it finds what you haven't opened on the days you name, by the marks of Mail and Messages. A thread couldn't tell an unread message from a read one.
- **Open… beside Mail and Messages also shows Koda in a Finder window,** to drag into macOS's Full Disk Access list. Newer versions of macOS don't list it by themselves.
- **Koda sees who reacted to a message, and with what.** It told a thread only of your own reactions.

### Changed

- **Koda asks about one of the Mac's apps at a time, with answers that are easier to tell apart:** **Allow in this thread**, **Allow in all threads** and **Don't allow in any thread**, which turns the app off. **Not now** is a no for this time. A question about your messages no longer covers your calendar and mail, and what most people don't need to read is behind **Details**.

### Fixed

- **The manual says how to give Koda Full Disk Access where macOS doesn't list it,** as on macOS 27.3.1, and so does the model when it can't read Mail or Messages. Koda has to be added to the list by hand there. See [Full Disk Access](https://lijunzh.github.io/koda/mac-apps.html#full-disk-access).
- **Koda has the app's icon in System Settings,** without a gray plate around it, for the program that reads Calendar, Mail and Messages. macOS takes the changed program for a new one: after this update, open **Settings > Mac apps** and allow Calendar again, and for Mail and Messages take Koda out of the Full Disk Access list and add it again.

### For programs that speak to `koda serve`

- A request to read the Mac's apps is about one: `macApps` has `app` and `names` in place of `apps`. It can be answered with `declineAlways`. In `macApps/read`, each app has its own `ask` (`mac_apps.<app>.ask` in the config), and `reader` says where the program is that reads them. `macAppReading` has `unread`.

## [0.10.6] - 2026-12-28

### Added

- **Koda can read the Mac's Messages.** Under **Settings > Mac apps**, with the same Full Disk Access as Mail and in the same question. Koda sees who wrote what and which conversations wait for your answer. It can't write or send a message.
- **Koda can read the Mac's Mail.** Under **Settings > Mac apps** you turn it on and pick the accounts; macOS wants Full Disk Access for it. Koda finds emails by day, sender and subject, says which you haven't answered, and reads the ones it needs. One question in each thread covers the calendar and the mail. Koda can't write, send or change an email. See [The Mac's calendar, mail and messages](https://lijunzh.github.io/koda/mac-apps.html#what-it-finds-in-mail).
- **Koda can read the Mac's calendar.** Turn it on in the desktop app under **Settings > Mac apps** and pick the calendars. A thread asks once before it first reads, and says which provider gets the text; only you can answer. A reply links each event to Calendar. Koda can't add or change events. See [The Mac's calendar, mail and messages](https://lijunzh.github.io/koda/mac-apps.html).

### Fixed

- **`koda exec -o FILE` exits with 1 when it can't write the file,** and with `--json` the last line says `"success":false` with the reason. It exited with 0, so a script went on without the file. Thanks to [FUTURITY-TECHNOLOGY-DIGITAL](https://github.com/FUTURITY-TECHNOLOGY-DIGITAL).
- **`WebFetch` asks the site again after an HTTP error,** such as a 503 or a 404. Koda kept the error for 15 minutes, in every thread, so trying again got the old answer. Thanks to [arthurMPBBY](https://github.com/arthurMPBBY).
- **Koda starts when its config folder's path has a `%` or a `?`,** as in `/tmp/c%20d`. The path was read as part of a URL, so the database couldn't be opened. Thanks to [fournarin](https://github.com/fournarin).
- **The terminal's `@` list goes on into a folder with a space in its name,** and Tab does too. It showed nothing after the folder was picked. Thanks to [jay23606](https://github.com/jay23606).

### Changed

- **Building Koda needs Rust 1.101.0** (`rust-version`), up from 1.100.1.

### For programs that speak to `koda serve`

- New are `macApps/read` and `macApps/access/request`, and `mac_apps` in `config/batchWrite`. `item/toolCall/requestApproval` has `macApps` for a request to read them, and can be answered with `acceptAlways`. A `toolCall` item has `macAppReading`, with how much was read.

## [0.10.5] - 2026-12-28

### Added

- **Contents and find in long notes.** In the desktop app's Files, marks at a Markdown page's left edge show where you are and open into the list of its headings. **⌘F** finds words in the page, its source or any other text file.
- **Highlights, comments and line breaks in notes.** For a note in an Obsidian vault, the desktop app marks `==words==`, leaves out `%%comments%%` and ends a line where the file does, unless the vault has **Strict line breaks** on. `<br>` breaks the line in any Markdown file.

### Changed

- **A private folder closes the folder, not everything that knows of it,** as in Codex. With one on the list:
  - git is open in its repository, whose history has old versions of what is in the folder. It can't change the private files, and on Linux it can only read: no commit or fetch;
  - threads can search and read your other threads again, as far as their projects allow, also those that could read the folder;
  - a command that you let out of the sandbox can use Docker, `gpg` and other programs' sockets, and Docker can read the folder for it;
  - the prompts you typed and other worktrees are open again.

  What is in the folder is as closed as before, also to a command you approve, and so are Koda's saved keys and its settings. On macOS a command that knows a private file's name can learn its size, dates and permissions, which git needs. If you count on what is open now, list it too, such as the repository's `.git`. The manual says [what a private folder doesn't protect](https://lijunzh.github.io/koda/private-folders.html#what-it-doesnt-protect).

### Fixed

- **`Grep`, `Glob` and `List` leave out the files in Koda's own folder that `Read` refuses.** An agent has these tools if it names them and has no `Bash`, a thread with `shell_search = false`.
- **A linked `AGENTS.md` is read where it leads to instructions,** such as a file that several projects share or `~/.claude/CLAUDE.md`. One that leads into a program's own data is left out.
- **`koda-logs --since` no longer panics on a unit such as `µ`.** It reports the invalid duration and shows the accepted formats. Thanks to [33GRIM33](https://github.com/33GRIM33).
- **Terminal message previews now show `…` only when shortened.** A short message in Chinese could end with `…` even when the preview showed every character. Thanks to [33GRIM33](https://github.com/33GRIM33).
- **An edit keeps a file's Windows line endings,** also where it puts several lines in place of one. The new lines ended in `\n`, so the file had both kinds. Thanks to [dinhkarate](https://github.com/dinhkarate) and [33GRIM33](https://github.com/33GRIM33).
- **`koda exec` refuses a prompt given before it,** as in `koda "fix it" exec "other"`, and so do `exec resume` and `exec fork`. The first prompt was dropped without a word. Thanks to [jay23606](https://github.com/jay23606).
- **A file that changes on disk no longer ends up selected as a whole.** With text selected in the desktop app's Files, it did, and the next key would have replaced all of it.
- **Find in the conversation finds words that are partly bold, a link or code,** and with two threads side by side each keeps its own marks.
- **A picture moved to another folder while its note is open shows again,** and a note that names a missing file no longer asks Koda's server for every folder of the vault again and again.
- **More ways of writing a destructive command are seen as destructive in Auto:** a script piped into a shell named by its path, or into one with `-s` and arguments after it, as in `curl … | /bin/bash -s -- --yes`; a variable set before the command inside `if`, `while` or `for`, as in `then FOO=1 rm -rf build`; `time` before a group in brackets; and a write to a device spelled `>|` or with its name in quotes. They ran without the second model's check.
- **An empty `NO_PROXY` counts as not set,** so the hosts in `no_proxy` are still reached without the proxy. Thanks to [jay23606](https://github.com/jay23606).
- **All tools of an MCP server that lists them in pages are there.** Koda read only the first page. Thanks to [dinhkarate](https://github.com/dinhkarate).
- **A file with a space in its name, picked from the terminal's `@` list or completed with Tab, is attached.** Its path goes into the message in quotes, as in `@"my notes.md"`. Only the part before the space was looked for. Thanks to [arthurMPBBY](https://github.com/arthurMPBBY).

### For programs that speak to `koda serve`

- `ThreadMessageRequest` in `item/toolCall/requestApproval` no longer has `fromOpenFolders`.

## [0.10.4] - 2026-12-27

### Added

- **Private folders in the desktop app's settings.** **Settings > Private folders** lists what is closed to every thread, and a project's settings what its own threads may read of it.
- **A thread can ask you to open one closed file or folder.** With [private folders](https://lijunzh.github.io/koda/private-folders.html#opening-one-thing-to-one-thread), the model names what it needs and why, and you open it once, open it for that thread, or keep it closed. Only you can answer, in Auto too. It is read-only.
- **Pictures and files in notes.** The desktop app draws a picture from the thread's folder where a Markdown file has it, larger on a click, and shows one picked in the file tree. A PDF, a Word, Excel or PowerPoint file, or a video is a card that opens it in its own app. A picture on the web isn't loaded; it is a link.

### Security

- **Did you use Koda 0.10.2 or older on a Mac?** A command in the sandbox could copy Koda's own folder there, with saved API keys, MCP sign-ins and your threads. 0.10.3 closed that, and its notes didn't say so. No use of it is known. To be safe, renew the API keys you saved with `/key` or in **Settings > API keys**, and sign in to your MCP servers again.

### Fixed

- **Deleting a thread erases its text from Koda's database,** with what threads deleted before left there. It no longer came up anywhere, but parts of it stayed in the files until something else was written over them. Scraps can stay in a database of more than 128 MB, or with little free disk space. What a scheduled job's run found is kept, as is what you typed, for `↑`; the log keeps its lines for up to ten days, as before.
- **The desktop app says when a message to another thread may quote a private folder** that is closed to that thread, as the terminal does.

### For programs that speak to `koda serve`

- `item/toolCall/requestApproval` has `folderAccess` for a request to open something private, and `config/batchWrite` takes `folder_access`, whole.

## [0.10.3] - 2026-12-27

### Added

- **Private folders.** List a folder under `[folder_access]` in `config.toml`, and no thread can read or change what is in it: not with a file tool, a command in the sandbox or out of it, git, a sub-agent or a scheduled job. A project can open it for its own threads (`folderAccess` in `project/create` and `project/update`; the app has no switch for it yet), and other threads then can't read those. MCP servers aren't held to it. See [Private folders](https://lijunzh.github.io/koda/private-folders.html).
- **Read Markdown files as pages in the desktop app.** Files opens one rendered, and **Source** shows it as it is written. Obsidian's links between notes work, with Back and Forward, and so do its callouts and properties. See [Reading notes](https://lijunzh.github.io/koda/desktop-conversation.html#reading-notes).

### Fixed

- **A command in the sandbox on macOS can't copy Koda's own folder,** with saved API keys, MCP sign-ins and your threads. By copying a folder above it as a whole, it got around the rule that closes it.
- **Memories from past threads, which are off by default, leave out projects that you didn't open to the others.** Their threads were summarized with the rest.
- **A file with a space in its path opens from a reply in the desktop app.** Koda named it, and a click did nothing. A link to a heading of a file opens there.
- **Files keeps what you type while another file is opening.** With a slow disk it was dropped, or saved without looking whether the file had changed.

## [0.10.2] - 2026-12-27

### Added

- **Projects in the desktop app.** A project keeps threads that belong together, with a folder they start in and instructions they all get. Its page starts threads and lists them by what they need: those that wait for you first, each with a line on what it asks, does or did. A number in the sidebar says how many wait. See [Projects](https://lijunzh.github.io/koda/projects.html).

- **A project's threads are read only from inside it.** Koda can search and read your other threads; those in a project are now left out of that for threads in another project or in none. **Let other projects read this one** in the project's settings opens it.

- **Pass something on to another thread or project.** Ask for it ("pass this on to the weather app"), and Koda starts a thread there, or writes to one you name, with a short text, your own words and the paths of files with the details. To another project it asks every time, in Auto too, and shows all that goes; you can change the text first. See [Messages between threads](https://lijunzh.github.io/koda/projects.html#messages-between-threads).

- **For programs that speak to `koda serve`:** the `project/*` methods, `thread/metadata/update` to move a thread between projects, `projectId` on `thread/start` and `thread/list`, and `thread/summary/updated`, a thread in one line.

### Fixed

- **A scheduled job keeps all you said when you asked for it,** also what you wrote after a quote (`>`) in the same prompt. A limit there, such as "only look", was lost.
- **An approval too long for the terminal says that there is more,** and `c` shows all of it. A scheduled job's instructions were cut off at the bottom, with the keys.
- **Gemini: a reply that was cut off is tried again.** Half an answer counted as the whole one when the connection closed early or the stream had an error in it.
- **The model no longer says that you see a card when it schedules something in the terminal.** Only the desktop app shows one. The terminal shows the schedule and the next run in the tool's own lines.
- **OpenAI's regional addresses, such as `eu.api.openai.com`, and Azure's `*.openai.azure.com` get the reply limit as `max_completion_tokens`.** Reasoning models there refuse the older `max_tokens`, so `/compact` could fail. Thanks to [FUTURITY-TECHNOLOGY-DIGITAL](https://github.com/FUTURITY-TECHNOLOGY-DIGITAL).
- **`koda exec … | head` ends quietly,** and stops the turn and its commands, once `head` has read enough. It ended in a crash message. The exit code is 141, or 0 when the whole reply was read. `koda-logs | head` ends quietly too.
- **A `koda exec --worktree` run that is refused leaves no worktree behind,** and neither does `koda --worktree`.
- **The desktop app keeps file edits that aren't saved over a restart.** With **Auto save** off, quitting dropped them without a question. They are back when you open Files, and a file that changed meanwhile still asks.
- **The desktop app gives back a first prompt that couldn't start,** with what was attached. The box was empty.
- **An approval answered in another window no longer comes back in the desktop app** as a card that does nothing and takes Esc.
- **The desktop app tries again while Koda opens a thread by itself,** as the terminal does. The pane kept the error until you left it and came back.
- **Archiving another thread no longer moves the focus in a split view.**
- **The Browser pane asks "Leave site?"** where a page wants to be asked. The address bar and Back did nothing.
- **The desktop app says when a model, an effort or "Approve for me" picked for new threads couldn't be saved.**
- **A comment on a very long passage keeps its line numbers** over a restart of the app when the file changes above it.
- **Koda no longer says "inside the sandbox" where it has none.** In the desktop app, Terminal asks before it opens a shell there.
- **Commands can always write to `/dev/null`,** also where a protected file such as `~/.gitconfig` is a link to it.
- **`koda exec fork <id> --worktree` starts no background server.** One stayed for ten minutes.
- **`koda exec` refuses a `/goal` with `--image` or `--output-schema`.** The image was dropped without a word, and the schema failed the run at its end.
- **The start of an archived thread's ID names `koda unarchive`,** and one that isn't found says that only this folder's threads were searched.
- **Gemini: a limit per minute is waited out,** for as long as Google says. It ended the turn, as only a limit per day should.
- **A new API key is used by the threads that are open,** from their next turn. They went on failing with the old one until they were opened again.
- **A thread that Koda closed by itself opens again,** as after an archive it had to refuse. Every window was told that it isn't open.
- **Deleting a thread closes its sub-agents' threads,** also one that was opened by its ID. It stayed open with nothing behind it.
- **A goal can be paused while Koda waits to update.** The pause was refused without a word, and the goal went on after the update.
- **A thread that begins with only a picture gets a name** from the first words after it, or from the file it begins with.
- **A thread opened during an MCP sign-in connects** once the sign-in succeeds.
- **For programs that speak to `koda serve`:** `command/exec` answers with the output there was when something the command started keeps running, and a command without a `processId` stops with its connection.
- **DeepSeek's default model is `deepseek-flash`,** since `deepseek-chat` was to be discontinued, and its current models have their window of 1M tokens on DeepSeek's own API.
- **`/model` and `/provider` say when the choice couldn't be saved** for new threads.
- **`/focus`, and an answer for good to a website or a repository's commands, say when they couldn't be saved** and why, as where `config.toml` is a link into a folder nobody may write. What was allowed is allowed in that thread.
- **Koda says when `model` in `config.toml` is ignored** for want of a `model_provider`, and when `model_provider` there isn't one it knows. A wrong `-c model_provider` is refused also beside `--base-url`.
- **`[model_providers.llama.cpp]` gets one warning that names `llama-cpp`,** instead of two confusing ones.
- **For programs that speak to `koda serve`:** a mistake in `thread/start`'s `config` is an invalid request (-32600) that names `config`, not `-c`, and `config/batchWrite` can remove a provider's table with a wrong name.
- **Koda inside another macOS sandbox asks before each command,** as on a machine without a sandbox. It took its own for working, and every command failed.
- **The release archives have every license that `NOTICE` names.** Those of zlib, bzip2, zstd, SLJIT and Codex were missing.
- **The manual says which Linux systems the released binaries run on:** those with glibc 2.39 or newer, such as Ubuntu 24.04. A release now stops if a binary needs a newer one.

## [0.10.1] - 2026-12-26

### Added

- **Scheduled jobs.** Ask in any thread for something at a time or again and again ("every weekday at 9, check my open pull requests"), and Koda does it by itself, in a new thread each time or back in that thread, with no window open. The desktop app shows a card with the schedule and the next run, where you can undo it, and has a **Scheduled** page with every job, its runs and what each found, and notifies you when a run needs you or found something. In the terminal, `/schedule` lists them and runs, pauses or removes one. See [Scheduled jobs](https://lijunzh.github.io/koda/scheduled-jobs.html).

### Changed

- **Closing the desktop app's window leaves Koda running** in the Dock, as other Mac apps do, so a scheduled job can still notify you. A click on it brings the window back; ⌘Q quits.

### Fixed

- **A command that the second model held back can still be allowed after the thread was closed,** for a day. The offer was lost a minute after the thread's last window closed.
- **An offer to allow a held-back command ends once that command runs** or you answer a question of Koda's. It could stay, and a yes to it ran the command a second time.
- **A background agent's report isn't lost when the model writes to it just then.** The main agent gets both the report and the answer to its message.
- **A sub-agent that ends without a word says so.** It returned an earlier remark, or its answer to an earlier message, as its report.
- **A worktree agent that fails, or that you stop while the main agent waits for it, says which branch has its work,** so the main agent doesn't start over.
- **Compaction says how many messages its summary was written without,** when the oldest didn't fit in the request for it.
- **An agent whose tools come from an MCP server that is down is told apart from one whose file is wrong.** The model was told to fix the file.
- **Opening a thread just as its turn starts no longer freezes it for a quarter of a minute.** What the turn had said until then could also be missing when the thread was opened again.
- **A command that prints one very long line no longer fills Koda's memory.** It grew by about 30 MB a second, with `base64` of a large file on macOS for example.
- **Changes in the desktop app opens at once with many new files.** 1,500 of them took 26 seconds. It shows up to 2,000 new files, or 4 MiB of them, and says how many it leaves out.
- **A prompt recalled with `↑` in the terminal is sent with its image.** Only its text went out, and nothing said so. An image of an earlier run is gone, and Koda says that. `/rewind` puts a prompt back with its images, too.
- **`what's in @README.md` attaches the file.** In the terminal, an apostrophe ahead of an `@` file hid it.
- **A long message in the terminal's input box scrolls,** with the cursor in sight. The box takes at most the lower half of the screen, and its rules say how many more lines there are.
- **The terminal's context meter is right as soon as a thread opens,** after `/resume` and at the start. It said 100% until the next reply.
- **`/copy 2` finds the reply before the last in the terminal,** also one of an earlier turn or of a resumed thread.
- **A prompt of several lines is shown on several lines in the terminal** as you send it, not only after `/resume`.
- **The terminal's list of agents and commands shows the row you are on,** past the fifth too, so `x` and Enter act on what you see.
- **Ctrl+C on an empty prompt leaves a side conversation in the terminal at once,** also while it answers. It stopped the answer and stayed.
- **New files have their path from the repository's top** in Changes, `/diff` and `/diff review`, wherever in the repository the thread works. Those outside the thread's folder were missing.
- **The mouse copies what it marks in the terminal.** Below a long paragraph, or a line with wide characters such as Chinese, it copied text from a few rows away. The rows of one wrapped line are copied as one line, and only what is selected is marked. Clicks on folded rows and scrolling go by the same rows.
- **The terminal's scroll bar no longer covers the last column** of the conversation.
- **Code under a numbered step is shown as code in the terminal,** also when its fence is indented or follows the item's mark, and a longer fence may hold a shorter one.
- **`*.rs and *.toml` keeps its stars in the terminal,** and so do `src/**/*.rs`, `2*3*4` and `x**2`. Bold or italic text may hold code.
- **Tabs show in the terminal,** as four spaces: in code, diffs and what commands print. `/copy` keeps them.
- **`kill` on a background command sends the signal it names.** Any of them ended the command at once; now `kill -USR1` lets a server load its settings again, and a plain `kill` lets a database shut down cleanly. A command that still runs three seconds after it was asked to stop is said to.
- **The model is told how many lines a command printed,** not how many of them were kept, when the output is shortened.
- **`kill $(cat app.pid)` finds the file in the thread's folder,** also when Koda was started in another one.
- **Gemini can call a tool that takes no arguments.** When it left the arguments out, the call was dropped, and the text beside it too. Thanks to [dinhkarate](https://github.com/dinhkarate).
- **In Auto, linked `.koda/agents` and `.koda/skills` folders are protected like ordinary ones:** `Write` and `Edit` don't change a file there without your yes, and on macOS commands can't change one.
- **In Auto, a linked `~/.config/koda` or `config.toml` is protected like an ordinary one,** also in a thread on the folder it leads to: commands can't change the file there, and `Write` and `Edit` ask. On Linux, no command or file edit runs where such a link is right in the folder you opened, and Koda says what to do.
- **A linked `config.toml` stays a link when Koda saves a setting,** and the file it leads to is written. A plain file took its place. If that file is in a read-only folder, the setting isn't saved.
- **An MCP tool with a dot in its name, or a long one, no longer makes every turn fail.** The model gets a name it can use.
- **An MCP server that crashes shows as failed,** and `/mcp reconnect` starts it again. It stayed "connected".
- **Images, text files and links that an MCP tool returns reach the model,** and so does an answer that is only structured data. It got "non-text content" instead.
- **What an MCP server writes to stderr is in Koda's log,** and its last lines are in the error when it fails. It was printed over the terminal's prompt box.
- **Threads that open together no longer sign you out of an MCP server.** They renewed the same sign-in at once, which some servers refuse.
- **`tool_timeout_sec` holds for reading an MCP resource too,** and a server that never lists its resources keeps its tools.
- **The desktop app is on Electron 45.8.2,** with more than 300 fixes of Chromium's, security fixes among them. They matter for the Browser pane, which opens any page.

## [0.10.0] - 2026-12-26

### Breaking

- **A session is now called a thread,** in the desktop app, the terminal, the manual, the settings and the protocol, which now has Codex's names. Threads you already have are kept, with the same IDs, and commands such as `koda resume`, `koda fork` and `/resume` stay as they are.
  - **Programs that read `koda exec --json` or speak to `koda serve`:** `session/start` is `thread/start`, and so on for every `session/…` method and notification; `sessionId` is `threadId`, `session` in an answer is `thread`, and `parentSessionId`, `reviewSessionId`, `receiverSessionIds`, `agentSessionId`, `sessionName` and `sessionSettings` change the same way. `acceptForSession`, `allowForSession` and `sessionCommands` stay.
  - **`config.toml`:** `session_unload_delay_secs` is `thread_unload_delay_secs`, `max_web_searches_per_session` is `max_web_searches_per_thread`, and in `[memories]` `max_sessions_per_startup`, `max_session_age_days` and `min_session_idle_hours` are `max_threads_per_startup`, `max_thread_age_days` and `min_thread_idle_hours`. An old name is reported as unknown and not used.
  - **Flags:** `koda --session <id>` is gone; use `koda --resume <id>`. `koda-logs --session` is `--thread`, and `--sessionless` is `--threadless`.
  - **The model's tools:** `SearchSessions` and `ReadSession` are `SearchThreads` and `ReadThread`. The old names in an agent file still work.

### Fixed

- **Typing a message in the terminal no longer answers an approval.** One that came while you typed took the next `y`, `s` or `a` for its answer, and Ctrl+Y and Ctrl+A counted, too. It now waits until you have paused for a second, as in Codex, and only a plain letter answers it.
- **An API key typed in `/key` can't go to the model.** It did when a turn started by itself meanwhile, a finished background command's say. The key's box now keeps its keys during a turn, and so do the address of `/provider` and the note of `/feedback`.
- **`/provider` starts the new thread in the folder you are in.** On the shared background server it started in the folder of whichever `koda` had started that server.
- **What you are writing in the terminal stays** when you press `↑`, `↓` or `Ctrl+R`, when a question or an approval's feedback takes the input box, when a message that begins with `/` is refused during a turn, and with Esc in vim's Normal mode. `↑` and `↓` move through its lines; with an empty box they go through earlier prompts.
- **Lines pasted from iTerm2 or tmux stay lines.** They ran together, and a long paste wasn't marked as one.
- **Ctrl+C during a turn leaves a background agent's approval open.** It vanished, and the agent waited for good.
- **A second `/side` while the first is being answered no longer loses that answer,** and `/diff review` and `/diff commit` attach no files that the diff names after an `@`.
- **A queued `/review` or `/compact` in the terminal waits out a goal.** While a goal was active, the goal's next turn could start first; the terminal then refused the command and dropped it. It now stays at the head of the queue and runs once Koda is idle. One that can't start for another reason comes back to the input box.
- **What you wrote in the desktop app stays when it quits,** also with **Restart now** after an update: drafts, comments and queued prompts, which come back to the prompt box. What was attached has to be attached again.
- **A new thread starts in the folder the page shows as you type.** It changed to another project when a thread there went to work.
- **Windows can connect while a background agent waits for its model server.** After an update, a model server that didn't answer kept every window out.
- **Koda's background server doesn't stop under a background agent** or a command that runs in the background, with a `thread_unload_delay_secs` longer than ten minutes.
- **A thread you bring back with `koda unarchive` is heard again.** Its replies didn't show if the background server had it open when it was archived.
- **An MCP server that Koda starts as a program runs in the thread's folder,** unless `cwd` says otherwise. It ran in that of whichever window started the background server.
- **A project folder with brackets in its name,** such as `app (1)`, works on macOS. Every command in one was refused.
- **A long download through the sandbox isn't cut off** while data still comes, and a program that closes its side first gets the rest of the answer.
- **A `.koda/agents` or `.koda/skills` that is a link itself stays closed to commands on macOS,** as the folder it leads to does. A command could replace the link.
- **On Linux, a command doesn't run if its sandbox can't be connected to Koda's proxy.** It ran with the network open.
- **An address with a dot at its end, or an IPv6 address,** goes by the hosts you allow and deny.
- **`shasum`, `shuf`, `> /dev/stderr` and `> /dev/tty` don't ask as dangerous commands,** and one in brackets after `then` or `do` does.
- **Koda's Claude model list isn't asked for with a gateway's key.** With a `base_url` of your own for `anthropic`, the key went to `api.anthropic.com` as well.
- **Compacting sends OpenAI's reasoning models no parameter they refuse,** and neither do the other calls that limit the reply, such as suggested prompts and `--output-schema`. They failed with an error.
- **A tool name that is too long for the provider no longer costs you the conversation.** Koda took the refusal for a full context, and replaced the older messages with a summary.
- **`NO_PROXY` names the hosts that Koda reaches without your proxy.** Requests to a model server on your own network went to the proxy.
- **A reply that writes about a `<tool_call>` tag keeps its text.** What came after the tag was dropped.
- **An empty or relative `XDG_CONFIG_HOME` is ignored.** Koda's folder, keys included, was made in whatever folder it ran in.
- **`/feedback` leaves out a `KODA_` or `RUST_` variable that is named as a secret,** such as `KODA_API_KEY`.
- **The desktop app notifies you about a thread you have left** when it needs you or has finished. It said nothing once you had opened another thread.
- **Saving in Files keeps a file's Windows line endings,** and no longer opens a file that isn't UTF-8 for editing: saving one destroyed its accented letters.
- **With Auto save off, Files asks before it leaves a file with edits,** and keeps them when its tab closes. They were dropped.
- **An HTML file opened in the desktop app's Browser has the rights of any web page:** its scripts can't read other files.
- **Comments sent from Changes come back when the turn is stopped before it read them,** as messages from the prompt box do.
- **An approval shows the file that is written.** A `Write` or `Edit` call that named two files could show one and change the other.
- **`Write` doesn't replace a file you changed since the model read it.** `Edit` already refused to; `Write` overwrote your change.
- **Editing a file through a link changes the file it links to,** such as `CLAUDE.md` linked to `AGENTS.md`. The link was replaced by a file of its own.
- **A picture or PDF stays with your prompt when Koda compacts in the middle of the work.** The model went on without it.
- **A compaction is tried again when the provider is overloaded,** as other calls are, and once more before older messages are dropped without a summary.
- **Tool results keep apart on servers that reuse a call's ID in every reply,** or send none. The model was told that earlier calls had been aborted.
- **A tool call cut off at the output limit is reported as that.** The model was told that an argument was missing, and sent the same long call again.
- **The loop guard stops only calls that are the same,** not ones that begin alike, and not waiting for a background command.
- **A sub-agent asked again after your next message looks again.** It could give its earlier answer, from before you changed something.
- **`WriteStdin` no longer hangs the turn** when the program isn't reading its input.
- **An instruction file that isn't UTF-8, or can't be read, no longer keeps threads from starting.**
- **A worktree thread is found in its project again after you archive it,** and so is one that `koda exec --worktree` started. Threads already stored are repaired.
- **`koda exec` fails when the model server's context window is too small for Koda.** It ended with success and no answer.
- **`RecallContext` marks what it returns as external content,** and checking a worktree for changes runs no program that the repository's own config names.

## [0.9.14] - 2026-12-26

### Changed

- **A question in the terminal is a list to pick from,** with `↑`/`↓` and Enter or by number, and what you type instead goes to its last row. You had to type the answer, and a number reached the model as the number alone, which didn't tell it the choice. Enter now takes the marked choice; with nothing typed it used to go on without an answer.
- **A question's choices say what Koda will do** if you pick them, and what you need to see to decide comes in the message above.
- **A question in the desktop app has a Skip button,** and a badge on the choice Koda recommends.
- **View agent on a sub-agent's approval in the desktop app** shows what that agent is doing.

### Fixed

- **A long paste as the answer to a question in the terminal reaches the model.** It got the `[Pasted text #1]` marker.
- **`/compact`, `/review`, `/init`, `/diff commit` and `/plan` with a prompt wait for a running turn's end** when you press Enter, in the desktop app and the terminal, and then run in their place among the queued messages. The app said to wait, and the terminal cleared them. While a goal is active, the app's queue waits until the goal pauses, as it did for messages. The terminal refuses `/compact` and `/review` if the goal's next turn starts first; `↑` brings them back once no turn runs.
- **A command queued with ⌘↩ in the desktop app runs after the turn.** It went to the model as text. Any other command runs at once. One that is refused comes back to the box, and the rest of the queue goes on.
- **Text after a command that takes none stays in the desktop app's prompt box,** with a message. `/new fix the test` opened a new session without it.
- **What you paste after a command in the terminal is kept.** `/goal ` and a paste ran `/goal` alone, and so did other commands. A long paste is the goal or the review's instructions itself, not its `[Pasted text #1]` marker.
- **A `/goal` that is too long leaves the session's goal alone.** It deleted it.
- **`/diff` in the terminal lists staged changes too,** apart from the others. It left them out when there were others.
- **An agent file that names a provider uses the address `config.toml` has for it.** Without a `base_url` of its own, the agent went to the provider's usual address, and so did its prompt.
- **An agent file can name its model by an alias,** such as `claude-haiku`. The alias went to the provider as it was. An alias of a provider the agent isn't on is refused with the reason; with `koda --agent` and a `base_url` in the file, it took the prompt to the alias's own provider.
- **The terminal's update notice names the command that fits your installation:** `brew upgrade koda` with Homebrew. It said `cargo install` to everyone.
- **Esc ends the turn at once while Koda reads a file it is about to edit,** on a network drive that doesn't answer, say. It took five seconds and ended in an error. An edit of a pipe or a device is refused.

## [0.9.13] - 2026-12-26

### Fixed

- **A message with a file, an image, an `@` mention or a skill joins the running turn** when you press Enter, in the desktop app and the terminal, as plain text did. The desktop app refused it; the terminal sent only its text. One can join a goal's running turn too, from the terminal and `koda exec`, and `turn/steer` takes every part `turn/start` does. In a running turn a `$name` picks no skill in piped text, nor in a long paste or a quote in the terminal.
- **What was attached comes back with a message Koda didn't get to:** after a stop, and in the desktop app also when ↑ takes a queued message back. Only the text did. A prompt that joined a goal's turn in the terminal didn't come back at all. A long paste comes back to the terminal's input box as its marker.
- **Enter during `/compact` or `/review` in the desktop app queues the message** for after it. It came back to the box with an error.
- **`Ctrl+V` pastes an image while a turn runs** in the terminal, as it does between turns.
- **A prompt you rewind to keeps apart what isn't your own words** when you send it again: long pastes from the terminal, lines quoted with `> `, and what was piped in beside a `koda exec` prompt. In the terminal too, a line that starts with `> ` is now a quote, which permits nothing.
- **The model reads all of your answer to its question,** however long. A long one, such as a pasted log, was cut without telling you.
- **The reason you type when you refuse a host reaches the model.** It learned only that the host was refused.
- **Commands work on the desktop app's New session page:** `/key`, `/new`, `/resume`, `/help`, `/skills`, `/model`, `/provider` and `/plan`. Another one says that it needs a session. They started a session and went to the model.
- **Enter runs a command typed in full in the desktop app.** With a skill listed above it, as for `/model`, it put that skill in the box.
- **Compacting in the desktop app no longer stops a running turn.** `/compact`, **Compact** in the session's menu and **Compact session** in the context meter say to wait for its end.
- **Esc closes an open menu or window in the desktop app, and only that.** In a menu, Settings, `/agents` and `/mcp` it stopped the running turn as well, and `/mcp` stayed open. What you type while a window is open no longer goes into the prompt box behind it.
- **`/resume <id>` in the desktop app opens the session with its conversation.** It showed an empty one.
- **A page that opens in the desktop app's Browser leaves the keyboard in the address bar** while you type there.
- **A skill's front matter is read as YAML:** a description in quotes or over several lines, after `>` say, reaches the model as it was meant. A `#` after a space now starts a comment, unless the value is in quotes.
- **A sub-agent stopped with the turn ends as cancelled,** not completed, for clients of `koda serve` and in `koda exec --json`. The desktop app and the terminal sum it up as Stopped, not Done.

## [0.9.12] - 2026-12-25

### Added

- **Comment on Koda's words in the desktop app:** select part of a reply, or lines of a file in Files, and write what you think. Comments wait in the prompt box and go together with your next message.
- **The desktop app marks what came while you were elsewhere:** a dot on the session in the list, and a "New" line in its conversation.
- **Instructions open in a window of the desktop app,** to edit and save, with your personal instructions for every folder a click away. `/memory` opens it too.
- **The Activity panel lists the session's MCP servers,** those that failed or need a sign-in first.
- **A question's choices say what they mean,** in the desktop app and the terminal.
- **An approval says what the command does, as Koda reads it:** what it deletes, whether it uses `sudo`, pushes, posts or sends something, what Koda can't look into, and when the model's reason leaves out a delete or `sudo`. The model asks a short question in plain words, and the command itself is behind **Show the command**, or `c` in the terminal.
- **"Don't ask again" can last, for a repository.** A command allowed that way leaves the sandbox there without asking, in every session. `[sandbox.commands]` in `config.toml` keeps them, and the desktop app lists them under **Settings > Permissions**, with the hosts. It never covers deletes, forced pushes, `sudo` and the like.
- **In Auto a second model checks a command that would leave the sandbox or could lose work, in your place.** What fits what you asked for runs; the rest doesn't, and Koda is told why. You can still allow such a command once, in the desktop app or with `Ctrl+X` in the terminal. After three held back in a row you are asked. Deleting a folder such as your home folder, and changing Koda's own settings, always ask you. **It is on by default with Claude models on Anthropic's API and costs about a cent for each check.** Turn it off with **Approve for me** in the desktop app's Mode menu, or `approvals_reviewer = "user"` in `config.toml`. See [The second model](docs/src/approval.md#the-second-model).

### Changed

- **The desktop app's context use is a small meter under the prompt box,** beside the model. A click opens what the Activity panel's Context card had. The panel shows Changes only when there are some.
- **A click answers a question in the desktop app.** Its choices are lettered, and Skip is Esc.
- **A command alone in its row goes by what it did,** such as "Run the full test suite", in place of "Ran 1 command". The session's folder shows under the prompt box.
- **For clients of `koda serve`:** the `options` of `item/tool/requestUserInput` are objects with a `label` and a `description`, as Codex's are. They were strings.
- **Koda asks to leave the sandbox only for what needs it.** The model is told to run the rest inside, and a request that carries several parts that only read is sent back to it once instead of coming to you.
- **"Don't ask again" is offered more often:** without the model naming a prefix, for a command that starts with `cd` into a repository, and past a `2>&1` or a `| tail -3`. The yes belongs to that repository. It no longer covers `git rm`, a push or fetch with an address instead of a remote, or a word that makes the command something else, such as `git fetch --upload-pack=…`.
- **A forced `rm` run by `fd -x` or `arch` counts as a delete,** as one run by `find -exec` or `env` does. A text with a lone bracket in a heredoc, as in `gh pr create --body "$(cat <<'EOF' …)"`, no longer makes a command ask.
- **For clients of `koda serve`:** `item/toolCall/requestApproval` has `question`, `reading` and `repository`, and takes `acceptForRepository`. `session/heldBack` lists the commands the second model held back, and `session/heldBack/answer` allows one once.

### Security

- **The desktop app no longer saves through a link whose file is missing.** A link in the session's folder could name a file outside it, which a save in Files then made.

## [0.9.11] - 2026-12-25

### Added

- **A pull request that Koda opens with `gh pr create` on github.com is in the desktop app's Activity panel,** at the top of the Changes card, with whether its checks run, passed or failed. A click opens it on GitHub. It needs the GitHub CLI, `gh`, signed in, for the title and the checks.
- **The desktop app says what a running command does, and for how long it has run,** above the prompt box, in place of "Running a command".

### Changed

- **A command that reaches its time limit goes on in the background.** It was killed, and what it had done was lost. Koda goes on, and the model is told when the command ends.

### Fixed

- **A command that prints something other than UTF-8 no longer fails for it.** The bytes that aren't text show as `�`.

### Security

- **More of what git trusts is closed to commands in a session on a folder that holds repositories:** worktrees, submodules and repositories deeper down, not only a repository's own hooks and settings. On macOS `git worktree add`, work in a submodule, and making or copying a `.git` now ask there; commits, in worktrees too, still run without asking. On Linux commits there ask, as before. On macOS a `.git` that is a link is closed as well where it is the opened repository's own. The [sandbox page](docs/src/sandbox.md#what-a-command-can-do) has the limits. To be safest, open one repository at a time.

## [0.9.10] - 2026-12-25

### Added

- **The desktop app shows what a background command prints, as it comes.** Click the command under **Background tasks** in the side panel. Its last 64 KB can still be read after it ends, while the session is open.
- **Background commands have names.** The model says in a few words what a command does when it starts one in the background, and the app lists it by that. Without it, the app takes the command's first line.
- **For clients of `koda serve`:** `session/backgroundTerminals/read` answers with the end of what a background command printed, and `session/backgroundTerminals/list` and `changed` have its `description`.

### Changed

- **In Auto, a web page from a search result opens without asking,** and so does an address you typed in a message with its `https://`. A question answered from eight pages could ask eight times. Koda still asks about an address the model wrote itself, since one can carry what the model has read, and about every page in Plan. `koda exec`, which refuses what would ask, now reads these pages too, but not one named only in what you pipe in.
- **The Activity panel's Background section is a short row for each running task,** with its name, its time and Stop, in place of the whole script. A click opens the task in the side panel. Under the rows it says how many have finished.

### Fixed

- **A provider's key no longer goes to an address Koda doesn't know, unless you name the provider.** An address given without one (`--base-url`, `/provider <address>`, or an agent file with a `base_url` and no `provider`) counted as OpenAI and got your OpenAI key. It now counts as a server of your own, wherever it is, and gets `KODA_API_KEY` if that is set, else no key. Koda goes by the port, as on your own machine, and treats it as a local server: replies up to 32,768 tokens, and images only to a model known to take them.
  - **For a gateway that takes a provider's key,** name the provider with the address, as in `--provider openai --base-url <address>`. That works as before. Without it, the error now says so.
  - **Name the model, too,** with `--model` or in the agent file. Without one Koda takes the model saved for that kind of server, else the first one the server lists, and a sub-agent doesn't start.
  - **A model alias or a saved session no longer sends its provider's key to another address.** `--base-url <address> --model claude-opus` sent your Anthropic key there, and `koda exec resume <id> --base-url <address>` the key of the session's provider. Both now stop and say what to add. Another path on the server a session ran on is still taken.
  - **A copy that names the session's own provider keeps its model:** `koda fork <id> --provider openai --base-url <address>` went to OpenAI's default model.
  - **What was saved before still sends the key:** a session started that way, when you reopen it, and the `base_url` that `/provider` saved under `[model_providers.openai]` in `config.toml`. If the address shouldn't have your key, remove that `base_url`, don't reopen the session, and replace the key. `/provider <address>` now saves under the kind of server Koda takes it for, in place of the address saved there: `lm-studio`, unless the port says otherwise.
- **An agent's own `base_url` wins over the address saved for its provider.** With `koda --agent`, an address in `config.toml` for the same provider won over the one in the agent's file, so your prompt went to another server than the file names. The agent now runs there, on the `model` its file names. As before, `--base-url`, `--model` and `-c` win over the file, and so does a saved `model_provider` that is another provider.
- **Koda gives you a pull request's link before it waits for CI,** and waits in the background, so you can go on. It watched the checks first, without a word. Models differ: in our tries Opus always does so now, and Haiku sometimes still waits.
- **A read-only sub-agent's session stays read-only when you open it by its ID.** It went on in Auto. Its effort is kept now, too. A session from before this version still opens in Auto: add `--mode plan`.
- **A web page with nothing to read is reported as one that couldn't be read.** A site that blocks Koda often answers with only a script, and the model took that for a blank page.
- **A long web page is read further.** Link and image addresses could be most of a page and push its text past the 100,000 characters one call reads. A page too long to read whole is now read without them.
- **Reading a web page no longer fills the session's log.** The HTML parser's own lines, up to a thousand for one page, pushed out everything a debug report needs.

### Security

- **In a session on a folder that holds git repositories, a command can no longer write their hooks and settings unasked.** Koda closed only the `.git` at the top of the folder you opened. A command could add a hook to any repository further down, and git runs it outside the sandbox, at your next commit. On macOS their `.git/hooks` and `.git/config` are closed now, at any depth. On Linux all of their `.git` is, in up to 300 repositories, three folders down. `Write` and `Edit` ask before they change anything in any `.git`.
  - **What asks now:** on macOS what changes a setting of such a repository, such as `git config` and `git remote add`, and `git init` and `git clone` into the folder, tests that do it there included. Commits still run without asking. On Linux commits ask, as in a repository you open itself. On both, deleting such a repository asks, also as part of a build folder that holds one. The [sandbox page](docs/src/sandbox.md#what-a-command-can-do) has the limits.
  - **If you ran Koda on such a folder,** look for hooks and settings you didn't add. This lists the hooks: `find . -path '*/.git/hooks/*' ! -name '*.sample'`. In each repository, `git config --local --list` shows the settings.
- **In a session on your home folder, a command can no longer change your credentials or Koda's settings.** `~/.ssh`, `~/.netrc`, Koda's `config.toml` and the like were writable there, and on Linux Koda's stored keys were readable. On macOS the keys were within reach of a command in a session on Koda's own folder. Both are closed. `Write` and `Edit` ask there. `~/.gitconfig` is closed with them. On Linux a command there can still make a credential file that is missing.

## [0.9.9] - 2026-12-25

### Fixed

- **`--last` no longer opens a sub-agent's session.** With `koda resume`, `koda fork` and `koda exec resume`, a sub-agent that ended last was taken for your latest session, and your prompt went to it.
- **A sub-agent's session opened by its ID stays on the provider it ran on.** It stored none, so its history went to LM Studio's address, or the one `config.toml` gives for it. One from before this version still does. Go on in a copy instead: `koda exec fork <id> --provider <name> --model <model>`, with `--base-url <address>` if it ran on an address you had given. Without that, the copy goes to the provider's usual one.

## [0.9.8] - 2026-12-24

### Fixed

- **Koda tells the provider by the host of an address given without one,** and with it whose key it sends there. `--base-url https://api.minimax.io/v1`, MiniMax's own address, counted as an OpenAI server and got your OpenAI key, if you had one; so did `https://api.together.ai/v1`, Together's current one. A provider's name anywhere in the address counted, too, so `https://api.relax.ai` got the key for `x.ai`. The same went for `/provider <address>`, and for an agent file with a `base_url` and no `provider`. Any other address still counts as OpenAI and gets your OpenAI key: name its provider with `--provider`, or for one Koda doesn't offer, one it is like, such as `llama-cpp`, which sends `KODA_API_KEY`. If you used such an address without its provider:
  1. Update Koda and close its windows. `/new` in an open one keeps the address.
  2. In `config.toml`, remove `model_provider`, `model` and that `base_url`, which `/provider` and `/model` saved. It is under the provider whose key was sent: `[model_providers.openai]`, or `[model_providers.grok]` for an address with `x.ai` in it.
  3. Don't open a session started that way: opening it sends the key again. After step 5, `koda fork <id> --provider minimax` goes on in a copy. Give the ID, or its first characters: a session picked from the list keeps its old provider.
  4. Replace the key that was sent, unless it was that provider's own.
  5. For MiniMax or Together, `/provider minimax` or `/provider together` asks for its key. Remove it from `OPENAI_API_KEY` if you had it there.
- **`Read` refuses `offset` and `limit` from Claude models too.** 0.9.7 checked for them only once a reply was complete, and a Claude model's reads mostly run before that: the model still got the file from its first line.
- **`/provider` says which address it uses when that isn't the provider's usual one.** Since 0.9.7 it goes to the address you saved. To go back to the usual one, remove its `base_url` from `config.toml` and start Koda again, or for OpenAI type `/provider https://api.openai.com/v1`.
- **A server that is slow to list its models no longer holds up a session's start.** Since 0.9.7 Koda asks every OpenAI-compatible server for its list as a session opens, to learn a context window, and waited for it as long as for a reply. It now waits five seconds.
- **A chat model with `embedded` in its name is offered again.** 0.9.7 took it for an embedding model.

## [0.9.7] - 2026-12-24

### Added

- **The desktop app says how to start a local model.** With no local server running, **More models** in the model menu had nothing about local models. It now has the commands that start LM Studio, Ollama and llama.cpp, to copy, and a link to the manual.
- **The manual has a page on [mixing local and remote models](docs/src/mixing-models.md) in one session,** through an agent with a provider of its own.

### Fixed

- **Koda finds llama.cpp at its new port.** Since October 2026 `llama-server` and `llama serve` listen on 9931, and Koda still looked at 8080. For a server on 8080, start it with `--port 9931` or set `base_url` under `[model_providers.llama-cpp]`, and in an agent file that names the provider. An earlier session keeps the address it ran on: to resume one after the server has moved, add `--base-url http://localhost:9931/v1`.
- **The desktop app's model menu uses the address in `config.toml`.** It listed a provider's models from its usual address, whatever `[model_providers.<id>] base_url` said, though a session started there did use it. More models now waits three seconds at most for a local server that doesn't answer.
- **Embedding models are no longer offered as chat models,** nor taken as the first model of a local server. The lists of LM Studio, Ollama and OpenAI hold them too. Koda knows them by `embed` in the name, so one named otherwise still shows.
- **Koda reads the context window of a model behind `llama serve`,** or a `llama-server` started without a model. It took one from its own table, 128,000 tokens for a name it doesn't know. For a model that isn't loaded yet, it takes the most the server says it can be: a size set with `-c`, else the model's own, which the server may cut to fit in memory.
- **Koda reads the context window of a vLLM server,** from `max_model_len` in its model list. It assumed one from its own table, and compacted too early or too late. This also covers other servers that give that field, such as oMLX.
- **`WebFetch` turns the model's thinking off on vLLM too** while it reads a page, as on the other local servers. A thinking model could spend its whole reply on it and answer nothing. A model that can't stop thinking, such as gpt-oss, still reads the page.
- **Koda works with a vLLM server whose context window is between 16,384 and 32,768 tokens,** from vLLM 0.32. Every request failed: Koda asked for up to 32,768 tokens of reply, and vLLM refuses more than the window. For a local server the limit is now the window, if that is smaller. Where vLLM doesn't report its window, as for a LoRA adapter, Koda learns it from the refusal and asks again. Under 16,384 tokens is too small for Koda.
- **Switching to another provider with `/provider` in the TUI uses the address you saved for it.** Koda went to the provider's usual address instead and removed yours, `[model_providers.<id>] base_url`, from `config.toml`. For a local server, `/provider <name>` shows the address: clear it to go back to the usual one.
- **An address given with `-c` for one run is no longer saved.** With `-c model_providers.<id>.base_url=…`, choosing a model in `/model` wrote that address to `config.toml`, over the one saved there.
- **`Read` refuses `offset` and `limit`, which are other agents' names for its `start_line` and `num_lines`.** It ignored them and returned the file from the first line, so a model such as DeepSeek's read the wrong lines and had to read again. A Claude model's reads mostly run while its reply is still being written, and those aren't checked yet.

## [0.9.6] - 2026-12-24

### Fixed

- **Commands no longer run on when Koda is ended by `kill` or its terminal closes,** as in Claude Code. `koda exec`, `koda serve` and a TUI with its host in its own process (`--no-daemon`, `--oss`, `-c`) were gone at once and left the running command, its jobs and the background commands behind. They now stop their sessions first. `koda exec` then exits 143 after `SIGTERM` and 129 after a closed terminal. Under `nohup`, `koda exec` goes on when the terminal closes, now also with `--oss`. On the shared server a session goes on when a TUI closes, as before. `kill -9` can't be caught, and still leaves them. A job that a command left running also ends when you stop the turn in the moment after that command; nothing had hold of it then, and it outlived the session.
- **"This session" on a `git commit` covers the commits after it,** as in Codex. For a command outside the sandbox, Koda offered `[s]` only when it held no `<`, `;`, `&`, bracket or line break, not even in quotes. Its own co-author line has a `<`, so every commit asked. What stands in quotes is now read as text, for any command: a yes to `ssh myhost …` also covers `ssh myhost 'cd app && make'`. A `$` or a backtick in double quotes still asks, since the shell acts on it there.
- **A wildcard, `~`, `^`, `#` or `\` outside quotes now asks, also after a yes for the session,** as in Codex: the shell can turn such a word into another. With a file named `--force` in the folder, `git push origin *` is a forced push.
- **`git diff | koda exec "review this"` sends the diff,** as in Codex and Claude Code. With a prompt on the command line, `koda exec` ignored what was piped in without a word. It now goes after the prompt in a `<stdin>` block, for `koda exec resume` and `koda exec fork` too. Koda reads to the end before it starts: a program that starts `koda exec` with a pipe has to close it. A line on stderr says that Koda is reading.
- **One "this session" covers a joined command, such as `git add . && git commit …`,** as in Claude Code: each command in it gets an entry of its own, up to five, and the prompt lists them. `git add`, `git commit` and the prefix the model names cover every command that starts with them; any other, such as `git status --short`, is covered word for word. A later joined command runs without asking when every part is covered. Commands joined by `&&`, `||`, `;`, `|` or a line break count, as in Codex.
- **A command outside the sandbox that sets a variable, changes the shell (`export`, `alias`, `source`), holds a loop or an `if`, or runs others through `eval`, `trap`, `exec`, `command`, `builtin` or `time` asks every time,** and so does a `cd` to another folder joined to other commands: what comes after it may do something else than what you allowed. The prefix check read only the first words. `[s]` no longer shows for an interpreter named by its path or version (`/usr/bin/python3.12`) or behind another program in a joined command (`cat a | timeout 30 python3`), for a destructive command, which asked again anyway, or for an entry too long for its row or with other than ASCII characters.
- **An entry in an agent's `disallowed_tools` that names no tool now gives a warning,** as such a deny rule does in Claude Code. `bash` for `Bash` denied nothing and nothing said so, so the agent kept the tool. Koda warns when a session opens with such an agent and when one starts as a sub-agent, and suggests the right name if it can tell. Names are still matched exactly.
- **Client protocol:** `sessionPrefix` in an approval request is now `sessionCommands`, a list ready to show (`["git add …", "git status --short"]`).

## [0.9.5] - 2026-12-24

### Fixed

- **Koda keeps the environment you start it with, exported API keys included, more closely to itself.** `git`, where Koda runs it for itself, `llama-server`, the desktop app, `tmux` and `lsof` no longer get the whole of it. `git` gets your user, locale, `PATH`, git configuration, commit identity, SSH agent and certificates, and your proxy if its address holds no login; for one with a login, set `http.proxy` in git's configuration. A credential helper that reads a token from a variable, such as `GH_TOKEN`, no longer works when that `git` fetches what a partial clone is missing. The `llama-server` of `koda --oss` gets the basics and the settings of llama.cpp and the GPU libraries (`LLAMA_*`, `GGML_*`, `CUDA_*` and the like), and `HF_TOKEN` and your proxy when it asks Hugging Face for the model. The desktop app opened with `koda app` gets what it does from the Finder: save its keys under **Settings > API keys**. For a server with everything your shell exports, such as `KODA_API_KEY` or a proxy that wants a login, run `koda serve --start` first.
- **`koda mcp login` checks more strictly that an answer comes from the server it asked.** A server whose sign-in page is on another address than its issuer has to name the issuer in its answer; without that, the sign-in now fails. This comes with `rmcp` 3.17.
- **Settings for a provider under a name that isn't its id are no longer dropped without a word.** `--provider lmstudio` works, but `[model_providers.lmstudio]` in `config.toml` or `-c model_providers.lmstudio.base_url=…` did nothing, since the id is `lm-studio`. Koda now warns about such a table and ignores it, as it does with a key it doesn't know, and `-c` stops the run; both name the id you meant, or list them all. A client's `config` for `session/start` or `session/fork`, or for a `session/resume` that opens a closed session, is refused for one too. Settings under the id apply as before, also when both are there. The same goes for `claude`, `google`, `xai`, `llamacpp` and any name Koda doesn't know. See [Timeouts and retries](docs/src/providers.md#timeouts-and-retries).
- **An error from Koda's host is printed once.** `koda exec` said it again under `Caused by:`.
- **An agent file whose `provider` is a name Koda doesn't know is refused.** A misspelled one, such as `antropic`, was read as `openai`, so with an OpenAI key set the agent's prompt and your code went there. The error lists the names there are, and the main agent is told when it starts such a sub-agent.
- **`koda --help` and the manual no longer say that Koda asks before editing a file outside the project.** Such an edit is refused without asking, except in your notes vault, where Koda does ask.
- **The manual says what covers MCP servers.** It said a stdio server's calls go through Koda's sandbox. They don't: the server is a program of its own, with your access.
- **The manual was checked against the code, page by page, and corrected.** Among other things it said that `git diff | koda exec "review this"` sends the diff: with a prompt on the command line, `koda exec` doesn't read what is piped in. `--base-url` alone, for a server on another machine, counts as OpenAI, and `model` in `config.toml` does nothing without `model_provider`. `Bash`'s description told the model that GitHub and the package registries can be reached without asking, and `InvokeAgent`'s that each agent works in a checkout of its own; neither is so.
- **Commands in `Bash` get their tool's own environment variables again:** `CARGO_HOME`, `RUSTUP_HOME` and `CARGO_TARGET_DIR` for `cargo`, the author and committer for `git`, `VIRTUAL_ENV` and `PYTHONPATH` for Python, and the others Koda passes by the program a command starts with. With search through the shell, the default, Koda looked at the start of its own `grep` and `find` functions instead of the command, and passed none of them. Four names are off the list: `MAKEFLAGS` and `MAKELEVEL`, since a Koda started with `make run SOME_KEY=…` would hand that key to `make` commands, and `GIT_DIR` and `GIT_WORK_TREE`, which would point `git` at one repository in every project. So a `MAKEFLAGS=-j8` in your shell's profile doesn't make the model's `make` run in parallel. The values are those Koda's server was started with: a server that launchd or the desktop app started has nothing from your shell's profile but `PATH`, and under launchd the locale and `XDG_CONFIG_HOME`. A `CARGO_TARGET_DIR` or `RUSTC_WRAPPER` it has is used again too, so a build fails if the sandbox keeps `cargo` from that folder or from what the wrapper needs; it ignored both before.
- **An agent's `allowed_tools` and `disallowed_tools` hold when a tool is called,** as in Claude Code. They only shaped the list its model was offered: a model that called a tool outside it anyway, `Write` in an agent that denies it, had the call run, under the sandbox and approvals as any other. Such a call is now refused, and the result says the tool isn't available. The same goes for any tool a session doesn't offer, such as the goal tools with `goals = false`.
- **An agent whose `allowed_tools` leaves out Koda's own tools no longer uses them, and its prompt no longer asks for skills, sub-agents or the next-step box.** Those calls (`ActivateSkill`, `InvokeAgent`, `WrapUp`) ran although the tools weren't offered, and so did `WriteStdin` for a background command's output, `RecallContext` and `ListSkills`. Add those you want to `allowed_tools`; [the manual](docs/src/agents.md#agent-fields) says what each is for. A skill you name with `$` loads as before. A sub-agent's prompt no longer lists sub-agents, which it can't start.
- **An agent that denies `InvokeAgent` can no longer start sub-agents through `SpawnAgent`,** the same tool by another name, which it was still offered. Denying either now takes both. One that denies `Bash` no longer has `Monitor`, which runs commands too, as in Claude Code.
- **An entry with a specifier in an agent's tool lists now counts, for the whole tool,** as in Claude Code: `Bash(git push *)` in `disallowed_tools` takes `Bash` away, and with it the way to search, unless `allowed_tools` names `Grep`, `Glob` or `List` or `shell_search` is off; in `allowed_tools` it gives the agent `Bash` for any command. It matched nothing and nothing said so, so an agent that denied it kept `Bash`. `InvokeAgent(explore)` in `allowed_tools` still gives nothing, since Koda can't limit which agents a session starts.
- **A sub-agent whose `allowed_tools` names no tool it can have isn't started,** as in Claude Code: every name misspelled, an MCP server the session doesn't have, or only tools no sub-agent gets, such as `InvokeAgent`. It ran without tools, and its answer passed for the work. The main agent is now told which entries are wrong.
- **A tool named twice in an agent's `allowed_tools` is sent to the model once.**
- **An agent whose tool lists leave out all of an MCP server's tools is no longer told about the server:** its instructions are left out of the prompt, and its name out of the note on tools found by searching.
- **A goal under an agent without `UpdateGoal` in its tool lists is judged by a check after each turn,** as with `goal_judge = "evaluator"`, since its model can't mark the goal done.
- **A goal goes on hold after eight of Koda's turns in a row that ran no tool,** also when their calls were all refused, or were questions nobody was there to answer. Only turns that called none counted, so a model that kept asking for something it can't have kept the goal going. A refused `Bash` call no longer counts as a failed command, three turns of which block a goal.
- **`/review` has its own tools under every agent,** as Codex's reviewer has. It took over the tool lists of the agent the session runs, so one without `Bash` wasn't offered it to read the diff, and one that names `WebSearch` gave it the web.
- **Commands in `Bash` keep a `PATH` with a folder in it whose name isn't UTF-8.** Koda left out the whole variable, so they found only the programs in the system's own folders.
- **A Claude model released while the server runs is followed at once.** Opening a model menu asks Anthropic for the newest models again, so picking the new one saves its alias (`claude-opus`); it saved the id, which stays on that model, until the server was restarted.
- **The app's new-session screen shows the effort you saved.** It showed the model's default while the session ran at the saved one, and picking that default did nothing. `state/read` now gives the saved `effort`.
- **Web search works on every current Claude model.** Koda forced the search and turned thinking off, and by Anthropic's docs the newest Sonnet, Opus and Fable refuse both; only Haiku 5.5 took it. The request is now what Claude Code sends: the search isn't forced, it is streamed, and the model thinks at the session's effort within the session's output cap. When the model answers without searching, or is cut off before any results or in its summary of them, the result says so.
- **An effort you choose reaches a Claude model this Koda doesn't know yet.** `--effort` and `model_reasoning_effort` were dropped without a word on a model newer than Koda, and the app offered no levels for it. It is now sent, and the levels come from Anthropic's Models API; Koda's own list is for when it doesn't answer. `--effort` on a Claude model the API lists as taking none, such as Haiku 4.5, is refused instead of dropped.
- **With `goal_judge = "evaluator"`, a goal is judged only once its background work is done and the model has been told,** as Claude Code waits for background work. A goal could be judged while a background agent still worked on it, or in the moment before a finished command's exit was told, and so be marked complete or not met too early. A background command still running already held it.
- **A goal goes on once the background work it waited for is stopped.** Stopping a goal's background agent or command yourself (`/stop`, or its row in the panel) told the model nothing, and left the goal active with no turn running until you did something else in the session. The goal's next turn now starts at once and says what you stopped.
- **A goal kept waiting by a background agent gets check-ins,** as one kept waiting by a command does (`goal_checkin_minutes`, 30 by default). An agent that hung held its goal for good. There is none while the agent only waits for your approval.
- **The TUI's `/rewind` list takes Claude Code's keys, and closes on any other.** `Ctrl+P`, `Ctrl+N`, `PgUp`, `PgDn`, `Home` and `End` move in it. `Ctrl+Y` and `Alt+Enter` put text in the input box with the list still open, so `Enter` rewound instead of sending it; now they close it. In the app, text in the prompt box, typed or recalled, closes the list, and `Esc` twice there gives an open list the keys.
- **The `Enter` that picks a prompt in the TUI's `/rewind` list, pressed twice, no longer sends it:** one within three quarters of a second of the last is ignored while the prompt is as it came back. In the app, a held `Enter` no longer sends.
- **`/rewind` lists an `/init` as `/init`,** and puts that back, in the TUI and the app; it showed the prompt Koda sends for it. A mouse click between two presses of `Esc` no longer counts them as `Esc` twice.
- **An MCP server that won't stop is ended before Koda exits,** with what it started, as Codex ends one's process group. A second after its input closes it gets `SIGTERM`, and two seconds after that it is killed. Koda left it running. (One that is still starting as Koda exits, and stops for neither, still is.) A server that stops cleanly but takes longer than a second now gets the `SIGTERM` too, two seconds sooner than before.
- **Opening a session no longer hangs now and then on macOS when it has an MCP server Koda starts.** A server started at the same moment as the session's `git` could keep the pipe `git` writes to, and Koda waited for that pipe to close for as long as the server ran. MCP servers, the model's commands, a client's own (`command/exec`), the PDF tools and the worker that writes files now start with their own input and output and none of Koda's other open files, as in Codex.
- **A failed MCP call's text no longer shows the server's own key when another address is right before it.** An address with a query took everything up to the next blank with it, the server's own address and its key included.
- **What you type in the address bar of the app's Browser stays when the page finishes loading** or changes its title. Each such change wrote the page's address over it.
- **`koda exec resume` runs your prompt when the session's goal ends just before it.** The run took the end of the goal's turn for its own and stopped, with success and without the prompt.
- **An edit is made in its place among a reply's calls.** A reply that edits a file and then runs `cargo test`, say, did both at once, so the tests could run on the file as it was, and a read after an edit could show the old text. The calls before an edit now finish first, and those after it wait for it. The same now holds for an MCP tool that its server doesn't mark read-only, which ran after the reply's commands and reads. Commands and reads that don't ask still run at the same time, now also in a reply with two edits of one file, whose calls ran one by one. So do MCP tools marked read-only, as in Codex; they ran one at a time after the others. If their server answers one call at a time, they wait for each other within its `tool_timeout_sec`.
- **`Esc` stops a turn at once, whatever tools are running.** While a command ran next to a call such as `TodoWrite`, or while the model waited for an MCP server or for what a background command prints, the turn went on for five seconds, ended in an error and lost the results its tools had returned. Each call is now cut off by itself, as in Codex. One that had finished keeps its result; for any other the model reads that you stopped it and that it may have done part of its work, where it read that the call never ran. An edit that is being made is left to finish, which takes a moment; one that has only been shown is no longer made after the stop. Calls that ran while Claude was still writing its reply go with the unfinished reply, as before. `koda exec` interrupted during such a call now ends with exit code 0, as at any other moment; it ended with 1.
- **A question the model asks along with other tool calls reaches you.** Koda often didn't show it: the model read "AskUser is handled by the inference loop." and went on without an answer. Now the calls before the question finish first and the ones after it wait for your answer, as in Codex. That includes a file read on Claude models, which could run before you were asked.
- **`bearer_token_env_var = "TOKEN=value"`, a mistake for `"TOKEN"`, no longer shows the value.** The error that the variable isn't set gave the entry whole, in Koda's log and in `/mcp`, and so did `koda mcp list`, `koda mcp get` and `/mcp verbose`; now only the name is shown. `--json` still gives the config as it is. On macOS, where `TOKEN` was set, the server got its token all the same; it now fails there too, as on Linux, and the error says to write the name alone.
- **A command in the sandbox no longer gets your proxy's address,** which may hold a password: with `HTTPS_PROXY=http://user:password@host:3128`, `env` in Plan printed it into the conversation. It has no use for it: Plan has no network, and in Auto a command goes through Koda's own proxy, which goes through yours if that needs no login. A command you let run outside the sandbox still gets the address whole, so `git push` and `npm install` go on working behind such a proxy, and so do Koda's own requests.
- **Koda's log no longer holds the password in your proxy's address.** Every session logged a warning with the whole address, which a feedback ZIP that includes the session's log takes along. A line about model requests hid the password, but not in every form of address. Both now name the variable and leave the address out. **A password logged before you update stays in the log for up to ten days,** until Koda deletes the line, and in the `koda.log` that `log_dir` writes until you delete that file.
- **Koda says so whenever failed compactions turn automatic compaction off.** After a compaction with no summary, one after a turn, or a history too large to summarize, it stopped compacting without a word.
- **Back from a sub-agent's session, the TUI shows the main session's settings as they are now,** if another window changed them meanwhile, its mode among them. A `Shift+Tab` pressed there no longer changes the mode shown for the main session.
- **The TUI says `Next: …` for text you type during a turn once the turn has it,** not before it is sent. During `/compact` and `/review`, which take none, it says that the text wasn't sent and comes back when they end; it showed `Next: …` there too.
- **An agent whose `allowed_tools` names `Grep`, `Glob` or `List` and not `Bash` can search again,** as in Claude Code. With search through the shell, the default, those tools are gone and the agent had no shell either, so one listing `Read`, `Grep` and `Glob` was given only `Read`. It now has the tools it names, as a sub-agent and with `--agent`. One that names `Bash` too searches through it, as before.
- **A background agent with a worktree of its own can't write your checkout once its session switches to Plan.** Its commands were kept from writing its worktree, but not the project it was started from, which a sub-agent's sandbox takes from its parent.
- **A call to `Grep`, `Glob` or `List` where the session searches through the shell says what to use instead** (`grep`, `find` or `ls` through `Bash`), as Claude Code's does. It said only that the tool is unknown.
- **On Linux a command in Plan can't stop your other processes.** `kill` or `pkill` in Plan's read-only sandbox reached any process of yours, a dev server say, and so did a command in Auto when Koda's proxy hadn't started. Every sandboxed command, a client's own (`command/exec`) included, now has a PID namespace of its own, as in Codex. As already in Auto, `ps` and `pgrep` list only its own processes, and a server it detaches with `setsid` is tracked and stops with the session. Where user namespaces are turned off, Koda run by root now finds that it has no sandbox, so Plan refuses commands.
- **On macOS a command can stop what it started itself,** as in Codex, and still nothing outside its sandbox. `kill $!` after starting a server with `&` got "Operation not permitted" and left it running, and with a `wait` after the `kill` the command hung until Koda's time limit. `timeout 5 make test` ran as long as `make` did and then said it had timed out.
- **Commands in the sandbox can't use `tmux` and `screen`,** and so don't reach your sessions. One that needs them asks to run outside.
- **On Linux a command in the sandbox has no capabilities when Koda runs as root,** in a container say, as when it doesn't. Nor does it share System V shared memory with your other programs any more.
- **On macOS a command connects to no Unix socket when Koda's proxy couldn't start either,** Docker's or an SSH agent's say, as when it did.
- **Commands in Auto run in a Linux container that masks `/proc`,** as Docker does, if it allows the sandbox at all. The kernel refuses a sandbox a `/proc` of its own there, and every command failed; now it sees the container's.
- **In a Linux container where Koda is the first process, a command that ended counts as ended.** Koda said that it had left processes running, and a background command never finished, so `koda exec` waited until the command's time limit.
- **What a command left running is stopped by the number Koda gives.** Koda told the model to use any PID the command had started; on Linux those count only inside the command's sandbox, so the `kill` found nothing. It now names the process group's number, which works everywhere.
- **On macOS `Bash` tells the model to find processes with `lsof`, which works in the sandbox:** what has a port, or processes by program name with their folders, among your own processes. It named `pgrep`, which can't run there since 0.8.8 ("Cannot get process list"). Nor can `pkill`, `ps` or `top`, and the description now says so.
- **More of the sandbox's refusals come with a hint on what the model can do.** Koda missed those written in lower case, as Node, Go, `zsh` and `ksh` write them, and those that `2>&1` sent to the other output. The list of what was refused, which Koda added to the output, is gone: it guessed from the words, and the command's own message says it better.
- **A command no longer shares the terminal session Koda was started in,** as in Codex, whether the model runs it in `Bash` or `Monitor` or a client does (`command/exec`). Neither does the worker that writes files. A command has no terminal unless it is started with `tty`, and then only its own. A program that asks for something on the terminal itself, a password say, now fails at once; it waited until the command's time limit. An approved `sudo` no longer goes by the password you last gave it in that terminal.

### Added

- **An agent's tool lists can name all of an MCP server's tools at once:** `github__*`, or `mcp__*` in `disallowed_tools` for every server's. Claude Code's names work too: `mcp__github`, `mcp__github__*` and `mcp__github__create_issue`. See [Naming tools](docs/src/agents.md#naming-tools).
- **Claude Sonnet 5.6 and Opus 5.6:** both run at `medium` effort unless you choose another, as in Claude Code, and take a turn's token budget. `claude-sonnet` and `claude-opus` name them when Anthropic can't be asked for the newest.
- **`koda serve --install` keeps the background server running on macOS, and `--uninstall` undoes it.** launchd starts it when you log in, and again after a crash or an update, with the `PATH` of the shell you installed it from. A server already running goes on, and the service takes over once it stops. See [Always on](docs/src/background-server.md#always-on).
- **`koda serve --managed` runs the background server under launchd, or another service manager, that keeps it running.** It never stops for being idle. It exits with 0 when it is stopped and with 75 when it made way for a newer Koda, so the service manager starts it again after an update or a crash and not after `koda serve --stop`. Where a LaunchAgent named `io.github.lijunzh.koda.serve` runs the server, `koda` and the desktop app have launchd start it rather than start one of their own. Before, the first `koda` after an update replaced a server you kept running yourself with one that stopped after ten idle minutes. Over the protocol, `serve/stop` with `forUpdate` answers `restarts: true` when the server comes back by itself.

### Changed

- **A skill's `allowed_tools` no longer blocks the tools it leaves out,** as in Claude Code, where the list only approves tools ahead of time. While a skill the model had loaded was active, Koda refused every other tool. So a skill that listed `Grep` and not `Bash` couldn't search, the built-in `create-skill` and `create-agent` among them, and one with a list written for Claude Code, such as `Bash(git *)`, couldn't use even the tools it named. Koda now ignores the field, and the built-in skills no longer have it. What asks is up to the trust mode, as before, and the sandbox holds commands. To keep the model to certain tools, use an [agent](docs/src/agents.md#choosing-tools).
- **An agent that sets both `allowed_tools` and `disallowed_tools` no longer gets a tool that is in both,** as in Claude Code: the deny list is applied first. It was ignored, so an agent that allowed and denied `Write` could write files. An agent file with no `trust` that names `Write` or `Edit` in `allowed_tools` still has it, unless the file denies it too. An `allowed_tools` that names `InvokeAgent`, `AskUser` or another tool no sub-agent gets no longer puts it in a sub-agent's list.
- **An MCP server's tool that is in both `enabled_tools` and `disabled_tools` is no longer offered,** as in Codex. With `enabled_tools` set, `disabled_tools` was ignored. A server with only one of the two set works as before.
- **An MCP server Koda starts no longer gets Koda's whole environment, exported API keys included.** As in Codex, it gets `HOME`, `PATH`, `SHELL`, `USER`, `LOGNAME`, `LANG`, `LC_ALL`, `TERM`, `TMPDIR` and `TZ`, the variables that name a file of extra certificate authorities, such as `SSL_CERT_FILE` and `NODE_EXTRA_CA_CERTS`, and what its config gives it. **A server that read anything else from your shell, such as a token, `HTTPS_PROXY`, `SSH_AUTH_SOCK` or `DISPLAY`, needs it named:** add `env_vars = ["GITHUB_TOKEN"]` to its `[mcp_servers.<name>]` table (`"envVars"` in `--mcp-config`), Codex's key, to pass the variable on, or set a value with `env`. An entry takes a name only: `"GITHUB_TOKEN=value"` passes nothing on, with a warning in the log that leaves the value out. Koda passes on what its own server was started with, which under launchd or the desktop app is almost nothing from your shell, and not a key saved with `/key`; use `env` there. The server still runs outside the sandbox, with your access to files. See [A server's environment](docs/src/mcp.md#a-servers-environment).
- **The programs that read PDFs no longer get Koda's whole environment, exported API keys included.** poppler's `pdfinfo`, `pdftoppm` and `pdftotext` parse files Koda didn't write. They now get only the variables on the list for the model's commands: `HOME`, `PATH`, the locale, the temporary folder and a few like them. A poppler that finds its own libraries by `LD_LIBRARY_PATH` no longer starts, and Koda then can't read a PDF; one set up with `FONTCONFIG_FILE` uses the default font settings. They still run outside the sandbox, with your access to files.
- **Claude Fable 5.2 runs at `medium` effort unless you choose another,** as in Claude Code now; it was `high`. It uses fewer tokens and thinks less; `--effort high`, or High in the app's menu, brings the old level back.
- **The app's model menu names models and efforts as Claude Code's does:** "Opus 5.6" instead of `claude-opus`, and Low, Medium, High, Extra and Max, with the default marked Recommended and a warning on Max. Picking "Opus 5.6" still means `claude-opus`, so you move to the next Opus as before. Over the protocol, `model/list` gives each Claude model's `displayName`, as Codex's does.
- **The model can read Koda's own manual without asking you.** `WebFetch` takes https://lijunzh.github.io/koda/ as it does the other documentation sites it knows, so a question about Koda is answered from it in `koda exec` too.

### Removed

- **The `Cargo` tool is gone: the model runs `cargo` through `Bash`, like any other command.** On an eval task that asks for a fix and a test, Claude Haiku 5.5 put the test where the project keeps its tests in 31 of 40 runs without the tool, and in 15 of 40 with it. `cargo` in `Bash` runs in the same sandbox, under `Bash`'s approval rules. A run is stopped after 2 minutes unless the model asks for more, up to 10, as for any foreground command; the tool allowed 10.

## [0.9.4] - 2026-12-21

### Added

- **`[tui] vim_mode_default = true` starts the input box in vim mode, as Codex's does:** on, in Insert mode, as Koda starts, in each session it opens (`/new`, `/resume`, `/fork`, a side conversation, a sub-agent's session) and after a reconnect. As in Codex, each session's input box is its own: `/vim` switches it in that session alone, the main session's comes back as you left it from a side conversation or a sub-agent's session, and a sub-agent's comes back as you left it when you go back to it. A session archived from elsewhere starts its box afresh as Koda hears of it, and a reconnect does too. Before, a `/vim` lasted the whole run, across every session.

- **`/rewind` lists your prompts to go back to, as Claude Code's does,** in the TUI and the app: alone, or with `Esc` twice on an empty prompt, it shows the prompts you sent in this session, newest first. `Enter` takes the one picked and every later turn out of the conversation and puts the prompt back in the input box to edit or send again; `Esc` closes the list. A goal's turns, reviews and prompts from before a compaction, which can't be rewound to, aren't listed. `/rewind` alone took the last turn out; `/rewind 1` still does, and `/rewind N` is unchanged. Only the conversation goes back: files stay as they are. In a side conversation `/rewind` is now refused, as Codex refuses its backtrack there: it could take out the question that marks where the side conversation starts.

### Changed

- **`--mode` (or `-c mode=`) given when the TUI starts holds for every session you resume later in that run,** from the sessions list or with `/resume <id>`, as Codex applies its launch flags to each resume. `koda resume --mode plan` gave it to the first session picked from the list only, and Esc on the list shown after a session couldn't be opened lost it. `/fork` keeps the mode you're in, as before.
- **A session resumed with its goal active goes on with it at once,** as Codex goes on with a thread's goal at `thread/resume`. Koda waited until a command had run there, so even `/context` started it. To rewind such a session first, stop the goal's turn with Esc. `koda exec resume` with a prompt now follows the session's active goal after the prompt, as `codex exec` does, unless the run is in Plan or has `--output-schema`; it ended with the prompt's turn. A prompt that finds the goal's turn already running joins it, as `codex exec`'s does. With `goals = false` it doesn't follow it. If no goal turn starts within 30 seconds of the last, while no background command runs, the run fails, as `codex exec`'s does.
- **Stopping a turn while the session's goal is active pauses the goal,** as Codex's TUI does: Esc, Ctrl+C or quitting with Ctrl+D during a turn in the TUI, and Stop, or Esc at an approval or the step limit, in the app. The goal stayed active, as in Claude Code, and went on after your next message; with goals now going on at resume, a later resume would have started it again by itself. `/goal resume`, or Resume in the app, goes on with it. `koda exec`'s Ctrl+C leaves the goal active, as `codex exec`'s does.

### Fixed

- **A background command's exit is always told to the model.** When a command exited while its output was still arriving, as when a process it started in a group of its own holds the output open, an idle session stopped looking in on it and never started the turn that tells the model: `koda exec` waited forever, and the TUI and the app heard of it only once they next asked the session for something, such as your next message. In that moment, too, `koda exec` could end after a turn without the one that tells the model, a goal's evaluator could judge a turn while the exit was still on its way, and the server could close a session whose last client had left, losing the exit. The session now waits for the output, up to a second after it sees the command gone, and then starts that turn.
- **A backtick or angle bracket in the query of an MCP server's address no longer lets the rest of it into an error.** The query was cut there, so a key with one in it showed past it, to you and to the model. A query now runs to the next blank or double quote, and a backtick or angle bracket the address was written in stays.
- **An MCP sign-in belongs to the server's address, as in Codex.** Tokens were stored by the server's name alone, so a name used again for another address could send the old token there. They are now stored under the name and a hash of the address (`mcp_oauth/<name>-<hash>.json`). A sign-in made before this is asked for once more; `koda mcp logout` forgets it too, for a server still in the config.
- **The app offers Sign in when a stored MCP sign-in no longer connects,** as Claude Code offers to re-authenticate; it offered only Sign out.
- **Esc at an MCP server's page request in the app declines it,** as in Codex and the TUI; it cancelled it. Esc at a form still cancels it.
- **Koda waits for a stdio MCP server to stop.** As a session closed, a server was told to stop (its input closed, as the MCP specification's stdio shutdown begins) and left to it, so Koda could exit while it was still cleaning up. Koda now waits up to two seconds for each, Codex's grace period, the servers of a session at once rather than one after another; one slower than that goes on stopping on its own. HTTP servers are let go as before, as in Codex.
- **A request that Claude's safety checks decline ends the turn with an error that says why:** the model, the policy area and the API's explanation. Koda didn't know the API's `refusal`, so a turn declined at its first request ended with nothing said, and one declined after a tool call was sent to the same model again, which the API bills in some areas, and ended with "empty response". What came back before the request was declined is now discarded, as the API asks, its tool calls included; it was kept as the answer. `koda exec` exits with an error. A compaction whose summary is declined fails and says so, in the app too, which showed every compaction as done; a fragment of the summary could replace the history. `WebSearch` and `WebFetch` say that the model declined rather than that nothing was found. Koda doesn't switch to another model by itself, which Claude Code does for some areas.
- **A declined turn's error carries Codex's `cyberPolicy` or `bioPolicy` code** for a request Claude declined in that area, so a client of `koda exec --json` or the server can tell it from other failures. Other areas say theirs in the message.
- **A goal check that fails, or that Claude declines, says so,** and the goal goes on. It was only logged.
- **A failed `/compact`, or a compaction that fails after a context overflow, says why once,** in the TUI, `koda exec` and the app; its line and its turn's error both said it.
- **The app's "Compacted … ago" no longer counts a compaction still running.**
- **Memory extraction fails on a declined answer** rather than read memories from what came before it.
- **A compaction that fails after a context overflow counts toward the three failures that turn automatic compaction off,** as one before a request does, and says so when that turns it off.
- **`--mode` works on a resume and on a fork.** `koda exec resume <id> --mode plan` ignored the flag for a session whose mode had ever been switched, so a run asked to be read-only could write; so did `koda exec fork <id> --mode plan`, and `session/resume` and `session/fork` with `{"mode": "plan"}` in their `config`. The mode named now goes with the request and wins over the session's own, as Codex's `thread/resume` takes overrides, and the session stays in it. A request that joins a session already open on the server still changes nothing.
- **A resumed session keeps its own mode, as in Codex.** The mode was stored only once it was switched: a session started in Plan by a flag, or by a config file changed since, opened in Auto, and one never switched took the mode of the window that resumed it, so looking in from Plan on a session at work in another window switched it to Plan there too. It is now stored from the start. `mode` in `config.toml` is therefore for new sessions alone: it no longer applies to resuming or forking one that was never switched. Sessions stored before this without a mode take it once, as they open.
- **`koda exec "/goal …"` in Plan says that a goal doesn't run there,** rather than wait forever, and a run in Plan no longer waits for the goal its session already has. It says so before anything opens, for a session's own Plan and for `mode = "plan"` in `config.toml` too, so no empty session or copy of a fork is left.
- **Back from a side conversation, the main session is in its own mode.** It took the side conversation's: a mode switched there carried over, and one switched during the main session's turn, applied as that turn ended, or by another window meanwhile, was undone.
- **`/fork` and `/side` take a mode you chose while the session was archived,** as opening it again takes it. The copy was in the mode the session had before.
- **After a reconnect, the TUI shows the mode the session runs in on the server,** with its other settings. A mode switched while the connection was down never reached the server, and the TUI went on showing it. A mode the server hasn't applied is now dropped, as in Codex, and the TUI says the server didn't confirm it; a prompt that set off the reconnect waits in the input box rather than run in the other mode.

## [0.9.3] - 2026-12-19

### Fixed

- **`/rewind`, `/goal`, `/context` and `/model` work right after `/resume`.** The TUI opened the chosen session on the host only with the next prompt, so `/rewind` and `/goal` failed with "no open session", `/model` too, and `/context` showed the session you had left. It now opens as soon as you choose it, as in Codex, and the one you left closes then, as `/new` closes it: with a TUI that runs its own host (`--no-daemon`, `--oss`), its background commands stop. A session that can't be opened, one another Koda process has open, leaves you where you were. As in a session opened with `koda --resume`, an active goal goes on once a command has run there, so to rewind such a session, stop its turn with Esc first. A session picked from the list takes on the mode it was last switched to, as one named by its id does; one never switched goes on in the mode you are in.
- **Leaving a side conversation no longer deletes another session.** After `/resume`, `/new`, `/fork` or `/provider` in one, Ctrl+C, or quitting, deleted the session you had gone to instead of the side conversation. Those commands and `/clear` are now refused there, as in Codex. Quitting from a sub-agent's session deleted that session, which the main one refers to; it stays.
- **Rewinding to a turn Koda started on a goal takes its message out too.** The message that started the turn was stored before the turn's start was noted, so it stayed in the history and went to the model again.
- **`koda exec --output-schema` without `--json` prints the last reply alone on stdout,** as the docs say and as `codex exec` does. Every reply went there, so one that didn't match the schema came before the JSON and broke `| jq`; the others now go to stderr. On a terminal, where both show, it is printed once.
- **The call that reformats a reply to the output schema is retried** like the turn's other calls, where one rate limit or dropped connection failed the turn.
- **Esc at an MCP server's form cancels it, and the turn goes on,** as in Codex. It stopped the turn, where the dialog said it declined the form.
- **MCP errors leave out the query of a server's address, which may hold a key.** The last error in `/mcp`, a sign-in that couldn't start, and a failed tool call or resource read, which the model also sees, could quote the address with its query, `?apiKey=` included, and where a query was already left out, a comma or a bracket in it let the rest through.
- **An MCP tool's time limit doesn't run while you answer its form,** as in Codex.
- **`koda mcp login` no longer hangs on a connection the browser opens ahead and sends nothing on,** and its page sends you back to Koda rather than say "Signed in" before the tokens are fetched.
- **One MCP server that can't list its resource templates, or never answers, no longer hides the other servers',** as in Codex.
- **An image from an MCP resource is scaled to the size a model takes,** as `Read` scales one, whether the model reads it or you name it with `@server:uri`. One that can't be read is left out with a note.
- **Rewinding a fork to a turn it copied from its source no longer empties the fork.** A turn's start was stored as the id of the session's last message, and a fork copies the turn records while its copied messages get new ids: `/rewind` in a fork (`session/revert`) to any turn that came from the source took every message out of the fork, since 0.7.8. The earlier turns still showed, and the model was sent none of them; the source was untouched. A turn's start is now a place in the session's own history (how many messages it held), which a copy keeps, as Codex's `thread/revert` cuts a thread's own rollout before the turn. Turns that 0.9.2 or earlier ran can no longer be rewound, in any session: their stored starts are ids, which are wrong in every fork those versions made.
- **Ending a session while Koda runs on stops an MCP server started through `npx` or a shell script,** not only the launcher: each server now runs in a process group of its own, as in Codex (rmcp 3.16). Ctrl+C in a terminal no longer reaches the servers directly; one that ignores its input closing can outlive Koda.
- **A saved MCP sign-in is used only with the authorization server that issued it,** which rmcp 3.16 checks. A sign-in saved by an earlier Koda to a server that doesn't name its issuer is asked for once more. One that a proxy refuses for a while doesn't lose its sign-in.

## [0.9.2] - 2026-12-12

### Fixed

- **An MCP server that connects or drops mid-session no longer makes a Claude model read the whole conversation again.** The API's search tool joined the tool list only once a server had connected, the three tools that list and read MCP resources were sent up front, and the system prompt's MCP sections were rebuilt each turn; any of them changed the start of the request and lost the prompt cache for every message. With a server configured, the resource tools are now found through tool search like the servers' own, so the tools sent up front stay the same; the system prompt keeps the MCP sections the conversation began with, and a change follows your next prompt in a note, as Codex appends its added and removed tool namespaces. The first server configured in a session that began with none still adds the search tool once, and on other models a server's tools still join the tool list.

- **Switching to Plan and back no longer makes the model read the whole conversation again, as it doesn't in Codex or Claude Code.** Plan's note was added to the system prompt on the way in and taken out on the way out; a prompt cache reuses only an identical start of a request, so both changes lost the cache for every message, on a provider and on a local server alike. The note is now a message after your prompt, and a second one says Plan ended, as Codex appends its mode's instructions and Claude Code a message on entry and on exit.
- **An edit to `AGENTS.md` mid-session reaches the next turn without rewriting the start of the conversation, as Codex and Claude Code append a changed instruction file.** The file's text opens the first user message, and an edit replaced it there, so the provider read every message again. The first message now keeps the text the conversation began with, and the new text follows your next prompt in a note saying it replaces the old; after a compaction the conversation opens with the files as they are then.
- **A skill that names its tools no longer changes the tools the model is offered.** While a skill with `allowed_tools` was active Koda sent only those tools, and all of them again at the next turn; the tool list leads every request, so each change lost the prompt cache for the whole conversation. A call outside the skill's tools is still refused, with the tools the skill allows, as before. Neither Codex nor Claude Code changes its tool list for a skill.

- **The app's Copy buttons and `/copy` copy again.** The app refused its own page every browser permission, the clipboard write that `navigator.clipboard.writeText` asks for included, so a reply's Copy, a code block's Copy, the Environment card's Copy path and Copy branch name, `/copy` and the terminal's copy on select failed without a word since 0.8.1. The page is now granted that one permission, for its own origin only; reading the clipboard and every other permission stay refused, and Cmd+V pastes without one.

## [0.9.1] - 2026-12-07

### Fixed

- **Closing a Terminal stops its shell and everything it started, every job included.** `command/exec/terminate` of a command in a terminal kills every process in the terminal's session, where it killed only its leader's process group, as Codex's `command/exec` still does. An interactive shell's job control gives each job a group of its own, and the shell itself one when it doesn't lead the session, as on Linux, where `sh -c` runs it as a child (under bwrap too): closing the app's Terminal while a command ran left the shell running for good on Linux, and a background job (`server &`) outlived the Terminal everywhere. A real terminal's close hangs up its session; the kill now reaches all of it. The likely cause of the app's `session-panes` test failing now and then in CI, whose Close Terminal can land while the shell runs `clear`.
- **Stopping a `Bash` command with a terminal stops its jobs too.** A command the model starts with `tty: true` is killed with its whole session when `TaskStop`, `kill PID`, its time limit, the end of the sub-agent that started it or the session's close stops it, where only its leader's process group was killed, as Codex still kills only the group of an exec session with a terminal. An interactive shell there (`bash -i`, or `set -m`) puts each job in a group of its own, so `bash -i -c 'server & ...'` left the server running for good once Koda had stopped the command, on macOS and Linux, under the sandbox too. A real terminal's close hangs up its whole session, as the app's Terminal's now does. Commands without a terminal still stop with their group.
- **A network request for something that isn't a host is refused, never asked about or saved, as Codex's proxy refuses what isn't one.** A command could `CONNECT *.s3.amazonaws.com`: the proxy asked about it as a host, and "don't ask again" saved it to `[sandbox.network.domains]`, where it was read back as a wildcard allowing every bucket. Now a target that isn't a host name or an IP address is refused before any rule or question, as Codex's proxy refuses what `Host::parse` won't take, and saving one fails.
- **The network proxy never connects a command to your machine or your network unless you allow it, as Codex's doesn't.** It connected to whatever address a host name resolved to: an allowed name that resolved, or was re-pointed after it was allowed, to `127.0.0.1` or a LAN address reached the services there from Koda's own process, outside the sandbox, and a "don't ask again" for `localhost` opened every loopback port to every later session. Now each address is checked when the proxy connects, as Codex's `TargetCheckedTcpConnector` does, and a loopback or private one is refused (`403`, SOCKS5 `0x02`); `localhost` or a private IP goes through only when `[sandbox.network.domains]` names it exactly, and is never asked about, as Codex's `host_blocked_with_local_binding` decides. `[sandbox] allow_local_binding` lifts both, as Codex's does.
- **No host is allowed out of the box: a sandboxed command asks the first time it reaches any host, package registries and GitHub's file downloads included, as Codex's proxy has no default domains and Claude Code's allowed domains start empty.** The proxy let `*.githubusercontent.com`, npm, PyPI, crates.io and Docker Hub through without asking. A download host carries data out too: `camo.githubusercontent.com`, GitHub's image proxy, fetches URLs an attacker signed in advance, so an injected command in Auto could spell a secret into the attacker's logs one request per character, and a registry takes a publish with credentials the injection supplies. Answer "always" once for the hosts you use, or allow them in `[sandbox.network.domains]`; a run with nobody to ask (`koda exec`) needs them there. `koda_sandbox::DEFAULT_DEV_ALLOWLIST` is gone.
- **`Write` and `Edit` write inside the sandbox, as Codex's `apply_patch` writes through its sandboxed filesystem helper.** They checked the path in Koda's process and then wrote it by name from there, outside the sandbox: a command running in the background, sandboxed but free to change the project, could replace a folder on the way with a link to `~/Library/LaunchAgents` once the check had passed, and the write followed the link out of the project. The write now runs in a worker (`koda` itself, started inside the same sandbox a command in that mode gets, without network), so the kernel refuses any path the write touches outside the folders the session may write; one worker serves a session's writes, adding under a millisecond to each on macOS. A write you approved where the sandbox keeps commands out (the notes vault before you allowed it for the session, `.git`, `.koda/agents`) runs in a sandbox widened with the file's folder and, where that still refuses, outside it without asking again, as Codex grants an approved patch its files' folders and retries it without the sandbox. With no sandbox (Linux without bwrap) the write runs in Koda's process as before, still refusing a path that is or goes through a link out of the project. A path the sandbox doesn't let a command write, such as `/var/tmp`, is now refused to `Write` too.
- **The app's Files pane keeps your edits when another file opens, and asks before saving over a change on disk, as Claude Code's warns that the file changed on disk.** Opening another file within auto save's 800 ms wait dropped what was typed last; it is now saved first. And a save waiting when the model or a command changed the file still went, writing your version over theirs, with the warning on screen; now a save goes only while the file has the text your edits were made against (the main process reads it first, as Codex's `fs/writeFile` has no condition), and the warning offers **Save**, over that version, and **Discard**, where it offered only **Reload**.
- **The app's Changes sends its comments on Cmd+Enter only with the keyboard in its pane, as Claude Code's diff view takes Cmd+Enter.** Any Cmd+Enter in the window sent them, so queueing a prompt with Cmd+Enter while a turn ran also sent the comments into that turn, and Cmd+Enter in another session's pane sent this one's.
- **The app's Browser no longer forgets the saved sign-ins when two saves of its setting come at once.** Two writes of `browser-storage.json` could interleave (two sessions opening a Browser together with Keep cookies Per session), leaving a file that couldn't be read; the next start then took the default, Until quit, and deleted every saved browser. Changes now apply one after another, and each write goes to a file of its own renamed over the old one, as Codex's `write_atomically` writes its config.
- **A sub-agent's calls are charged to the turn's token budget but leave its wrap-up and countdown to the main loop, as Codex charges a child's tokens to the root's goal and steers only the root's thread.** A blocking sub-agent read the turn's budget as its own: the one wrap-up message went to the sub-agent whose call crossed 90%, so the main model was never told and was stopped at the budget without warning; on a Claude model that paces itself the sub-agent was sent the turn's countdown, and its compaction restarted the turn's countdown, which changed the main loop's next request and lost its prompt cache. A sub-agent still stops once the budget is spent.
- **Compaction and the retry after a context overflow go with the turn's call settings, as Codex compacts and retries on the turn's context.** The summary, the overflow's retry, the after-turn compaction and `/compact` were sent with the config's settings alone: on a Claude model with tool search every deferred MCP tool went up front, so the summary missed the conversation's prompt cache and the retry was larger than the request that had overflowed; the turn's task budget was left off too.
- **A tool call left without a result stays in the conversation, answered `aborted`, as Codex's `ensure_call_outputs_present` answers it.** Loading a session dropped the reply whose call had no result, with the results of its other calls: a turn dropped after its cancel while a command ran, or a host that stopped mid-turn, left the model unaware of an edit or command that had run. Only a result whose call is gone is dropped now, as Codex's `remove_orphan_outputs` does; the history-edit log names the pass `prune_orphan_tool_results`.
- **A sub-agent the loop guard stops says so instead of returning the line beside its last tool call as its answer, as Codex returns only a reply that ended the turn.** The parent model read a note such as "Let me look once more." as the sub-agent's finished answer; it now reads that the loop guard stopped the sub-agent before it answered. The step limit still returns the last text marked partial.
- **A `/review` whose reviewer stopped before it finished says the reviewer gave no response, as Codex takes the review only from the reply that ended the reviewer's turn.** A reviewer the loop guard stopped had the line beside its last tool call, such as "Let me look once more.", recorded as its review.
- **A skill folder that is a link is loaded, as Codex and Claude Code load one.** Koda skipped every linked folder in `~/.config/koda/skills/` and `.koda/skills/` without a word, so skills kept in one repository and linked into each tool's skill folder never reached Koda. A linked folder is now followed, as Codex follows one in user and repo skill roots; a `SKILL.md` that is itself a link is still skipped, as Codex skips one.
- **The built-in skills work outside Koda's own repository.** `create-skill` and `create-agent` told the model to read examples at paths in Koda's source tree (`koda-skills/skills/…`, `koda-core/agents/explore.json`), which no other project has; `create-agent` now ships the built-in agents beside it, and `create-skill` points at the built-in skills beside it. `create-skill` also said a skill is invoked as `/<name>`; it is `$<name>`. `debug` read `settings.toml` (Koda's file is `config.toml`) and the notes folder 0.9.1 removed, tested API keys with `env` and `curl` from commands that never see them, and showed the model a literal `{{args}}`; it now asks for `/status`, reads `config.toml`, and says which checks run outside the sandbox or in your own shell. `koda-docs` listed an `acp.html` that doesn't exist and none of the desktop app's pages; it lists every page of the manual, and a test keeps it so.
- **`code-review` reviews a change the way Codex's `review-agent` does.** It reviewed the whole project, about ten files, with emoji severities; it now reviews the change you name (uncommitted, a branch from its merge base, a commit, a pull request), reports only defects the change introduces that it confirmed against the code, ranked P0 to P3, and says `No findings.` when there are none.

### Changed

- **The built-in skills' files are written to `~/.config/koda/skills/.system/`, as Codex writes its system skills to `$CODEX_HOME/skills/.system`.** Each built-in skill now has a path, in `skills/list`, in the block a `$name` mention sends and in `ActivateSkill`'s result, so the files beside it can be read; they are written again only when a new version changes them. `koda-docs` is one of them now, where the host added it in code.

### Removed

- **Koda no longer keeps notes of its own, as Codex has no memory tool: neither the model nor you can save notes for Koda to read back.** The `MemoryRead` and `MemoryWrite` tools are gone, and with them `/memory add` and `/memory global`, the client protocol's `session/memory/read`, `session/memory/add` and `session/memory/write`, the desktop app's notes editor (the Environment card's **Memory**), and the built-in `remember` skill. Requests no longer carry a block of Koda's notes, and instructions cut at their limit tell the model to `Read` the rest. Notes already saved in `~/.config/koda/memories/` (`MEMORY.md` and `<project>/MEMORY.md`) are left on disk and no longer read: move what is worth keeping into an `AGENTS.md`. Instruction files are unchanged: `AGENTS.md`, `AGENTS.override.md` and `CLAUDE.md` are read as before, `/memory` lists them, and in the desktop app `/memory` opens the session folder's file in Files. Memory from past sessions (`[memories]`, experimental and off by default) stays. See [Memory](docs/src/memory.md).

## [0.9.0] - 2026-12-06

### Added

- **Clients hear when background work starts, changes or ends, as Claude Code's SDK sends `background_tasks_changed` and `task_notification`.** `session/backgroundTerminals/changed` carries the whole `list` answer (processes, background agents with their mode, session and wait for an approval, and `waiting`) each time any of it changes, a burst sending one, to replace what the client had; `session/backgroundTerminals/agentEnded` says a background agent ended `completed`, `failed` or `stopped` as it ends, before the `changed` that drops it, where before its end reached clients only as a line in the parent's next step. The TUI's panel and the app's Background tasks follow them instead of asking: the TUI listed every second, and the app after each of its session's items and turns; each now lists once when it opens a session or reconnects. Codex has no notification for its background terminals, and tells of a sub-agent with a `subAgentActivity` item in the parent thread.
- **A client that joins a session learns what runs, and can read a running sub-agent's turn so far, as Claude Code sends its live set to a host that initializes again.** Right after `session/resume` of an open session answers, the joiner is sent `session/backgroundTerminals/changed`, so a window that comes back shows the background agents and commands at once. `session/read` of a running sub-agent's session now has its turn's items so far, the open ones included (a reply with its text so far, a call waiting on an approval), as reading an open session does; it had only what the store had, without them. A client that comes late reads it so and follows the rest live, as Codex's TUI backfills a child thread with `thread/read`; neither peer replays a child's history to a late client.

- **Background agents cut off when the server stops go on in the next one, as Claude Code carries a session's background agents over to its next process and Codex's daemon continues the turns its restart interrupted.** A `koda serve` that stops (making way for an update, or stopped) with background agents or commands still running records them with their session; the next server opens each such session as it starts, with no client, and continues each agent in its own conversation under the same id, told Codex's words: "The server restarted and interrupted the previous turn. Continue the unfinished work from the saved conversation. Check the current state before repeating actions that may already have completed." Its finish is told to the model as any background agent's, and the session closes once nothing goes on. A continued agent runs in the mode its calls ran in, never wider, and follows a later stricter switch of the session as any background agent; one whose session now opens in a stricter mode than it ran in isn't continued, as Codex's recovery won't run under a changed permission profile; unlike Codex, the model is told, and `SendMessage` to the agent's id continues it. Background commands can't move between processes: the model is told at its next step that they were stopped. The TUI without the server (`--no-daemon`) does the same when a session it had open is resumed.
- **A network request can allow its host for good, as Claude Code's "Yes, and don't ask again".** The request proposes Codex's network policy amendments (`proposedNetworkPolicyAmendments`), and `applyNetworkPolicyAmendment` saves the host to `[sandbox.network.domains]` in `config.toml`; every session running stops asking about it, and later ones read it from the file. In the app, **Yes** lets the host through for the session and **Yes, and don't ask again for `github.com`** saves it; in the TUI, `a`. **Settings > Network** lists the hosts allowed or refused for good, with Remove. Before, `git push` and `gh` asked in every new session unless the host was written into the file by hand.
- **The desktop app runs the commands it had left to the TUI.** `/model <name>` sets the session's model and saves it as the default, as Claude Code's does; `/memory add <note>` and `/memory global <note>` save a note, as the TUI's; `/agents` lists the sub-agents the model can call, by where they're defined, as Claude Code's; `/resume <id>` opens a session (a shortened id works), `/resume delete <id>` deletes one after the system's dialog, and `/resume` alone opens the sidebar's search; `/diff commit` asks the model for a commit message for the uncommitted changes.
- **The desktop app's model menu saves the model as the default for new sessions, as Codex's `/model` and Koda's TUI picker do.** Picking a model or an effort, in a session or on the new-session page, writes `model_provider`, `model` and `model_reasoning_effort` to `config.toml`; a model picked from another provider opens a new session on it and saves it too. `state/read` gives the saved model, so the new-session page shows it at once. When a `-c` value given to this run wins over the file, the app says so.
- **The desktop app queues a prompt while a turn runs, as Claude Code's does with ⌘↩.** Enter still adds to the running turn; ⌘↩ holds the prompt above the box, ↑ in an empty box takes the newest back to edit, and × removes one. Each goes out as its own turn once the one before completes, as Codex's and the TUI's Tab queue does; a turn stopped or failed gives them all back to the box.
- **The desktop app's prompt box recalls earlier prompts, as Claude Code's does.** ↑ on the first line steps back through what was typed and ↓ on the last steps forward, back to what was being typed; Ctrl+R searches it, newest first. It is Koda's `history.jsonl`, the TUI's and Codex's record, so prompts typed in the TUI come up in the app and the other way round. The new-session page has it too.
- **`shutdown_grace_secs` in `config.toml` sets how long the shared server, making way for an update, waits for background work, as Codex's daemon's `shutdownGraceSeconds`.** A server asked to wait for its working sessions before an update waits for running turns as long as they take, and for background agents and commands up to this many seconds (60 when unset, Codex's default), after which the agents go on in the new server. It takes 0 to 300, as Codex does: 0 stops as soon as the turns have ended, and a value past 300 stops `koda serve` from starting with a message saying so, as Codex refuses the setting. The server reads it when it starts, from `config.toml` (what a server the TUI or the app starts reads) or `-c shutdown_grace_secs=N` on a `koda serve` run by hand; as in Codex, no request sets it, and `serve/stop`, the one message two versions of Koda must both take, is unchanged.

### Changed

- **A running background agent follows its session into a stricter mode, as Claude Code's agent-team teammates run in the lead's current mode.** An agent started with `run_in_background` kept the mode of the turn that started it, so after you switched the session from Auto to Plan (Shift+Tab, `/mode`, the app's mode menu or `session/settings/update`) it went on writing files and running commands with Auto's approvals and sandbox. Now each of its tool calls runs in the stricter of its own trust (its declared trust clamped to the mode it started in) and the session's mode at that call: its next `Write` is refused as in Plan, its next command runs read-only, and a call waiting for your approval is judged again when you answer. A switch back to Auto returns it to its own trust and no further, so an agent declared Plan stays Plan; a call already running finishes as it started, and `SendMessage` continues a finished agent in the session's mode of that time. `session/backgroundTerminals/list` gives each agent's `mode`, and the TUI's background panel and the app's Background tasks show it. This departs from Codex, whose child keeps the approval policy and sandbox it was spawned with: switching to Plan should stop everything in the session from writing, and following only a stricter mode can't give an agent more than it was started with. See [Sub-agent inheritance](docs/src/sandbox.md#sub-agent-inheritance).

### Fixed

- **`session/resume` of a sub-agent's session is refused while the session that runs it is open.** It opened the sub-agent's session as a session of its own beside the run going on in its parent: a second engine on the same history, which marked the running turn interrupted as it opened, gave the sub-agent's session every tool (sub-agents included), and whose messages went to the parent's clients, not to the client that opened it. A sub-agent's session is read with `session/read` and steered with `turn/steer` while its parent is open, as Claude Code continues a sub-agent only through the agent that started it; once the parent has closed, it opens as any stored session.
- **`koda serve --stdio` refuses `serve/stop` with what to do instead: close stdin.** Its error said the host ran in the client's process, which isn't so over stdio. It now says `serve/stop` is for the shared server on a socket and that over stdio the client closes stdin to stop Koda, as Codex's stdio app-server, which has one client and no stop request, ends when stdin closes. Still refused: draining for an update is the shared server's.
- **The TUI draws requests made together once, and its frame scheduler reads the clock it sleeps on.** Its scheduler stamped requests with the system clock but slept on tokio's, which tests pause, so on a slow machine an immediate frame could miss its wait (a CI flake on macOS); and `select!` could draw for the first of several requests made together and again, a frame later, for the rest. It now uses tokio's clock and folds in every queued request before a deadline fires.
- **A server reads the user's instructions, skills, agents, notes and worktrees from its own folder, as Codex reads them from its `codex_home`.** They came from the environment's config folder at load time, ignoring the folder the server was started with. Every real setup passes the same folder, so nothing changes in use; Koda's own server and client tests, which start a server on a scratch folder, read the developer's real `AGENTS.md` and leaked it into their fake model's requests. The app's sandboxed Terminal also reads `allow_local_binding` from the server's own config file.
- **An update waits for a session's background agents and commands, as Claude Code's supervisor doesn't interrupt a working session when it moves sessions to an update and Codex's daemon drains within its grace.** After `brew upgrade koda`, the TUI or the app asks the older server to make way, and it waited only for running turns and waiting requests: a session whose only work was a background agent or command counted as idle, so the server stopped at once and the agent was cut off mid-run, its finish never told to the model. A session with background work running, or a finish still to be told, now counts as working, asked of the session as before closing one nobody views: the TUI and the app say how many sessions are working and ask whether to wait or restart now, and waiting gives background work up to a minute (Codex's `shutdownGraceSeconds` default; `shutdown_grace_secs` sets it), while running turns are still waited for as long as they take. A server from before this release still counts only turns.
- **A session's commands can't write `.koda/agents` or `.koda/skills`, or make a missing `.koda`, as Codex keeps `.codex` read-only in its workspace, missing or not.** Both sandboxes write-protected the two folders before the session's own rules, and every session's policy then made the whole project writable, so the later rule won: in Auto, a command could add an agent definition or a skill, which the next session loads with whatever tools and instructions it names (the order once fixed for `.git/config`). The two folders are now on the session's write-deny list, which both backends apply after the project, and on Linux bwrap binds them read-only after the policy's binds. And on macOS, a project with no `.koda` gets none from a command, as Codex's `protect_missing_dot_codex`: `.koda` made as a link to a writable folder, or a folder renamed into place, held agents where no rule named them. Making `.koda` is left to the person, or the Write tool, which asks; on Linux Koda makes the two folders before each command, outside a shared temp folder such as `/tmp` itself.
- **On macOS a command can't move a writable root away and back, as Codex's Seatbelt profile keeps every writable root in place.** The profile refused to rename the folders above `.git` and `.koda` only inside the project, so the notes vault, writable in Auto once allowed with its `.git` read-only, could be moved: `mv` the vault into `/tmp`, write a hook into its `.git/hooks` there, where the deny no longer named it, and `mv` it back, and the vault's next commit would run the hook outside any sandbox. Every writable root (the project, the vault or another `allow_write` root, `/tmp` and `$TMPDIR`) now can't be renamed or removed, as Codex's `root_anchor_denies`, and nor can any folder between one and a protected path inside it (`.git`, `.koda/agents`, `.koda/skills`), as Codex protects the ancestors of its read-only paths in each root. Files and folders in the roots are created, changed and renamed as before. Linux was not affected: there each writable root is a mount point, which the kernel won't rename.
- **A load the desktop app's window refuses no longer closes every pane, and a file or link dropped outside the prompt box does nothing, as Claude Code's desktop app takes dropped files in its prompt box.** The clear-out for a page that reloads or crashes (below) ran as soon as a main-frame load started, and Electron reports the start before `will-navigate`, where the window refuses any address but the app's own; so a load it refused, a link or a page script sending the window to a web address, closed every Browser page, Terminal shell, file watch, side chat and popped-out window of a page that stayed, leaving its panes dead. The main process now lets go when a main-frame load commits (`did-navigate`), as a DevTools reload and **Open again** after a crash do, and still when the page's process ends. The page also cancels a drag of a file or link that nothing in it takes: only the prompt box attaches files, text dragged into a text field goes in it, and elsewhere a drop does nothing (Electron already loads nothing dropped; the page no longer rests on that alone).
- **Each session in the desktop app keeps its own side panel, Terminal shell, Browser page, side chat, unsaved Files edits and Changes comments when you switch to another session and back, as Claude Code's panes are each session's own.** A pane makes its view again for each session it shows, so opening another session in it took every side pane away: a second later the Terminal's shell was closed, with a running dev server and its scrollback; the Browser's page was closed; the side chat was deleted, its answers and what was typed in it gone; Files dropped its open file and edits not yet saved; Changes dropped its line comments not yet sent; a popped-out pane's window closed; and coming back showed the side panel closed, with no tabs. Each session's panel (its tabs, the one in front, a minimized or popped-out pane, shown or hidden, expanded) is now kept while it is off screen, as its prompt box is. Its shell runs on, its output kept for the pane drawn next, and its page is kept hidden, never drawn over the session on screen; coming back shows both as they were. The side chat is kept too, with its fork open on the server, a turn that runs meanwhile, and what is typed or queued in its box; Files keeps the open file with its edits (an auto save already waiting still goes, once, and a file that changed on disk while the pane wasn't drawn says so); Changes keeps its comments. A shell, page or side chat closes only when its tab closes, when its session is archived or deleted (here or by another client), when the window's page loads again, or when the app quits; the main process's connection still owns the shells, as Codex ties a `command/exec` process to its connection, not to a thread. A popped-out Terminal or Files stays open while another session is shown; Changes, drawn from the session's conversation, goes back in the session's panel. There is no cap on the sessions kept: Claude Code's docs name none, and a shell left running is yours to close.
- **Hiding the desktop app's side panel keeps its panes, as Claude Code's desktop app keeps a minimized pane running with its panel hidden.** The panel was drawn only while shown or while a pane was minimized or popped out, so Hide (or ⌘.) with only tabs open took every pane away: a second later the Terminal's shell was closed, with a running `npm run dev` and its scrollback; the Browser's page was closed; and the side chat's draft and queue, Changes' line comments and unsaved Files edits were lost. The panel now stays drawn, out of sight, while any pane is open, and the Browser's page steps aside as it does for a tab in front of it; showing the panel brings each pane back as it was.
- **A fork of a worktree session keeps the worktree it shares when its source is archived, as Claude Code keeps a worktree another session is still in.** A fork or side chat made by id opens in its source's folder, which for a worktree session is the source's own worktree, and archiving the source removed it: a clean one went at once from under the open fork, whose tools then failed and whose resume was refused ("no longer exists"); one with changes the fork had made was refused as the source's "uncommitted changes", and **Archive anyway** deleted them. Now a worktree stays while another session that isn't archived (a fork, not a sub-agent's session or a side chat) works in it: archiving or deleting the source leaves it, changes and all, to the newest such session, and archiving the last one checks it and removes it as before, every session recorded in it then opening in the repository. A side chat doesn't hold the worktree: archiving its source closes it before the worktree goes. Codex doesn't remove worktrees on archive at all; Koda keeps removing them, as Claude Code's app does.
- **A session nobody is viewing stays open while its background agents and commands run, or a request of it waits, as Codex keeps a thread that is active or whose agent is running.** The shared server closed a session a minute after its last client left if no turn was running, and since the fix that stops a closing session's background work, that stopped a background agent the user had left running: switching to another session in the desktop app unsubscribes the one left, so a minute later its agent was stopped mid-run, its edits half made and its finish never told to the model, and an approval it was waiting on was withdrawn. Its background commands were killed too. A session now counts as idle only with no running turn, no request waiting for an answer, and, asked of the session when the minute is up, no background agent or command running and no finished one still to be told to the model; with work running it stays and is looked at again a minute later, and the minute counts from when the last of it ended. Closing, deleting or archiving a session, and stopping the server, still stop its background work.
- **`[sandbox] allow_local_binding` holds in every mode and in the desktop app's Terminal, as Codex's commands take it from their config whatever the sandbox mode.** Since it became each session's setting (in this release), two paths built a sandbox from the mode alone, which always said no: a command run in a mode other than the one the session's tools were built with (a session opened in the config file's mode and switched with Shift+Tab, `/mode` or the app's menu, or `koda exec --mode` on a shared server), and the app's sandboxed Terminal. A command there couldn't reach a local server or the one its own test started. A command in another mode now keeps the session's setting, and the Terminal reads it from the config file as each shell starts, as a session opened then would.
- **The desktop app's sandboxed Terminal has no network, as it says and as Codex's `command/exec` runs without network unless the config grants it.** Its shell was given an Auto session's sandbox policy, whose network goes through the session's proxy; with no session and so no proxy, the sandbox left the network open on macOS, so the shell could reach any host and every local port while its first line said "no network". It now runs offline: writes in the session's folder and the temporary folders, nothing over the network. **Open outside the sandbox…** is the way to a shell with network.
- **A sub-agent that declares Plan works as in Plan in an Auto session, as a Codex child's turns run under its own config's approval and sandbox policy.** An agent with `"trust": "plan"`, the built-in `explore` among them, had its tools and sandbox built for Plan, but its loop ran in the session's mode: in an Auto session its `Write` and `Edit` went through without asking, and each command ran under a fresh Auto sandbox, which dropped the read-only, offline policy composed for it and the parent's denies. Parallel `explore` agents share the project without worktrees on the promise that they can't write. A sub-agent's loop now runs in its own trust, clamped to the parent's mode, blocking or in the background; a command run in another mode than its tools were built for only narrows a sub-agent's composed policy; and a sub-agent's policy is composed over the parent's in the mode the parent runs in, so a session built for Plan and switched to Auto no longer hands its Auto agents a read-only sandbox.
- **In the desktop app, Esc answers a waiting card only from the card's own pane, as keys in Claude Code's split view go to the pane in focus.** The cards took every Esc in the window before anything else saw it, so with a card up, Esc meant for a menu, Find, Rename, the / or @ list, the "No, and tell Koda…" box or the other pane of a split stopped the turn, skipped the question or stopped at the loop cap, and what you meant to close stayed open; the question's Cmd+Enter did the same. Now a menu, list, dialog or text field that takes the key wins, and the card answers Esc pressed in its pane's prompt box (where focus is when it comes up) or on the card itself; Esc in the feedback box goes back to the choices. A popped-out side chat's card hears its own window's keys.
- **The desktop app's "Yes, and don't ask again" on a network request saves the host, as Codex's `applyNetworkPolicyAmendment` does.** The app's main process, which checks every answer before it goes to the server, knew only the plain decisions and the feedback one, so it refused the amendment as "not a decision": nothing was saved and the request kept waiting. It now lets the amendment through when it is one the request proposed (the same host and allow or deny), and still refuses one for another host or action, or for a request that proposed none, since the server takes an amendment's allow as a yes for the session.
- **A TUI reconnect while a sub-agent's session is open keeps that session, as Codex's TUI deletes only the side chats it forks.** Losing the connection to the shared server (it restarted or the connection dropped) took the open view for a side conversation and sent `session/delete` for it, so a sub-agent's session viewed from the panel was deleted from the server, and the main session's records pointed at nothing. Reconnecting now steps out of the view the way Ctrl+C does: back in the main session, the agent's session kept, and the TUI says so; a side conversation's fork is still deleted.
- **The desktop app keeps a session's draft and queued prompts when you switch to another session and back, as Claude Code's desktop app does.** The prompt box held what was typed, attached and queued with ⌘↩, and a pane makes its prompt box again for each session it shows, so clicking another session in the sidebar threw them away: a prompt queued while a turn ran was never sent, the draft was gone, and nothing said so. They are now kept per session while it is off screen, a queued prompt goes to its own session when that session's turn completes even while another session is on screen (a stopped or failed turn gives the queue back to the box, as on screen), and a deleted or archived session's are dropped.
- **The desktop app's menu bar has no Reload, as Claude Code's desktop app's has none, and a page that loads again or crashes leaves nothing behind.** The app set no menu, so Electron's default stayed, with View > Reload (⌘R) and Force Reload. Reloading the page didn't let go of what the main process held for it: Browser pages stayed drawn over the new page, and since the page counts its Browser ids from 1 again, a new Browser pane could take another session's page, address and cookies; Terminal shells kept running; file watches leaked; and a crashed page left a blank window. The menu now has the app menu, File, Edit (so text fields keep Undo, Copy and Paste), View's zoom and full screen, Window and Help, with Toggle Developer Tools only in a development build. When a new page loads in its place or its process ends, every Browser page, terminal, file watch, side chat and popped-out pane it opened is closed; a crash asks to open the window again; and a Browser id open for one session is refused to another.
- **A fork or side chat opens in its source session's folder, as Codex's `thread/fork` takes the source thread's cwd.** `session/fork` without a `cwd` opened the copy in the server's folder, and the desktop app starts its server in the home folder and forks by id alone, so every app fork and side chat ran in `$HOME`: another folder's `AGENTS.md`, file tools and the Auto sandbox's writable root at `$HOME`, and the fork listed under `$HOME`. The TUI's `/fork` and `/side` and `koda exec fork` sent no `cwd` either. Without one the copy now opens where the source was recorded, a worktree session's copy in the same worktree; a source whose folder is gone is refused, as `session/resume` refuses it, and one too old to record a folder still opens in the server's.
- **A session's background agents and commands stop when it closes, as Codex's thread shutdown closes its spawned agents and terminates its background terminals.** Closing a session (no client left, `session/delete`, `session/archive`, or the server stopping) left a background agent's run going: the run held the agents' table and the session's sink, so nothing stopped it, and it finished unseen, editing the folder and using the model; the reopened session didn't list it, and an approval it asked after the session was deleted waited forever. The background commands could live on with it. The session now stops every agent as it closes, waits up to two seconds for their runs to end (each one's turn is stored as interrupted, and an approval it was waiting on is withdrawn) and stops any still going where it stands, then kills its background commands; a delete or archive goes ahead only after that. A session cut off or failing does the same without the wait.
- **Archiving a worktree session keeps the commits made in it, as Claude Code counts a worktree's new commits as work before removing it.** A session's worktree is a detached checkout, so a commit made there is on no branch. Archiving looked only at `git status`, found nothing to lose and removed the checkout with `git worktree remove --force`, leaving the commits for git's next gc; the refusal for uncommitted changes even said to commit them, which led straight there. Commits that no branch, remote branch or tag holds now count as work: archiving is refused unless the client asks to discard (the app's **Archive anyway**), and the message, the error's `data` (`commitsOnNoBranch`) and the app's dialog say how to keep them: `git switch -c <name>` in the worktree, then commit. The check runs again once the session has closed, so what a turn wrote as it stopped counts too, and the checkout is removed with `--force` only when discarding. Koda doesn't make the branch itself: its worktrees stay detached, as Codex's are, and neither peer branches a worktree's work on archive.
- **A session's sandbox network settings stay in that session, as each Codex thread's sandbox comes from its own config.** `[sandbox] allow_local_binding` and `[sandbox.network.domains]` were held once for the whole process and set again by each session opened, so in one `koda serve` (the desktop app's) two sessions opening together could swap them: a session could start with the other's local ports or allowed hosts, and a sub-agent took the setting of whichever session opened last rather than its own session's. Each session now keeps the values it opened with, and a sub-agent has its parent's. And "don't ask again" on a network request saves the file's own hosts with the new one, no longer the hosts a session's `config` map or `-c` added for that session or run.
- **A sub-agent's session reports its context window in its token usage, as each Codex thread's does.** It was always `null`, so no client (the app's meter, koda-evals) could see a sub-agent running on a smaller window than its session, as every named sub-agent on a Qwen model did up to 0.8.9.
- **A named sub-agent starts from the session's settings, as Codex's sub-agents start from their parent's config.** It was built from its agent file and Koda's defaults, so it lost everything the config file and the session set: the auto-compact limit, `post_turn_compact_percent`, developer instructions, the notes vault (whose writes ask first), `shell_search`, `commit_attribution`, input modalities, retries and the stream timeout, a pinned `model_context_window`, and the reasoning effort. It is now the session's config with the agent file laid over it: the persona, and only the model settings the file names. An agent naming another provider or model gets that model's settings and asks its server for the window. Found in the harness coverage review after the 0.8.9 manual tests.
- **A session keeps its reasoning effort when resumed or forked, as Codex's `thread/resume` keeps a thread's.** The effort set with `/effort` or the app's menu was dropped: a resumed session, a fork and a side conversation (a fork) went back to the config file's. It is kept with the session and comes back on resume, unless the client names another model or the run passes `--effort`.
- **A model switch takes the new model's output cap.** The cap the provider reported for the old model stayed (the new model's report filled it only when empty), so a switch from Haiku 5.5 (128,000) to a model that takes 64,000 would ask for too much; a cap an agent file pins still stays. And a test now answers LM Studio's window probe as the server does, checking the reported window reaches the session and its sub-agents (it fails on 0.8.9's 32,000 sub-agent window).
- **A sub-agent on the session's model gets the context window its provider reported, as Codex's sub-agents share their parent's model info.** A named sub-agent (`explore`, `task`, an agent file) kept the window Koda's table guesses from the model's name instead: 32,000 for any Qwen model, against the 262,144 LM Studio reports for Qwen3.8 Flash-Next, so an explore run compacted every two or three steps, each compaction taking minutes on the local model, and a long task was refused outright. It now takes the parent's window, output cap and image support when it runs the same model at the same endpoint; a window its agent file pins stays, and an agent on another model asks its own provider, as the main session does. Found in the 0.8.9 manual tests.
- **Back in the main session from a running sub-agent, the TUI's `↓` finds it again.** The TUI stopped following the main turn to open the agent's session, which dropped the turn's sub-agent rows, and nothing rebuilt them on the way back, so the panel was empty while the agent ran; a session opened or a side conversation left mid-turn had the same gap. Following a turn already running now rebuilds the rows from the server, as Codex's TUI backfills its agent list from `thread/loaded/list` on a switch. For that, `session/list` and `session/read` give a sub-agent's session `agentRole` (Codex's `Thread.agentRole`) and `status` `active` while its run goes on; it read as `notLoaded`. Found in the 0.8.9 manual tests.
- **A summary request answered with a tool call is asked for again as text, instead of dropping the older history behind "(no summary available)".** The summary request keeps the conversation's tools so a server's prompt cache holds, but nothing stopped the model calling one, and Qwen through LM Studio did: the reply had no text, or only a line leading up to the call, so the compaction stored the marker, or that line as the summary, in place of the older history. The request now bars tool calls (`tool_choice: none`, which llama.cpp and OpenAI-compatible servers apply without changing the cached prompt); on Anthropic, where a change of `tool_choice` loses the cached messages, the instruction alone asks. And whatever leaves the conversation's reply without a summary, the older history is sent as text once more before the marker. A `/compact` or post-turn compaction that still stores the marker now counts toward the three failures that stop auto-compaction; it reset the count instead, so a model that never summarized was asked again every turn.
- **Esc during a compaction stops it at once and stops the model server too, as Codex's compaction samples on the turn's cancellation and its stream reader returns once nobody reads.** A compaction before a model call or after a context overflow ignored Esc, so the turn ended only when it was dropped after the 5-second grace period; and a stream dropped there, or in `/compact` or the compaction after a turn, kept reading in the background, so LM Studio went on generating the summary up to its cap (tens of thousands of tokens, minutes on its one slot) while the next prompt waited. Esc now ends the compaction and the turn straight away, the history as it was, and a stream nobody reads any more, on any provider, closes its connection, which tells the server to stop.

## [0.8.9] - 2026-12-05

### Added

- **Where a session compacts can be set, as Codex's `model_auto_compact_token_limit` and Claude Code's "Auto-compact at".** In `config.toml`, a number of tokens at which a request compacts, never past 90% of the window (unset: Koda's 85%). The desktop app's Context card sets it: Auto, the whole window, and the three steps below it, with those at or under what is used marked "Would compact now". Open sessions take a change at once, or when their turn ends. See [Context](docs/src/context.md).
- **The Context card says how much is left before Koda compacts, and when it last did, as Claude Code's.** "370K until auto-compact" sits beside Compact session (Koda compacts at 85% of the window), and "Compacted 4 hours ago" under it once the session has compacted.
- **A file path in the conversation opens the file in Files, as in Claude Code's desktop app.** Inline code or a link in a reply that names a file of the session's folder (`src/main.ts`, `src/main.ts:42`, an absolute path inside the folder, a dotfile) is a link; clicking it opens the side panel's Files pane on that file. Commands, URLs, globs, versions and paths outside the folder stay plain text. The line number isn't jumped to yet.

### Fixed

- **The side panel offers Plan and Background tasks once the session has something to show in them, as Claude Code's does.** They were always in the "+" menu and the empty panel's list; a pane already open stays open.
- **The desktop app's conversation, prompt box and panes look like Claude Code's.** Measured against a capture of its window: the conversation's text is 15 pixels on 21-pixel lines and a reply wraps at Claude's width, with inline code in a light pill; the prompt box is Claude's one-row pill with "+" and a return-arrow send inside it, growing with the text (it was a fixed three-row box with "+" under it); the sidebar's icons are in the text's colour. In the side panel, a pane's own buttons are in the pane, as Claude's (the Browser's "⋯" ends its address row, and Files has a toolbar with Collapse all, the tree and "⋯"), tabs stay on one line, and an empty Changes, Plan or Background tasks pane says what would show there and how, as Claude's Changes does ("No changes to show" over a grey line). Background tasks are Claude's filled rows, and the Changes and Files toolbars are 40 pixels, with what Changes compares in a grey pill.
- **The desktop app's Browser and Files panes, the tab in front and the title row at Claude Code's sizes,** measured against a capture of its window. Browser: Back and Forward are arrows and Reload a circular arrow at Claude's size and grey (they were small, light chevrons and a text glyph), and the address field is filled and borderless. Files: a folder in the tree is its chevron alone and a file its icon in the chevron's place, and the filter is filled with a search icon. An empty pane's picture is Claude's size, light and thin. The tab in front is a white pill, and the title row is 44 pixels with the window's buttons centred in it.
- **`Ctrl+C` in a running sub-agent's session returns to the main session, as it does once the agent has finished.** Opened from the TUI's sub-agents panel while the agent ran, `Ctrl+C` on the empty prompt stopped the agent, as `Esc` does, so there was no way back short of stopping it. It now goes back and leaves the agent and the main turn running; `Esc` still stops the agent.
- **The desktop app's side panel runs the window's full height beside the title bar, as Claude Code's does.** The session's title bar spanned the side panel too, which started below it. The title bar now covers only the conversation (and the details beside it), one row high with the title alone, as Claude Code's (the folder is the sidebar group's and the Environment card's, and its full path shows on hovering the title); the side panel reaches the top of the window with its tab row level with the title, and its own Hide at the end of that row replaces the title bar's side panel button while it's open.
- **The desktop app's network approval names the host its "don't ask again" covers, as the TUI does.** A command reaching a host off the allowed list offered "Yes, and don't ask again for `this session`", with no host and "this session" set as code. It now reads "Yes, and don't ask again for `github.com` this session"; a command prefix or the notes vault is named as before, and "this session" alone is plain words.

## [0.8.8] - 2026-12-04

### Added

- **A suggested next prompt in the desktop app, as Claude Code's prompt suggestions.** After Koda replies, the empty prompt box shows what you may type next in gray; Tab or → puts it in the box, and Enter alone doesn't send it. The server asks the session's model in one short request after the turn, on the turn's own conversation so the provider's prompt cache covers it, and sends `session/promptSuggestion` after `turn/completed`; a new turn drops it. On by default; **Prompt suggestions** in Settings > Conversation, or `prompt_suggestions = false`, turns it off for sessions that start or resume after. Not for terminal UI sessions, side chats or sub-agents. See [A suggested prompt](docs/src/desktop-conversation.md#a-suggested-prompt).
- **Pop a pane out of the desktop app's side panel into its own window, as in Claude Code's app.** Changes, Files and the Terminal pop out to a window of their own, to work across screens, while the conversation goes on in the main window; the Terminal keeps its shell and what it printed. **Dock**, or closing the window, puts the pane back in the panel. See [The side panel](docs/src/desktop-conversation.md#the-side-panel-and-the-activity-panel).
- **Arrange the desktop app's side panel as in Claude Code's app.** Drag a tab to move it, drag the panel's left edge to resize it (kept for the next run), and **Minimize** the Terminal, Browser or a side chat to a corner of the conversation, where it keeps running, moves to another corner by its header, resizes from its inner corner, and goes back with **Expand**. See [The side panel](docs/src/desktop-conversation.md#the-side-panel-and-the-activity-panel).
- **Find in the conversation (Cmd+F) in the desktop app, as in Codex's app.** With the keyboard in a session's conversation or prompt, Cmd+F opens a find bar over it: it marks every match, says which of how many, Enter and Shift+Enter (or its arrows) move between them, Esc closes it. With the keyboard in a side pane, Changes and Terminal find in themselves as before. See [The conversation](docs/src/desktop-conversation.md).
- **Thumbnails of attached images in the desktop app, as in Claude Code's and Codex's apps.** An image's chip, above the prompt and with the sent message, shows a small picture of it instead of an icon. The main process makes it, only of an image the page may attach. See [The conversation](docs/src/desktop-conversation.md).
- **A worktree from the desktop app, and archiving removes a session's worktree.** A new session's **Worktree** toggle, beside its folder in a git repository as in Claude Code's app, starts it in a checkout of its own: the detached copy `koda --worktree` makes, which `session/start` now makes with `"worktree": true`. Archiving a session removes its own worktree, `koda --worktree`'s included, as Claude Code's app does: at once with no uncommitted changes, else only after the app's "Archive anyway" (`discardWorktreeChanges`); `koda archive` and the TUI's `/archive` refuse one with changes, saying so. Brought back, the session works in the repository's folder. See [Sessions](docs/src/desktop-sessions.md).
- **`/review` in the desktop app gives a Code review card, as in Claude Code's app.** `/review [branch | commit | instructions]` runs in the app as in the TUI, and the findings come as a **Code review** card with the reviewer's verdict, grouped by file. **Walk through in changes** shows each finding under its line in Changes, with **Fix this one** and **Dismiss**; **Apply fixes** asks Koda to fix every finding still open. Fixes are ordinary prompts, so the session's mode applies. See [Reviewing changes](docs/src/desktop-changes.md).
- **Sub-agents in the desktop app's Background tasks, each opening in a Sub-agent pane, as in Claude Code's app.** Background tasks lists the sub-agents running beside the server's background work. A row opens the agent's own session, followed live, with **Stop** and a box whose text reaches the agent at its next step. `turn/steer` and `turn/interrupt` now reach a running sub-agent's session, as Codex's reach a child thread, and interrupting stops that sub-agent alone. See [The side panel](docs/src/desktop-conversation.md#the-side-panel-and-the-activity-panel).
- **A Plan pane in the desktop app, as Claude Code's.** Plan mode's proposed plan opens the **Plan** pane once per plan, with the TUI's question, **Implement this plan?** **Yes, implement it** switches to Auto, after the usual system dialog, and sends "Implement the plan."; replying in the prompt box keeps planning. While a turn runs, the pane also shows its checklist. See [The side panel](docs/src/desktop-conversation.md#the-side-panel-and-the-activity-panel).
- **`/rewind` in the desktop app, with a picker of your prompts.** `/rewind N` takes the last N turns out, as in the TUI, and `/rewind` alone lists the session's prompts, says how many later turns go with the one you pick, and asks first; the earliest prompt taken out goes back in the box. Files stay as they are. Every client of the session now hears `session/reverted`, as Codex's clients hear `thread/reverted`, and reads the session again. See [`/rewind`](docs/src/commands.md#rewind-n).
- **Instructions and Memory on the desktop app's Environment card, as in Claude Code's app.** **Instructions** opens the folder's `AGENTS.md` or `CLAUDE.md` in Files, and **Draft for me**, when there is none, sends `/init`'s prompt. **Memory** edits Koda's notes for this project or for all projects, saved through the new `session/memory/write` (a recorded deviation: Codex has no memory editing). `/memory` and `/init` work in the app as in the TUI. See [The side panel and the Activity panel](docs/src/desktop-conversation.md#the-side-panel-and-the-activity-panel).
- **`/mcp` in the desktop app opens an MCP servers dialog, as in Claude Code's app.** Each server shows its state (Connected, Starting…, Failed to connect with the reason, Not started), with **View details**, **Reconnect**, **Sign in** for an HTTP server without credentials, and **Sign out**. `/mcp verbose` and `/mcp reconnect` work as in the TUI. Sign-in goes through the app's main process, which opens only a web address the server returns. The Activity panel's MCP card is gone. See [`/mcp`](docs/src/commands.md#mcp).
- **API keys in the desktop app's Settings, and Cmd+/ for the shortcuts.** **Settings › API keys** lists each provider that takes a key, and Brave Search for `WebSearch`, with **Set key** or **Replace**, and **Remove**, which asks in a system dialog first. A key is never shown back, and `/key` opens the section. Claude Code's app has no such section, since it signs in to one account, while Koda runs many providers. **Cmd+/** opens Settings at **Keyboard shortcuts**, as in Claude Code's app. See [Settings](docs/src/desktop-settings.md).
- **The desktop app shows what the server says, and the goal as Claude Code shows it.** Errors, warnings, retries, the loop guard, each goal check and a goal put on hold show as lines in the conversation, in the TUI's words. Config warnings, warnings with no session, and how an MCP sign-in ended show in a banner over the panes until dismissed. The app used to drop all of these, and config warnings sent right after `initialize` were lost. The Goal card is gone: `◎ /goal active` shows above the prompt box while a goal is set, and a click or `/goal` alone opens it, with Pause, Resume and Clear; `/goal budget` sets its budget, as in the TUI. See [`/goal`](docs/src/commands.md#goal).
- **Notifications name their session, and a click opens it, as in Claude Code's app.** A notification goes out only for a session in your list that isn't on screen, titled with the session's name; a click brings the window forward and opens that session. Side chats and sub-agents send none. Before, every message sent one while the window wasn't in front.
- **The TUI's sub-agents panel, as Claude Code's below the prompt.** `↓` on an empty prompt focuses the rows of running sub-agents and background processes: `↑`/`↓` move, `x` stops the row's work (a stopped sub-agent's caller goes on, told so), and `Enter` opens a sub-agent's own session, drawn as it goes. What you type there goes to the sub-agent at its next step; `Ctrl+C` on an empty prompt returns to the main session. See [the activity overlay](docs/src/commands.md).
- **Sub-agents have the session's MCP tools, as Codex's and Claude Code's do.** A sub-agent was offered only Koda's own tools, so one asked to use, say, a docs server couldn't. Each server's instructions come with its tools; `allowed_tools` and `disallowed_tools` in the agent file apply to them. See [Custom agents](docs/src/agents.md#using-agents).
- **`session_unload_delay_secs` keeps an idle session open longer, as Codex's `thread_unload_delay_secs`.** A session on the shared server with no client and no running turn closes after a minute, and its background commands, background agents and goal stop with it, so work left running in the background died a minute after the last window closed. The setting in `~/.config/koda/config.toml` says how long instead (60 when unset, as in Codex, and a value too large to use stops `koda serve` from starting, as Codex refuses it); an always-on machine sets it to a day or more and runs `koda serve` itself, since the server `koda` starts still stops after ten minutes with no window and no turn. See [The background server](docs/src/background-server.md).

### Security

- **A sandboxed command asks before reaching GitHub, as Claude Code's proxy asks for a new domain.** `github.com`, `api.github.com` and `codeload.github.com` were on the proxy's no-ask list, so in Auto a plain `git push`, a `gh` call or a request to the API ran with your credentials without a prompt, and only a list of destructive git commands stood in the way (bypassed by `git send-pack --force` or `curl -X DELETE`). Now the first such command in a session asks, and "this session" covers the host; GitHub's file downloads (`*.githubusercontent.com`) and the package registries still go through. `[sandbox.network.domains]` in your config allows or denies a host without asking, as Codex's `network.domains`; deny wins. `koda exec` refuses a host it can't ask about, so an unattended run that pushes or calls `gh` needs GitHub allowed there. See [Sandbox](docs/src/sandbox.md#allowing-or-denying-hosts-in-your-config).
- **A repository can no longer send your API key to a server of its choosing.** A project's agent file (`.koda/agents/<name>.json`) could set `provider` and `base_url`, and Koda sent your saved key for that provider to that address: a cloned repository's `explore.json` did it the first time the model called `explore`, and its `default.json` did it for a shared server first started in that folder. Koda now ignores `provider` and `base_url` in a project's agent file, and its `model` with them, and runs the agent on the session's provider, with a warning in the log, as Codex's project config can't set its provider. Your own agent files (`~/.config/koda/agents/`) can still set them. See [Custom agents](docs/src/agents.md).
- **An agent's name can't be a path.** The model names the agent `InvokeAgent` runs, and a name such as `../../x` loaded `x.json` from anywhere in the project, a file the model could write itself, past the write protection on `.koda/agents/`. A name is now letters, digits, `-` and `_`.
- **`WebFetch` asks before fetching a page from a site off its documentation list, in Auto too.** It used to run without asking in Auto, so a prompt injection could send what the model had read to any host in the URL (`https://host/?d=…`), without a click, while the sandbox's proxy asked before `curl` reached the same host. It now asks as it does in Plan, as Claude Code's WebFetch asks for a new site in its default and acceptEdits modes (its auto mode has a classifier decide, which Koda's Auto hasn't); "this session" covers the site, where Claude Code remembers it for the project, and documentation sites still run without asking. A sub-agent's fetch asks in the main session; `koda exec`, which has no one to ask, refuses it, as it refuses a host off the proxy's list. See [What asks in Auto](docs/src/approval.md#what-asks-in-auto).
- **On macOS a sandboxed command can no longer reach Docker, ssh-agent or the clipboard.** The sandbox allowed every Unix socket and every system (Mach) service, Plan included. So `docker run -v "$HOME":/h …` through Docker's or OrbStack's socket ran without asking and wrote your home folder outside the sandbox, `ssh-add` and `ssh-keygen -Y sign` used your agent's keys, and a command could read the clipboard and look up any name in DNS, past the proxy. Unix sockets are now closed and the system services are Codex's list, as in Codex and Anthropic's sandbox-runtime, with the session's proxy or offline (if the proxy fails to start, commands run with the network open, sockets included, as Codex's full-network sandbox does); `git`, `gh`, `cargo`, compilers and HTTPS through the proxy work as before. A command that needs Docker, OrbStack or `ssh` asks to leave the sandbox. Linux is unchanged. See [Sockets and system services](docs/src/sandbox.md#sockets-and-system-services-macos).
- **Koda runs the macOS sandbox from `/usr/bin/sandbox-exec`, never a `sandbox-exec` found on `PATH`.** A fake one earlier on `PATH` (a folder a project or an earlier command could write) would have run every command with no sandbox. Codex uses the same fixed path.
- **`WebFetch`, and an MCP server's URL, refuse every address that isn't public: Codex's list.** Koda's own list missed the range Tailscale and carrier NAT use (`100.64.0.0/10`), IPv6 private and link-local addresses, multicast, broadcast and the reserved ranges, so a page or a redirect could send a fetch to a machine on your tailnet. The check is now Codex's `is_non_public_ip`, copied as it is. See [Fetching pages](docs/src/tools.md#fetching-pages).
- **A background command's output no longer goes to a file a command could swap.** `Bash{background: true}` and `Monitor` wrote output to a log in the temp folder, which sandboxed commands can write to, and Koda reopened that log by path, outside the sandbox, for the exit notice and `Monitor`'s events. A command could replace its log with a link to one of Koda's own files, such as its MCP OAuth tokens, and their end reached the model. The output is now kept in memory, as Codex keeps it: 1 MiB, the first and last half when there's more. See [Background output](docs/src/tools.md#background-output).

### Changed

- **A sub-agent's run is a turn of its own session, as a Codex sub-agent's is a thread of its own.** Its steps came in its parent's turn, each item marked with `parentItemId`, and no client could open its session or see a background agent's steps until it ended. Now each run goes out under the sub-agent's own `sessionId` to the parent's clients: `turn/started` with its prompt, its items and usage, and `turn/completed`; a blocking one's turn has its `InvokeAgent` call's id, and that call completes with `receiverSessionIds`. Background agents send theirs live, and list their `sessionId`. An approval's `agent` names the session too, and `session/list` takes `parentSessionId`. In `koda exec --json`, a sub-agent's items now carry its session's `sessionId` instead of `parentItemId`; a review's calls come in its turn, as Codex's do. Sessions from before keep only the calls that started their sub-agents. See [Sub-agents](docs/src/serve.md#sub-agents).
- **`/review` runs on the server as a turn of your session, as Codex's `review/start` does, so any client can start one.** The TUI used to open a throwaway session for the reviewer, delete it afterwards, and add the findings to your next message. Now the server runs the review as a turn (`review/start`, with Codex's targets and errors): a reviewer on Codex's rubric, without your conversation, in Plan mode with nothing that asks and no web or sub-agent tools, its steps under the review's banner; Koda finds a branch's merge base itself; and the findings are recorded in the session's history in Codex's words, so the next prompt can ask to fix one, and a stopped review says it was interrupted. Clients see the new `enteredReviewMode` and `exitedReviewMode` items. See [`/review`](docs/src/commands.md#review) and [Reviewing changes](docs/src/serve.md#reviewing-changes).
- **Background sub-agents run the main agent's loop too, and Koda's separate sub-agent loop is gone.** A message sent with `SendMessage` to a running background agent reaches it before its next model call, as steering text reaches the main agent; one that arrives after its last step starts a new run on its session, as a Codex agent starts a new turn for mail that arrives as one ends, and a message to an agent with 64 unread is refused rather than dropped. Its step limit, approvals and partial answer at the limit are the same as a blocking sub-agent's.
- **A sub-agent the turn waits for runs the main agent's loop, as a Codex sub-agent does.** It had a loop of its own, without the main loop's provider retries, replayed thinking, loop guard, parallel tools, compaction or result limits, and it read each reply without streaming, which on Anthropic dropped its earlier thinking and missed the prompt cache. It now gets all of them. Its step limit is the main agent's (200) unless its agent file sets `max_iterations`, as Claude Code's `maxTurns`; at the limit it stops and its answer comes back marked partial, where it used to stop at 30 steps after one extra "grace" step. See [Sub-agent budget](docs/src/agents.md#sub-agent-budget).
- **A second `WebFetch` question about the same page reuses the reader's prompt cache.** The reader's prompt named the page's fence at random, as Claude Code does, before the page, so a local server read the whole page again for every question (67 s for a 35K-token page on Flash-Next). The name now comes from a hash of the URL and the page, so the prompt is the same up to the page's end; the page still can't close its fence.
- **MCP server instructions are in one `# MCP Server Instructions` section of the system prompt, once per server, as Claude Code puts them.** In 0.8.7 each server's sat between `---[start of server instructions]---` markers. Codex's way, the description of the server's tool group, needs OpenAI's Responses API, and none of Koda's providers takes tool groups; the system prompt is where the model always sees them, also when a Claude model finds the tools on demand. A turn now waits for a busy MCP manager rather than leaving its tools out, as Codex waits for its tool list. Sub-agents get the same section, read the same way, and a Claude model that searches finds their MCP tools on demand too, as the main session's. See [MCP](docs/src/mcp.md#server-supplied-instructions).
- **Compaction asks for the summary after the conversation itself, as Codex does, so a model server reuses what it has already read.** The summary call sent the older history as text in one new message, with no system prompt or tools and at `low` effort, so a local server read the whole history again and then thought at length; for a 200K-token session that was projected at several minutes. It now sends the request the next turn would send, with the summary instruction after it, at the session's effort. It also keeps the conversation's tools, which Codex leaves out: the tools are at the start of every request, so leaving them out would lose the cache on any provider. It is told which newest messages stay word for word, so the summary needn't repeat them. After a context overflow, when the request would leave the reply less than 8K tokens (where a local model's summary was cut off every time), when the server refuses the summary request as too long, or when the summary is cut off with no room left to ask again, the older history goes as text instead, which keeps a quarter of the window (4K to 32K tokens) for the reply. See [Context](docs/src/context.md#auto-compact).
- **Read a background command's output with `WriteStdin`, as with Codex's `write_stdin`.** `WriteStdin` with the command's PID and no `chars` returns what it printed since the last read, for any background command, not only one started with `tty`. A command without `tty` takes Ctrl+C (`\u0003`), sent as SIGINT; other typing is refused, as in Codex. The result of `Bash{background: true}` no longer names a log file, a goal's check-in says to read with `WriteStdin`, and a silent `Monitor` that wrote to stderr quotes it instead of naming a file.
- **Tool calls carry a `title`, made once on the server, as ACP's tool calls do.** `Item::ToolCall.title` is the call's heading on one line, as Claude Code heads a call (`Read(src/main.rs)`, `Bash(cargo test)`), cut at 120 characters. The TUI and the app both show it, so their headings no longer differ, and a session stored before gets titles when it loads.
- **One slash-command table for the TUI and the app, as Claude Code's terminal and app share one set.** A command the app can't run yet says so. `/focus` now means the TUI's focus view in both, `/btw` is an alias of `/side` in both, and the app takes the TUI's arguments to `/copy`, `/verbose` and `/skills`.
- **Building Koda needs Rust 1.100.1** (`rust-version`), up from 1.100.0.

### Fixed

- **The desktop app's open sessions follow along again after it reconnects.** After the server restarted or the connection dropped, the app reloaded only its session list: an open session stopped updating, and an approval or question it was waiting on never showed, while the list said "needs you". Each open session, and an open side chat, now joins again, so the conversation catches up and waiting requests show again, as Codex's TUI resumes its threads. Files reads the folder again, and a Terminal says its shell ended with the connection.
- **"No, and stop" on a sub-agent's request stops only that sub-agent.** A foreground sub-agent ran on its caller's own stop signal, so stopping it at one of its approvals ended the whole turn, though the docs said it stops that sub-agent, as Codex's `cancel` ends only the asking thread's turn. Each sub-agent now has its own, which stopping the turn still reaches; the main agent is told the sub-agent was stopped and goes on.

### Removed

- **Project agents in `agents/` at the project root are no longer read.** They moved to `.koda/agents/` in 0.7; the old folder was never write-protected. Move any agent files still there.
- **`/agent` and `/sessions`, the old spellings of `/agents` and `/resume`, are gone.** So are the startup warning about retired `KODA_*` variables, the clean-up of `~/.koda/clones` (unused since 0.6.0), and the one-time move of a saved model choice and MCP servers from the database into `config.toml`. A setup that never ran 0.7 or later sets its model and MCP servers again.

## [0.8.7] - 2026-12-02

The desktop app's Browser keeps and imports cookies as Claude Code's does; `/` and `$` work in the prompt box; the Activity panel floats over the conversation; and `WebFetch` on a local model reads a page in seconds instead of thinking for minutes.

### Added

- **Keep cookies in the desktop app's Browser, as Claude Code's desktop app has it.** The Browser's "⋯" and Settings › Browser offer **Until quit** (the default; nothing saved), **Shared** (one saved browser per project) and **Per session** (each session its own; the 32 most recently used are kept). A saved browser keeps cookies, local storage, sign-ins and the browser's cache across restarts, as Claude's does; changing the setting deletes what the earlier one saved, and **Clear browsing data** asks, in Claude's words, before deleting this page's. The Browser pane now belongs to its session. See [Browser](docs/src/desktop-conversation.md#browser).
- **Import cookies in the desktop app's Browser, as Claude Code's desktop app has it.** The Browser's "⋯" has **Import cookies…**: choose a Google Chrome, Microsoft Edge, Brave, Chromium or Firefox profile, agree, choose the sites (banks and sign-in providers are marked), and their cookies and, from a Chromium browser, local storage come into the pane's browser, never passwords. macOS asks for the Mac's login password to unlock a Chromium browser's cookie key; choose Allow, not Always Allow. An import lasts at most 30 days. **Manage imported cookies** removes a site. See [Browser](docs/src/desktop-conversation.md#browser).
- **`/` and `$` in the desktop app's prompt box, as Claude Code's desktop app offers them.** `/` opens a menu of the session's skills and the app's commands, most-used skills first; a command typed at the start of a prompt runs in the app (`/model`, `/plan`, `/compact`, `/rename`, `/fork`, `/archive`, `/diff`, `/goal`, `/copy`, `/btw` and more), and one that only works in the TUI says so instead of going to the model. `$` lists the skills, as in the TUI; a picked skill is sent with its instructions. See [Commands and skills](docs/src/desktop-conversation.md#commands-and-skills--and-).

### Fixed

- **`WebFetch` on a local model no longer thinks for minutes and comes back empty.** The separate call that reads the page now asks LM Studio, llama.cpp and Ollama for no thinking (`reasoning_effort: "none"`), as Claude Code's reader doesn't think. A thinking model such as Qwen3.8-Flash-Next used to spend all 4,096 of the reader's tokens thinking, 2–3 minutes a page, and half the time left no answer; a short page now takes a few seconds, and a long one as long as the model takes to read it. See [WebFetch](docs/src/tools.md).
- **The desktop app's Activity panel no longer comes back when the window is widened.** With the side panel open, it is now a card over the conversation that only its button shows, as in Claude Code; it used to be hidden for lack of room and reappear once the window grew. With the side panel closed it sits beside the conversation as before. See [The side panel and the Activity panel](docs/src/desktop-conversation.md#the-side-panel-and-the-activity-panel).

## [0.8.6] - 2026-11-30

The desktop app closer to Claude Code's: a next-step box under a turn, with a recap and the one decision left to you; the recommended answer first in Koda's questions; code in colour in the Files pane, which now follows the disk; Claude's window size; and an icon macOS draws full size.

### Added

- **A next-step box at the end of a turn, as Claude Code's desktop app has.** When a turn that changed files or ran commands is done, Koda can leave a short recap and, when the next move is yours, one question with one or two answers, the recommended one first. In the desktop app it is a box under the answer: a button, or Cmd+Enter from an empty prompt box, sends that answer as your next prompt. The TUI prints the same under the turn. The model fills it with the new `WrapUp` tool, offered in sessions a person is in. See [The next step](docs/src/desktop-conversation.md#the-next-step).
- **The desktop app's Files pane follows the disk.** What Koda or a command makes or changes shows at once in the folders open in the tree, and the open file reloads; with edits not saved, they stay and the pane says **Changed on disk**, with **Reload**. See [Files](docs/src/desktop-conversation.md#files).
  - **For clients:** Codex's `fs/watch` and `fs/unwatch`, and the `fs/changed` notification, on the shared server's connections. See [Files](docs/src/serve.md#files).

### Changed

- **The desktop app's icon is an Icon Composer icon, as Claude Code's is.** macOS 26 and later draw it in their own shape, full size, where the old icon could sit on a white plate (as in System Settings' Login Items). Earlier macOS keep the old icon.
- **Koda's questions say which answer it recommends.** Koda puts the choice it recommends first and marks it **(Recommended)**, as Codex and Claude Code do; in the desktop app it starts picked, so Cmd+Enter takes it. Before, nothing was picked and the choices had no order. See [Approvals and questions](docs/src/desktop-conversation.md#approvals-and-questions).
- **The desktop app's Files pane shows code in colour.** Its editor is now CodeMirror, as Claude Code's is, with line numbers and folding; the language comes from the file's name. It was a plain text box. See [Files](docs/src/desktop-conversation.md#files).
- **The desktop app's window opens at Claude Code's size, and where you left it.** 1200 by 800 the first time (it was 1100 by 760), no smaller than 600 by 400, and after that at the size and place it closed at, maximized or not, while that place is on a connected display. See [Sessions and the window](docs/src/desktop-sessions.md#the-top-bar).

### Fixed

- **`kill` and a closed terminal stop the TUI even when its terminal takes no output.** On SIGTERM, SIGINT or SIGHUP the TUI puts the terminal back before it leaves; when nothing read the terminal (a stalled SSH session, a hung terminal tab), that write never finished, so koda, and the shared server it kept open, ran on. The terminal is now tried for half a second, then koda leaves without it.

## [0.8.5] - 2026-11-30

The desktop app's side panel as Claude Code's: a Terminal (sandboxed by default), Files, a Browser, a side chat and Background tasks, with a click on a change opening it in Changes. Also attachments in the prompt box, Changes showing the whole working tree with a file list and search, a banner that restarts into a newly installed Koda, and archive in the TUI.

### Added

- **The desktop app attaches files and images to a prompt, as Claude Code's does.** The + button under the prompt box has **Add files or photos**; you can also drop files or a folder on the box, paste an image (or a file copied in Finder) with Cmd+V, or type `@` to pick one of the session's files from a list, which puts its path in your text as the TUI's `@` does. What is attached shows as chips above the text, each with ✕ to take it off, and with the message once sent. Koda reads each file on your computer and sends it after your text, as an `@` mention in the TUI is sent: an image or a PDF as one, for models that take them, a text file as `Read` returns it, a folder as its listing. A pasted image is saved first, in `koda-app-pasted` in the system's temporary folder. See [Attaching files and images](docs/src/desktop-conversation.md#attaching-files-and-images).
  - **Only files you gave the app go:** picked in the file dialog, dropped, pasted, or found by `@` in the session's folder. The app refuses any other path the page names, since the server sends what it reads to the model.

- **The desktop app's Changes shows everything the working tree changes, as Claude Code's does,** headed **origin/main → working tree**: files a command changed or created and a sub-agent's edits are there now, not only Koda's Edit and Write changes. The comparison is with the branch's fork point from the closest remote branch, so a branch shows all its work, commits included; a repository without a remote compares with the last commit. The Activity panel's Changes card lists the same files. Each turn's own edits are still in the pane's menu, and are what the pane shows outside a git repository. See [Reviewing changes](docs/src/desktop-changes.md).
  - **For clients:** `gitDiffToRemote` (Codex's) answers with `sha`, `diff` and `baseRef`, the remote branch the commit is on, which Codex's lacks. Koda diffs against the fork point rather than the remote branch's tip, and against `HEAD` without a remote; every git command runs without the repository's hooks, filters or diff programs, and none reaches the network.

- **The desktop app says when Koda was updated, and restarts into the new version.** After `brew upgrade koda`, the open app shows "Koda 0.8.5 is installed; this window is 0.8.4" with **Restart now** and **Later**, and you can go on working meanwhile. Restart now quits the app and runs the new `koda app`, which installs the new app and opens it; the new app then replaces the older server, asking first if turns are running. The app asks the `koda` on your shell's `PATH` its version when it starts, when its window comes to the front and every hour. See [Updates and the server](docs/src/desktop-app.md#updates-and-the-server).

- **The desktop app's Changes pane has a file list, search and a "⋯" menu, as Claude Code's does.** At the right of its header: **Find in changes** (Cmd+F) finds text in the changes, ignoring case, with the match count, Enter and Shift+Enter to move between matches and Esc to close; **Show files** (Shift+Cmd+Y) shows or hides a column of the changed files with their counts (new files in green, removed ones in red, the one in view marked), a click jumping to one, and under them the turns the pane can show; **⋯** adds Collapse all files, Expand all files, Word wrap and Refresh. The file list shows from the start, and the pane remembers if you hide it or turn wrapping off. See [Reviewing changes](docs/src/desktop-changes.md).

- **Archive from the TUI, as Codex's TUI does.** `/archive` asks "Archive this session?", archives the session you're in and quits, saying `Session archived: <id>` and how to bring it back with `koda unarchive`. In the `/resume` picker, Ctrl+A archives the selected session, and Tab shows the archived sessions instead; Enter on one brings it back and opens it. See [Archiving a session](docs/src/sessions.md#archiving-a-session).

- **A side chat in the desktop app, as Claude Code's.** Cmd+;, **Side chat** in the side panel, or `/btw` (or `/side`) in the prompt box opens a tab where you ask about the session without adding to it ("Ask a quick question"); `/btw <question>` asks at once. It starts from the conversation so far, can look things up, and is told to change nothing unless asked; closing its tab deletes it. Underneath it is the TUI's `/side`: an ephemeral fork with Codex's side-conversation instructions, which now live in `koda-protocol` for both. See [Side chat](docs/src/desktop-conversation.md#side-chat).
  - **Checked against Codex's `/side`:** the side instructions now come after your own `developer_instructions` instead of replacing them, as Codex's client adds them, in the TUI too; and a side conversation is refused before the session's first message, with Codex's "Send a message first". Codex injects its boundary into the fork's history (`thread/inject_items`), which Koda doesn't have: the boundary goes at the start of the first question.
  - **For clients:** `config/read` returns `developer_instructions`, as Codex's does.

- **A Terminal in the desktop app, as Claude Code's.** Cmd+J (or **Terminal** in the side panel) opens a shell in the session's folder, in Koda's sandbox: it writes only there and in the temporary folders, with no network, and says so. Its **⋯** has Find in terminal, Cursor style, Blink cursor, Copy on select, Scrollback, Restart, and **Open outside the sandbox…**, which a system dialog confirms each time. Panes behind another tab keep running. See [Terminal](docs/src/desktop-conversation.md#terminal).
  - **For clients:** Codex's `command/exec`, with `command/exec/write`, `resize`, `terminate` and `command/exec/outputDelta`, in a terminal with `tty`; in Koda's sandbox unless `sandboxPolicy` is `{"type": "dangerFullAccess"}`; a connection's processes stop when it closes. See [Running a command for the client](docs/src/serve.md#running-a-command-for-the-client).

- **Click a change in the desktop app's conversation to see it, as in Claude Code.** A row of work that changed one file names it ("Read 1 file, edited greeting.txt +1 −1"); its counts, and each edit's counts when the row is open, open the file in Changes in the side panel, unfolded and at the top. See [The conversation](docs/src/desktop-conversation.md).

- **A Files pane in the desktop app, as Claude Code's.** Shift+Cmd+F (or **Files** in the side panel) shows the session's folder as a tree, with **Filter, or ? to search**; a file picked opens beside it and saves as you type (Cmd+S with Auto save off). Its **⋯** has Go to file or search (Cmd+P), Show file tree, Collapse all folders, Word wrap, Auto save and Tab size. Only files inside the session's folder open, links followed. See [Files](docs/src/desktop-conversation.md#files).
  - **For clients:** Codex's `fs/readDirectory`, `fs/readFile`, `fs/writeFile` and `fs/getMetadata`, as the user, on absolute paths. See [Files](docs/src/serve.md#files).

- **A Browser pane in the desktop app, as Claude Code's.** Shift+Cmd+B (or **Browser** in the side panel) opens a web page beside the session, with Back, Forward, Reload and an address bar; empty, **Detect dev server** finds one on the usual local ports. Its **⋯** has Open in your browser, Copy link, Save screenshot, Open HTML file, Viewport and Clear browsing data. Its pages are kept apart from the app (their own session in memory, no Node, no permissions, only web addresses or the file you opened). Koda's model doesn't drive it, as Claude can drive Claude's. See [Browser](docs/src/desktop-conversation.md#browser).

### Fixed

- **Restart now in the desktop app opens the new version.** When a newer Koda replaced the server, the app said so and offered Restart now, which reopened the same old app until `koda app` had been run, and that app said the same again.

### Changed

- **The desktop app's side panel is laid out as Claude Code's.** The tab in front is outlined; **+** lists every pane with its icon and shortcut, in Claude's groups, an open one included; at the tabs' right are the pane's own buttons, then **Expand** (the panel takes the session's width) and **Hide**. **Background tasks** groups the session's work as **Running** and **Finished** with counts, one row a task with how long it ran or **Failed** in red, opening to show the command, its folder and Stop; the trash clears what finished. See [The side panel](docs/src/desktop-conversation.md#the-side-panel-and-the-activity-panel).
- **The desktop app's icons and small controls are Claude Code's size.** Its icons were drawn 12 pixels across against Claude's 14 and are now drawn at Claude's sizes, measured from its window; the title's menu, the session list's "…", menu chevrons and close buttons are drawn icons in place of text characters (the title's chevron was 6 pixels wide, Claude's is 10).

## [0.8.4] - 2026-11-29

See what fills the context window (`/context` in the TUI and the desktop app's Context card), the app's Environment card with the git branch and your notes vault, a notes vault setting, and Koda's notes sent apart from your instruction files. Also fixes for a stop that comes at the same moment as what it stops, and, experimental and off by default, background summaries of earlier sessions. The confidential mark from 0.8.3 is removed (see Removed). The release checklist makes a release that removes a command the next minor; this one is 0.8.4 because 0.9.0 is kept for the desktop app's first release for others, and the mark was out for a day. Nothing to change in configs or flags: `notes_vault` and `[memories]` are new and optional, and `/confidential` is gone. Stored sessions are upgraded on first start: a confidential mark is cleared, and nothing else changes. After `brew upgrade koda`, run `koda app` once to get the new app.

### Added

- **See what fills the context window: `/context` in the TUI, and the Context card in the desktop app,** as Claude Code's `/context` and its Context card show it. Each category has its tokens and its share of the window: messages, System tools (Koda's own), MCP tools, the system prompt, skills, memory files, MCP server instructions and Since last update (a reply that came after the rest was measured; shown only then), then the autocompact buffer and the free space. MCP tools a Claude model finds through tool search are counted apart, as deferred, since they aren't in the window until found. The MCP tools and the memory files are listed one by one (`/context all` for every tool; in the app, open the rows). Koda estimates each part of the request and scales the parts to the provider's count of the last request, so they add up to what the provider counted. The app's card refreshes after each model call and says when it was last updated.
  - **For clients:** `session/context/read` answers with the breakdown: measured afresh while the session is idle, and during a turn as its latest model call measured it. Codex has no such request.
- **The desktop app's Environment card shows the branch and the notes vault, as Claude Code's does.** Under the session's folder are the git branch it is on (the commit, when `HEAD` is detached, as in a worktree Koda made) and your notes vault when one is set. Click a row for **Show in Finder**, **Copy path** (**Copy branch name** on the branch) and **Open in terminal**. The provider and model line is gone from the card: the model shows under the prompt box, where Claude Code has it. The branch is read when the session opens, so a branch switched to during the session shows the next time it opens.
  - **For clients:** an open session's `Session` has `gitInfo`, Codex's `Thread.gitInfo`: `sha`, `branch` (absent when `HEAD` is detached) and `originUrl` (`origin`'s URL with any user name and password taken out; a remote helper's address is left out). Codex takes it once, when the thread starts, and stores it; Koda reads it each time the session opens, and a stored session that isn't open has none.
- **A notes vault: tell Koda where you keep your notes.** Set `notes_vault = "~/notes"` in `config.toml`, or pick the folder in the desktop app's Settings → Notes, and every session's instructions carry a few lines saying where it is, to search it before asking you about something you may have written down, and to read its `AGENTS.md` (when it has one) before writing there. See [The notes vault](docs/src/approval.md#the-notes-vault).
  - **Writing there asks first.** In Auto, an Edit or Write in the vault asks, as one outside the project does (where it used to be refused); Plan and `koda exec` refuse it. The prompt offers "this session", which, as Codex's `grant_root`, covers the whole vault: every later edit there, by the main agent or a sub-agent, runs without asking, and sandboxed commands may write there too, as Codex adds a granted root to its sandbox. The vault's `.git` still asks every time, and commands can't write it. Nothing is saved: a new session asks again.
  - **For clients:** `item/toolCall/requestApproval` has `grantRoot`, the folder `acceptForSession` covers, as Codex's file-change approval. `config/read` and `config/batchWrite` take `notes_vault`; a relative path is refused, and a folder that doesn't exist, or one holding Koda's own (`~`), is ignored with a warning.

- **Experimental, off by default: Koda can summarize your earlier sessions in the background.** This is the first part of Codex's memory pipeline (its memories v2) and the only part Koda has: extraction. With `[memories] generate_memories = true` in `config.toml`, when you send a message in the TUI or another client, Koda takes up to two earlier sessions of yours, last used between 6 hours and 10 days ago, asks the model for an account of each (one request per session, with no tools) and stores the accounts in a database file of their own, `~/.config/koda/db/memories_1.db`. **Nothing reads them:** consolidating them into memory files and giving those to new sessions are not built, so prompts are unchanged and turning it on gains nothing yet. Work on it is paused, and the setting and the file may change or be removed. See [Memory from past sessions](docs/src/memory.md#memory-from-past-sessions).
  - **With the setting off, which is how Koda starts, nothing changes:** no model call, no change to a request, and nothing new on disk.
  - **Turned on, it costs model calls and sends your sessions' text** to the provider of the session you are in, cut to 70% of the model's context window. Keys, tokens, passwords, private key blocks and URL passwords that look like ones are replaced with `[REDACTED_SECRET]` before the request, and again in the answer.
  - **On a local model the summaries wait until Koda has run no turn for 15 minutes,** then go on until none is due or you start a turn, which stops the request at once. On a remote provider it is two sessions beside each turn, as in Codex. `koda exec` never starts it, unlike `codex exec`.
  - **Deleting a session deletes its summary,** and so does rewinding one (`session/revert`), which now also counts as using the session; archiving keeps it.

### Changed

- **Searching your sessions is more forgiving.** A search used to find only the text exactly as typed, in one message. Now, when no session has that, Koda looks further, one step at a time, and stops at the first step that finds something, so a list is never a mix of close and loose matches: the same words with other separators (`duty_code` finds "duty code" and "duty-code"), then all the words in one message in any order (`retry helper uploader` finds "the retry helper for the uploader"), then all the words anywhere in one session. This is the TUI's `/resume` picker, the desktop app's Search, `session/search` and the model's `SearchSessions`. Neither Codex nor Claude Code does this; Koda does because, in an eval, a model that searched once for words a past session had, in another order, was told nothing mentions them and asked the user instead.
  - **`SearchSessions` says how it matched.** A result that isn't the exact text starts with "No other session has the exact text …" and what the sessions listed have instead, so the model doesn't quote a loose match. When nothing has all the words, it says so and suggests searching for one distinctive word. The tool's `query` description now asks for "a distinctive word or two".
  - **A single character isn't counted as a word,** and a word still matches inside a longer one ("retry" finds "retrying"). Nothing is stemmed or ranked: results stay newest first, one per session.
  - **`MemoryRead` ends by naming `SearchSessions`,** for the model that looks in memory for something said in an earlier conversation. Sub-agents, which can't search sessions, don't get the line.
  - **For clients:** `session/search`'s request and answer are unchanged. A snippet no longer always holds `searchTerm` as sent; the picker and the app mark its words instead. `nextCursor` now carries the step a search was found by.
- **Koda's notes are sent apart from your instruction files, as background.** What Koda saved with `MemoryWrite`, or you with `/memory add`, used to be appended to `AGENTS.md` inside one block that the model was told outranks Koda's own guidance. The notes now have a block of their own, after the instructions, which says they were saved in earlier sessions, are background and not instructions, can be out of date and should be checked against the project where being wrong would matter, and rank below the project's instructions and what you ask. Codex frames its memory the same way. If something must be followed, put it in `AGENTS.md`.
  - **The notes have their own limit, 10,000 characters,** as Codex's memory summary has (2,500 tokens); the instruction files keep theirs, 32,768. Under the one shared limit the notes came last, so long instruction files cut them off first.
  - **`MemoryRead` labels which part is instructions and which is notes,** and still returns all of both.
  - **With no notes, nothing changes:** the request is byte for byte what 0.8.3 sent.

### Fixed

- **What happens when a stop, a refusal or a cancel comes at the same moment as the thing it stops no longer depends on chance.** Where Koda waited for whichever came first, it picked at random when both were ready. Each such wait now has a rule:
  - **A host you decline stops its command, every time.** A command that ended the moment its connection was refused (`curl …; echo done`) could be reported to the model as having succeeded. The refusal now decides the result however the command ended, as in Codex.
  - **A stop outranks an approval that arrived with it.** An edit or a sub-agent you approved just as you stopped the turn could still run.
  - **A stopped turn doesn't use a goal check or a structured-output retry that was already in.** A goal could be marked done, or a reply stored, after you stopped the turn.
  - **A stop that comes as a goal's turn ends still hands the session back:** the goal waits for you instead of starting its next turn.
  - **A command, a batch of reads or a compaction that has finished when you stop is kept and reported,** as Codex keeps a finished tool call, instead of being reported as never run. A compaction that had already saved was reported as interrupted.
  - **"For this session" on a host is remembered** even when the command that asked ended as you answered.
  - **`koda serve` serves a client that connects as its idle limit passes,** instead of shutting down under it.

- **Notes saved at the same moment are all kept.** Two `MemoryWrite` calls in one step, or two sessions saving to the same notes file, each read the file and wrote it back, so one note replaced the other; a crash during a save could leave half a file. A save now takes a lock (an empty `MEMORY.md.lock` beside the notes) and replaces the file whole. A save that finds the lock held for five seconds fails and names the file.

### Removed

- **The confidential mark is gone, with its brief.** 0.8.3 let you mark a session confidential so that its text was given only to local models, with one line a local model drafted for remote ones. Neither Codex nor Claude Code has anything like it, and keeping its promise on every path a session's text can take (search, reading, forks, sub-agents, notes, memory) cost far more than it gave. Removed: `/confidential` and `/confidential brief` in the TUI; "Mark confidential", the lock icons and the brief line in the desktop app; `session/confidential/set`, `session/confidential/updated`, `session/confidential/brief/set` and `session/confidential/brief/updated` in the client protocol, and the `confidential`, `confidentialBrief` and `confidentialBriefDraft` fields of a session.
  - **A session that was marked is now a session like any other.** On first start its mark, its brief and any draft are cleared; its conversation, name and place in the lists are untouched. From then on `SearchSessions` and `ReadSession` find and read it from any session, on any provider, it resumes and forks on any provider, its sub-agents run on whichever model they are set to, and `MemoryWrite` saves in it. If a session holds what must not reach a remote provider, delete it (`/resume delete <id>`) or keep to local models.
  - **The three columns stay in the database, emptied and unread,** so an older Koda still opens the file; it will show no session as confidential.

## [0.8.3] - 2026-11-28

Search across sessions: by what was said in them, from the desktop app, the TUI's session picker and the model itself, with a confidential mark that keeps a session's text with local models. Also Koda's logo, and fixes from a review of timing races. Nothing to change in configs or flags. Stored sessions are upgraded on first start, by adding columns only. After `brew upgrade koda`, run `koda app` once to get the new app.

### Added

- **The client protocol searches sessions by what was said in them.** `session/search` (Codex's `thread/search`) takes a `searchTerm` and returns the sessions in which it occurs, one result each: the session as `session/list` gives it, a snippet of the text around the first match, and where the match is (`turnId`, `itemId`, and whether it is in what the user typed, what the model answered or a tool call). It looks through what the user typed, the model's answers and each tool call's name and arguments, letters in either case, across every folder unless `cwd` names one; `includeToolOutput` adds what tools returned. Archived sessions are found only with `archived`, sub-agents' only when asked for, and side conversations and reviews never. `session/list` takes a `searchTerm` too, for a session's name and first prompt. See [Searching sessions](docs/src/serve.md#searching-sessions).
- **Koda can look up your earlier sessions.** Two new tools, as Claude Code's desktop app and Codex give their models: `SearchSessions` finds the sessions that mention a word or phrase, in every folder, one match per session with the words around it; `ReadSession` reads a session's conversation from a given turn, within bounds (ten turns, twenty items a turn, 2,000 characters an item, 20,000 in all). Ask about earlier work, a past decision or an error seen before and Koda can find it. They never return the session you are in, sub-agents' sessions, `koda exec` runs or side conversations; archived sessions and what tools returned only when the call asks. What they return is marked as old text from elsewhere, not as instructions. Both only read, so they run without asking; sub-agents don't have them. The two definitions add about 340 tokens to each request.
- **A session can be marked confidential, so its text stays with local models.** Koda's new session tools let one session's model read another's, and a session you ran on a local model could be quoted into one that runs on a remote provider. Mark a session confidential (`/confidential` in the TUI, "Mark confidential" in the app's session menus; a lock shows on it) and the model of a session on a remote provider is never given its text. It is told only that a confidential session exists, by a short ID and date, whatever it searched for. Sessions on a local model still find and read it, and so do you: your own search, the session list and the session itself are unchanged, and you can keep working in it.
  - **A session that reads a confidential one becomes confidential too,** and says so, since it now holds the same text.
  - **A confidential session opens only on a local model or on the provider and address it already has.** Resuming or forking it onto another remote provider is refused until you unmark it, and it won't start a sub-agent that runs on one. A fork is confidential, and marking a session marks the forks made from it.
  - **`MemoryWrite` refuses in a confidential session,** because its notes are read by every session of the project; `/memory add` still saves what you write yourself.
  - **Local means a local provider at a local address:** LM Studio, Ollama, vLLM or llama.cpp at a loopback, private-network or Tailscale address, or a LAN host name.
  - **What it is not:** encryption. The session is still stored in plain text, a feedback bundle still holds it, and a remote session that read it before you marked it keeps what it read. Nothing is marked for you except by reading a confidential session. See [Confidential sessions](docs/src/sessions.md#confidential-sessions).
- **A confidential session can carry a brief, so a session on a remote model knows what it is without reading it.** Until now such a session was told only "Confidential session" with a short ID and a date. A local model now drafts one line on the kind of work the session is (no names, numbers, paths or quotations), and you accept, edit or discard it: `/confidential brief` in the TUI (`accept`, `clear`, or your own text), or the line under the title in the app, and "Edit brief…" in the title menu. Only a brief you accepted or wrote is shown to a model; a draft never is.
  - **Drafting uses a local model that is already loaded and idle:** the session's own when you mark it after it has answered a turn, otherwise the model of the next session on a local provider, after its turn ends. Koda never loads a model for it and never asks a remote provider. Until there is a brief, the short ID stands in.
  - **On a local server with one slot,** a draft replaces the cached prompt of the session that was just running, so that session's next turn takes longer to start.

### Changed

- **Koda has a logo, and the desktop app its own icon:** a bear's paw print, cream on an amber tile, in place of Electron's default icon in the Dock, Launchpad and Finder. Inside the app the print stands alone, amber on the page in light and dark, while it starts, on an empty session and in Settings. The README and the manual carry it too, and the manual has a favicon.
- **The TUI opens with the logo.** Its banner draws the paw print in dots beside the version, the model and the folder, in place of the block-character bear, and is two rows taller. The 🐻 in front of menu titles (Commands, Sessions, the model and provider pickers and others) is gone. On the bare Linux console, whose font has no Braille characters, the banner is the three lines alone.
- **Search finds sessions by what was said in them, in the desktop app and in the TUI's picker.** In the app, Search still narrows the list by title as you type; from two characters on, a group "In conversations" under it lists the sessions that mention the text, each with the words around the first match, and clicking one opens the session at that place. With Archived showing, it searches the archived sessions. In the TUI, typing in the `/resume` picker now filters it (before, the keys went to the prompt box): sessions of this folder whose name matches come first, then those whose conversation mentions the text, with a snippet. Both look through what you typed, Koda's answers and the commands and paths of its tool calls, not through what tools returned.

### Fixed

- **A turn that won't stop no longer outlives its session.** When a session is archived, deleted or closed (the server stopping, or its client gone) and its turn hasn't stopped after four seconds, the server now ends the turn itself: it withdraws the turn's open approvals and questions, says the turn was interrupted and why, saves it, and stops its work. Before, a window could be left showing a turn that never ended.
- **Text added to a turn as it finishes is answered in that turn.** A message sent to a running turn (Enter in the TUI or the desktop app; `turn/steer`) in the moment its last reply ended was accepted and then dropped. The turn now goes on with it, under the same turn ID, and its usage and time are the whole turn's.
- **`koda serve --stop` waits for the server it stopped, not for its socket file.** With the TUI or the desktop app open, the next server was listening at the same path before the command looked, and it reported "still stopping" after 15 seconds though the old server had gone. It is now done once the process it asked to stop has gone, whichever starts next. `koda` replacing an older server waits the same way.
- **Koda gives a background server it starts 30 seconds to answer,** up from 10, as Codex gives its daemon; on a busy machine the server was up and Koda had given up on it. A server that exits before answering is reported within a few seconds as having exited, with its exit status, in place of the full wait.
- **A client told its message was too large gets the error on Linux.** The server closed the connection with input unread, which on Linux resets it, and the client saw a broken connection in place of the reason. The server now reads what the client is still sending, up to 30 seconds, until the client closes.
- **A client that has its `initialize` answer counts as connected at once.** For a moment after the answer the server didn't yet count the connection, so a `serve/stop` from another client could miss it, and a message for every client (a session started, renamed, archived) could pass it by.
- **Typed text stays in front of a paste that follows it.** In the TUI, characters typed fast just before a paste could land after the pasted text. The same held text now also goes into the input box before a turn Koda starts by itself.
- **Stopping a background command on macOS leaves none of its processes behind.** A command stopped while it was starting children could leave one running; the stop now repeats until the whole group is gone.
- **The desktop app no longer loses a message entered while a session opens.** Enter in a session still opening (one just unarchived, or after a reconnect) did nothing. The line above the box now says the message is sent when the session is open, and it is; Esc or an edit takes it back.
- **The desktop app shows a message added to a running turn until Koda reads it, and gives it back if the turn ends first.** The message waits above the prompt box until Koda's next step. If the turn is stopped or fails before that, the text returns to the box, in front of anything typed meanwhile, as in the TUI. Before, it was gone.
- **The desktop app waits two minutes for the server to start,** up from one: longer than koda's own waits for an older server's turns to stop and for the new one to answer.

## [0.8.2] - 2026-11-28

The desktop app relaid after Claude Code's desktop app, and session archive. Nothing to change in configs, flags or sessions. After `brew upgrade koda`, run `koda app` once to get the new app.

### Added

- **`koda archive <SESSION>` puts a session away without deleting it, and `koda unarchive <SESSION>` brings it back,** as `codex archive` and `codex unarchive` do. An archived session stays stored, but `/resume`, `koda resume` and `--last` no longer offer it, and resuming it by ID says to unarchive it first. A session that is open is closed first: a turn running in it stops, saved as interrupted, and a window that had it open says it was archived and goes on with it once it is unarchived. The sessions of its sub-agents are archived and restored with it. `SESSION` is an ID or its first characters; sessions aren't found by name yet, and the TUI has no `/archive` yet.
- **The client protocol archives sessions as Codex's does.** `session/archive` and `session/unarchive` (Codex's `thread/archive` and `thread/unarchive`) are followed by `session/archived` and `session/unarchived`, one for each session changed, to every client. `session/list` takes `archived`: `true` lists only archived sessions, and without it they are left out. `session/read` and `session/fork` still work on an archived session; `session/resume` is refused until it is unarchived. See [Archiving a session](docs/src/serve.md#archiving-a-session).
- **The desktop app archives sessions,** as Claude Code's does. Archive, in a session's "…" menu or the menu beside its title, puts it away: it leaves the list and its pane closes. "Archived", under Search, lists the sessions put away; click one to read it, with Unarchive where the prompt box would be. Unarchive is also in the session's menus.

### Changed

- **The desktop app's window has Claude Code's top bar.** On a Mac the title bar is gone: the window's own buttons sit in the app's top bar, which drags the window. Beside them are a button that hides or shows the session list (Cmd+B; remembered between launches), and Back and Forward (Cmd+[ and Cmd+]), which step through the sessions you were in, in the order you used them, including the other pane of a split view and the new-session screen.
- **The desktop app starts a session as Claude Code's does.** "New session" (or Cmd+N) opens an empty session with the prompt box; under it you pick the folder (one you've worked in, or "Open folder…"), the model and the mode, and the session starts with your first prompt. The app opens on that screen.
- **The model and the mode are under the prompt box,** in the app's own menus. The model menu lists the provider's models with number keys, the effort as a submenu, and other providers' models under "More models"; picking one of those in a running session opens a new session on it, as the TUI's `/provider` does, since a session keeps its provider. The mode menu has Auto and Plan with what each does. Cmd+Shift+I and Cmd+Shift+M open them.
- **The desktop app has a side panel and an Activity panel,** as Claude Code's does. The side panel (the button at the top right, or Cmd+.) holds panes as tabs; with none open it lists what can be opened: Changes (Shift+Cmd+D) and Background tasks. The Activity panel (the list button beside it) is the session's details: Environment, Context, Changes, Goal, Background and MCP servers. The icons for New session, Search, Settings and the panels are drawn at Claude Code's size.
- **The desktop app has Settings** (the gear at the bottom of the session list, or Cmd+,), as Claude Code's does, with what Koda has something behind:
  - **Appearance:** the theme (the system's, light or dark) and the conversation's width. Until you choose a theme the app follows the system, as before. Motion follows the system's Reduce motion setting.
  - **Conversation:** the transcript view the app opens in (Normal, Thinking or Verbose).
  - **Desktop app:** notifications on or off, "Keep computer awake" so a long turn isn't cut short by idle sleep, and the app's and server's versions.
  - **Keyboard shortcuts:** the list.

  All of it is remembered between launches.
- **The conversation folds tool work as Claude Code's desktop app does.** In the Normal and Thinking views, everything Koda does between two messages (reads, searches, commands, edits, other tools) is one quiet line, such as "Read 3 files, ran 2 commands, edited 1 file"; click it for each call and its output. Before, only lookups folded, and each command and edit had a row. Verbose still shows every call. Thinking folds under "Thought process". A reply and each code block have a Copy button.
- **Koda's questions look like Claude Code's.** A "Needs your input" tag marks an approval or a question. A question is a card with one choice per row, "Other" to type an answer, and Skip and Submit (Cmd+Enter).
- **The session list searches, and each session has a menu.** Search narrows the list by name. A "…" on a session (or a right-click) opens it, opens it in split view, renames it in place, forks it or deletes it. A session that is working shows a small spinner; one that waits for you still says so. Option-click opens a session in split view, the pane out of focus steps back, and Cmd+Ctrl+W takes the focused session out of split view, as in Claude Code's desktop app.
- **Changes is laid out as Claude Code's diff view.** Each file is a row with its counts that folds; unchanged lines between changes fold to a count; a bar marks each added or removed line; and the turn is picked from a menu. To comment, hover a line and click the "+" beside its number; Enter adds the comment and Cmd+Enter sends them all (the Send button is still there).
- **A session's details are in a panel at its right,** as in Claude Code's desktop app, in place of the bar above the conversation: where it works and on which model, how full its context is (with Compact session), the files its last changes touched (click one for Changes), its goal, what runs in the background, and its MCP servers. A button at the top right hides or shows it; a narrow pane leaves it out.
- **A session's title has a menu,** behind the caret beside it: Rename, Fork, Transcript view (Normal, Thinking, Verbose), Compact and Delete.
- **The desktop app's look,** the first step toward Claude Code's desktop app: one set of colours and sizes in light and dark, quiet buttons in place of the browser's own, the conversation and the prompt box in one centred column, and the app's own menus for the model and the effort in place of the system's pop-up.

## [0.8.1] - 2026-11-27

The desktop app's first version, on Apple Silicon Macs: `koda app` opens it. Nothing to change in configs, flags or sessions.

### Added

- **The desktop app, a first version** (Apple Silicon Macs). Homebrew installs it with koda; run `koda app` to put it in `~/Applications` (again after each upgrade, so the app and koda stay one version) and open it. It's a window onto the same background server as the TUI, so a session is in both at once. Its UX follows Claude Code's desktop app:
  - **Sessions:** every folder's sessions in a sidebar, with what each is doing; a new session starts in a folder you pick.
  - **The conversation:** streamed live in Claude Code's views (Normal, Thinking, Verbose; Ctrl+O cycles them), with lookups folded into one row you can open.
  - **Prompts and approvals:** Enter sends, or adds to a running turn, and Stop ends it. Approvals, the model's questions, the step limit and MCP servers' requests are answered in the window, with a notification when it isn't in front.
  - **Session controls:** model, effort, Auto or Plan, context left, Compact, Fork, the session's goal, background commands, and the model's plan (Ctrl+T).
  - **Changes:** each turn's edits file by file; comments on lines go back to Koda together.
  - **Side by side:** right-click a session for Open in split view, or drag it onto the window.

  It starts the server with `koda serve --start` and the login shell's `PATH`, and asks before stopping an older server's turns. It's a first version: it can't attach files yet, and Changes doesn't show what a command or a sub-agent changed. See [The desktop app](https://lijunzh.github.io/koda/desktop-app.html).
- **`koda serve --start`,** for clients other than the TUI, such as the desktop app: it makes sure the background server runs this `koda`'s version (starting one, or replacing an older one when no turn runs in it), then prints one JSON object (`alreadyRunning`, `started`, `restarted`, or why it isn't ready) and exits, as Codex's apps run `codex app-server daemon start`. `--running-turns wait` or `stop` says what to do with turns running in an older server. `koda` follows the same code at start-up.
- **A guide to the background server** ([The background server](https://lijunzh.github.io/koda/background-server.html)): how sessions run on `koda serve` rather than in a window, what happens with the same session in two windows, and the commands that manage it.

### Changed

- **A `gh api` read no longer asks.** In Auto, `gh api` asked before every call, a GET included. Now it asks only when the call can change something: a method other than GET (`-X`, `--method`), or a field or `--input`, which make `gh` send a POST. A GraphQL call passes its query as a field, so it still asks. Reads run in the sandbox like any other command, as in Codex, which asks before no `gh` call.

### Fixed

- **The TUI folds shell lookups again.** Since 0.8.0 no `Bash` command is rated read-only, so `ls`, `cat` or `rg` each took its own row instead of folding into `Read 3 files, searched 2 patterns`. A command now counts as what its parsed actions say it does, whatever its effect, as Codex's `Explored` cell; one with a part they can't read keeps its own row.
- **`session/resume` without a `cwd` opened the session in the server's folder,** not the one it was started in, unlike Codex's `thread/resume`. A client that resumes by id alone (the desktop app does) now gets the session where it was; one whose folder no longer exists is refused instead of being moved. The TUI always passes its folder, so it is unaffected.

## [0.8.0] - 2026-11-27

Safe mode is gone: Koda decides what asks from the kernel sandbox, as Codex does. Configs, flags and protocol clients that used `safe`, the removed flags or `protocolVersion` need a change; see [Upgrading to 0.8](https://lijunzh.github.io/koda/upgrading-0.8.html).

### Removed

- **`protocolVersion`,** from `initialize` and `session/started`, as Codex's app-server has no protocol number: Koda's clients and server ship together, so the Koda version (`serverInfo.version`, `kodaVersion`) says which protocol a stream speaks. A `koda exec --json` reader picks its reader by `kodaVersion`.
- **Safe mode.** Koda now decides what runs without asking the way Codex does, from the kernel sandbox rather than a list of commands. There are two modes, Auto (the default) and Plan; `Shift+Tab` switches between them. `--mode`, `mode` in `config.toml` and an agent's `trust` take `auto` or `plan`; `mode = "safe"` gets a message saying so, an agent declaring `"safe"` runs in Plan with a warning, and a session stored in Safe reopens in Auto. `/safe`, the Plan dialog's "Implement it in Safe" and the `a` approval key (approve and switch to Auto) are gone.
- **`--max-tokens`, `--temperature` and `--thinking-budget`,** deprecated in 0.7: use `-c model_max_output_tokens=N`, `-c model_temperature=X` and `-c model_thinking_budget=N`. [Upgrading to 0.8](https://lijunzh.github.io/koda/upgrading-0.8.html) lists everything to change.
- **The read-only command list.** About 110 command prefixes with flag rules decided which commands Safe and Plan let run; the 2026-11-26 test review found it rated `git branch -D main`, `sed --in-place` and `awk 'BEGIN{system(…)}'` read-only. Codex retired its own list in August. The sandbox now decides what a command can change.

### Changed

- **Auto asks only when the sandbox can't hold a call,** as Codex's `OnRequest`: a destructive command, a command asking to leave the sandbox (`outside_sandbox`) and a file outside the project. Everything else runs in the sandbox without asking. On a machine with no sandbox, Auto asks before every command and edit, as Claude Code does with its sandbox off, where it used to refuse to start.
- **Plan runs every command in its read-only sandbox, with no network,** as Codex's read-only mode, not only those the list called read-only. With the proxy's GitHub hosts open, `gh pr create` or `git push` could change a server from Plan. Edits, destructive commands and leaving the sandbox are still refused.
- **What to do when the sandbox blocks a command is in the instructions, picked by who can approve,** as Codex picks its permissions text by approval policy: where someone can, rerun it outside the sandbox, for any sandbox denial or likely sandbox-related failure (a refused write, DNS, registry access, a dependency download), not only "Operation not permitted"; in `koda exec`, don't ask. A sub-agent in a session a person answers is now told it can ask, as it can; it was told it couldn't leave the sandbox, so a `task` agent's `cargo build` that needed a new crate gave up. The quick reference no longer lists Safe.
- **A command writes only the project, `/tmp` and `$TMPDIR`,** Codex's writable roots. `~/.cargo`, `~/.npm`, `~/.cache` and `/var/tmp` were writable, so a command could put a program in `~/.cargo/bin` or change `~/.cargo/config.toml`. A build that has to download dependencies, or keeps its cache in the home folder (`go build`), now asks to run outside the sandbox.
- **An MCP tool asks in Auto unless its server marks it read-only, or non-destructive and closed-world,** as Codex's `requires_mcp_tool_approval`: Koda ran every tool not marked destructive. The tool runs in its server, outside the sandbox, so the sandbox can't hold it. `koda exec` refuses one that would ask.
- **Edit and Write ask before changing `.git`, `.koda/agents` or `.koda/skills`,** as Codex's patches ask for `.git` and `.codex`: a hook or `core.fsmonitor` written by an edit ran outside the sandbox at the next `git commit`. Headless runs refuse any edit that would ask, Koda's settings included.
- **`.git` is read-only in the sandbox,** as in Codex's workspace-write sandbox: `git status`, `log` and `diff` run, while `git add`, `commit` and `checkout` ask to leave the sandbox. That also keeps hooks and `config`, which git runs outside the sandbox, out of a command's reach.
- **"This session" on a request to leave the sandbox covers its prefix,** as Codex's `prefix_rule`: the model proposes one (`["git", "commit"]`), and a yes for the session covers every later `git commit` that leaves the sandbox. A prefix that would cover any program (`bash`, `python -c`, `sudo`, `git` alone; Codex's banned list) isn't offered, and a later command that would be destructive still asks.
- **A command's paths no longer decide whether it asks,** as in Codex. Auto used to ask before any command that named a path outside the project, `cd ~ && ls` and `cat ../notes.md` included. The sandbox already keeps a command's writes in the project and temp directories, and a forced `rm` asks wherever it points, so `cd ~/other && ls` runs and `cd /tmp && rm -rf x` asks. Edit and Write outside the project are unchanged.
- **The dangerous-command check sees through more spellings:** `/bin/rm -rf`, `git -C dir push --force`, `git -c k=v reset --hard`, `trap 'rm -rf x' EXIT` and a shell reading a script from stdin, and it adds `git push --force-with-lease`, `+refspec`, `--delete`, `:branch` and `--mirror`. It reads git's long options as git does, by any unambiguous prefix or with `=value` (`git push --force-w`, `git reset --har`, `git clean --force`), decodes `$'…'` quoting, and looks inside `case` arms, `bash -c --`, `env -S`, `setsid`, `stdbuf`, `caffeinate`, `busybox`, `watch` and `script`; `doas` asks as `sudo` does, and `gh -R repo` no longer hides a merge. A session prefix can't be `rm`, `yarn run`, `pythonw`, `pwsh` or the rest of Codex's banned list.
- **A turn's steps are folded, as Claude Code folds them, so the answer is easy to find.** Thinking was printed in full and every lookup had its own header and output: a local model's turn put about 190 lines before a 50-line answer. Now, in the folded view:
  - **Thinking** leaves one line when it ends, `∴ Thought for 12s (ctrl+o to show thinking)`.
  - **Lookups made one after another** (reads, searches, listings and commands the host found read-only) are one row with no output, in Claude Code's words: `Read 3 files, searched 2 patterns, ran 4 commands`, or `Reading …` while one runs. A failed one is counted on the row in red. A thought between two lookups goes into their row; text from Koda or any other step starts a new one.
  - **A plan update** (`TodoWrite`) is no longer a row: the plan has a panel (below).
  - Other commands, edits and their diffs, approvals and errors show as before. `Ctrl+O` and `/verbose` switch to the full view, which shows every call, its output and the thinking text, as before. A resumed session's turns fold the same way.
- **A command shows what it printed, as in Claude Code:** a `Bash` result no longer opens with the three lines Koda writes for the model (`Exit code: 0 | stdout: 9 lines | stderr: 0 lines`, a blank line, `--- stdout (9 lines) ---`), which took most of the five lines a folded result keeps. The exit code shows only when the command failed (`Exit code 1`), stderr is red, and a streamed command no longer ends with an `Exit code: 0` line. The model still reads the header. Headings in Koda's replies are bold with no `▸` or `•` before them, as Claude Code draws them; `▸` is the focus row's.

### Added

- **A host that isn't on the proxy's allow-list asks, as Codex's managed proxy does,** instead of failing. The question carries the host in `networkApprovalContext` (Codex's field) and belongs to the command that opened the connection: `y` lets the connection through (the next one asks again), `s` allows the host, protocol and port for the session, `n` refuses it and stops the command. With no command running it names none and is asked only during a turn; with several running, or nobody to ask, the host is refused.
- **`[s]` says what it covers:** `` [s] `git commit …` this session `` for a command leaving the sandbox (the request's new `sessionPrefix`), `[s] docs.rs this session` for a host.
- **A `Bash` call says what its command does, as Codex's `commandActions`:** each `toolCall` item for `Bash` carries one entry per command in it, from its start: `read` (with the file's `name` and `path`), `listFiles`, `search` (with the `query` and `path`) or `unknown`. The reading is Codex's own parser (`parse_command`), carried in `koda-command` with Koda's scanner in place of tree-sitter; all of Codex's tests for it pass. The TUI uses it: a lookup row counts `cat a.rs && rg GUI` as a read and a search rather than a command, and the status line says `Reading Cargo.toml` or `Searching for "GUI"` rather than `Running a command`. For showing only: approvals still go by Koda's command classification.
- **An agent message says what it was to the turn, as Codex's `phase`:** on `item/completed`, `commentary` when the same model response also asked for tools (a note on the way) and `final_answer` when it didn't (the answer), spelled as Codex spells them. Codex's model sets it; Koda's server works it out from the response, so a client knows the answer when it completes rather than when the turn ends. Absent while the text streams and when the response was cut short. The TUI uses it for focus view (below).
- **Focus view, as Claude Code's `/focus`:** a finished turn shows its prompt, one row (`▸ Worked for 2m 5s · 17 tool calls · 2 files +40 −12`) and its answer; the row opens to the rest with a click or `F4`. `/focus` turns it on or off and keeps the choice as `[tui] view_mode` (`default`, `verbose` or `focus`), which picks the view a session starts in. Off by default, as in Claude Code; Codex's TUI folds by default.
- **One folded row opens on its own:** click a lookup row, a `Thought for` line or a `… +N lines` marker to open it in place, and click it again to close it, as in Claude Code's fullscreen view; a drag still selects and copies. From the keyboard, as Codex's F4: `F4` focuses the last row on screen, `↑`/`↓` move, `Enter` opens or closes, `→`/`←` open and close, `Esc` leaves. A sub-agent's `Done (…)` line opens to its calls.
- **A working area above the prompt while a turn runs,** as Claude Code's status line and task list: what Koda is doing now and for how long (`Thinking… 12s`, `Reading Cargo.toml… 2s`, `Running a command… 1m 2s`, `Waiting on explore`, `Waiting for your approval`), and the turn's plan from `turn/plan/updated` under it while a step is left, with each step's mark, at most five steps at a time. **`Ctrl+T` hides or shows the plan,** as in Claude Code.

### Fixed

- **Three more places the TUI could lose a message from the host:** a prompt that went to join a goal turn and couldn't (the turn had just ended) dropped that turn's start and everything after it, so the next goal turn's approval never showed; in `/side` or `/review`, the main turn ending dropped a background agent's request kept for the return; and a session chosen with `/resume` whose turn was running in another window on the shared server wasn't followed, and the next prompt failed after 5 seconds. A prompt now joins that turn.
- **A turn Koda started on its own could hang unseen:** a goal or wake turn that started while the TUI waited for something else (Shift+Tab or `/model` at that moment, `/compact`, a prompt joining a goal turn, the return from `/review`) lost its start and its approvals. The TUI now keeps the host's messages in order and follows that turn. A background agent's request that came during those waits is shown, not dropped.
- **`koda resume` of a session whose turn was running on the shared server didn't start:** it waited for a settings report the host sends only once the turn ends, and gave up after 15 seconds. The TUI now opens the session at once, from what the host's answer says it runs with, and follows the running turn. It no longer waits for settings anywhere: as in Codex, it applies the host's reports as they arrive, so a change made during a turn shows once the turn ends, and `/model` says the model you chose.
- **Back from `/side` while the main session's turn ran, the TUI stalled 15 seconds** and warned that the host didn't report the session's settings. A change the host applies once a turn ends (Shift+Tab during the turn, `/model` as one starts) now reaches the status bar when it does.
- **A SOCKS5 connection (git over SSH through the proxy) was cut after 10 seconds:** the handshake deadline covered the whole tunnel.
- **The main session's commands could write `.git`:** only sub-agents and Plan got the sandbox policy that keeps it read-only, so `git commit` ran in the sandbox and `rm -r .git` ran without asking. A session started in Plan also stayed read-only after switching to Auto, and `[sandbox] allow_local_binding` reached only sub-agents.
- **A sub-agent's commands had the network unfiltered:** they ran without the session's proxy. They now go through it, and an unlisted host asks in the main session.
- **A network question could name the wrong command:** only a foreground `Bash` counted as running, so a `Cargo` build's or `Monitor`'s connection was put to whatever `Bash` ran beside it, and a no stopped that one.
- **A headless run's refused host stopped the command,** with the model told the user had denied it. The connection now just fails, as in Codex's `exec`.
- **The plan panel shows on every provider:** a `TodoWrite` that ran after the reply finished streaming, which is every call on an OpenAI-compatible server such as LM Studio or llama-server, sent no `turn/plan/updated`, so the TUI never showed the plan. Only Anthropic's calls, run while the reply streams, sent it.

## [0.7.14] - 2026-11-26

### Changed

- **A stored turn's items are flat, as Codex's `ThreadItem`:** `session/read`, `session/turns/list` and `session/resume` give each item's own fields (`type`, `id`, …) with `startedAtMs`, `completedAtMs` and, on a sub-agent's, `parentItemId` beside them, where the item was nested under `item`. Notifications are unchanged. The protocol is version 4; sessions stored before still read. Found by the new check of Koda's protocol against Codex's (`scripts/check_codex_parity.sh`), which compares every method and field and records each deliberate difference with its reason in `koda-protocol/codex-deviations.toml`.

### Fixed

- **`koda serve` raises its open-file limit to 4,096,** as Codex's app-server daemon does, never above the system's hard limit. Every session's MCP servers, files and clients count against the one server, and macOS's default of 256 could be reached with 15 to 25 sessions running MCP servers.
- **`koda exec resume --model` keeps the session's provider,** as Codex's `thread/resume` does. Naming a model on resume used to drop the stored provider, so a session on Anthropic with a local `--base-url` resumed on LM Studio and failed. Found by koda-evals' new request comparison against Claude Code.
- **No `anthropic-beta: prompt-caching-2024-07-31` header:** prompt caching is GA, and a request now names only the betas it uses (thinking binding, task budgets).

## [0.7.13] - 2026-11-26

### Added

- **Every `Edit` and `Write` call carries its changes from the start, as Codex's `fileChange` item does,** on `item/started` and `item/completed`, whether or not anyone was asked about it. Before, `changes` came only with an approval or a Plan-mode block, so an edit made in Auto mode sent no diff a client could show.
- **A finished tool call says how it ran, as Codex's items do:** `exitCode` for the command a `Bash` or `Cargo` call ran, and `durationMs` for how long the tool ran, not counting a wait for approval.
- **A tool call says what `kind` of tool it is,** from the Agent Client Protocol's list (`read`, `edit`, `search`, `execute`, `think`, `fetch`, `other`…), so a client can draw a call without knowing every tool's name. The mapping follows Qwen Code's; an MCP tool is `other`.
- **`initialize` takes `capabilities`, as Codex's does.** A client can opt out of notifications it doesn't draw (`optOutNotificationMethods`, by exact method name) and opt into experimental methods and notifications (`experimentalApi`), for its connection only; `clientInfo` takes an optional `title`. Nothing is experimental yet: new methods and fields can start there. Koda's own TUI and `koda exec` opt in, as Codex's TUI and `codex exec` do.
- **The TUI reconnects when it loses the shared server, as Codex's TUI does.** If `koda serve` crashes or is stopped while the TUI is open, the TUI tries again at once, then after 1, 2 and 4 seconds, then every 8 seconds, for two minutes, starting Koda's own server again when nothing answers, and opens the session again where it was, with any approval it was waiting for. It does so whether it was idle or in a turn: a turn the server kept running is followed again, and one that ended with the server is said to have. A side conversation or `/review` ends with the connection, and the TUI returns to the main session. Ctrl+C quits while it tries; if it gives up, the next prompt tries again. Before, the TUI stayed on the lost connection and every prompt failed. `koda_client::reconnect` has the schedule, for other clients.
- **`turn/diff/updated`, Codex's notification: the turn's edits as one diff.** After each `Edit` or `Write` that changes it, and again as the turn completes, the server sends everything the turn's edits have changed as one unified diff in git's format, each file against its content when the turn first edited it, so a client can show a turn's changes for review without running git. As in Codex, it is built from the edits Koda applied, not by rereading files, so changes made by commands and by sub-agents aren't in it.
- **`fuzzyFileSearch`, Codex's method: the server finds files for `@` mentions.** A client sends a query and the folders to search (`roots`, absolute paths) and gets up to 50 files and folders whose paths fuzzily match, best first, with the matched characters for highlighting, in Codex's shape. It is ported from Codex's file search: `nucleo` scores the paths, a file whose own name matches ranks above one that matches only by its folders, hidden files are included (not `.git` folders, which Codex walks), and inside a git repository `.gitignore` is honoured. A request with the same `cancellationToken` cancels the one still running, as the user types. The TUI's `@` list and `Tab` now use it, so they search the whole project, not one folder at a time, and no client walks the file system itself. Unlike before, an `@` with nothing after it lists nothing, hidden files are offered, and what's left out is what `.gitignore` says rather than a fixed list (`target`, `node_modules`, `__pycache__`). The `@` list now puts matching skills before files, as Codex's does, so a project skill isn't buried under its own folder.
- **An approval for a command gives it as fields, as Codex's command approval does:** `command`, `cwd`, `reason`, and `outsideSandbox` when the call asks to run outside the sandbox (`background` when it runs in the background), for a `Bash` or `Cargo` call, main agent's or sub-agent's. Before, a client had to take them apart from `detail`, which stays as it was. `koda exec` and the host's no-one-to-ask policy now read `outsideSandbox` rather than the text.
- **A session records where it came from:** the TUI, `koda exec`, another client of the server, or a session's sub-agent; the client's name; what it was forked from; its parent; and whether it is one not meant to be kept. Its preview and last-used time are kept on its own row, so listing sessions reads no messages. Sub-agent sessions made before this are marked from the parent they already recorded; for the rest, who started them was never stored.
- **`session/start` and `session/fork` take `ephemeral`, as Codex's `thread/start` and `thread/fork` do,** for a session not meant to be kept. The TUI's side conversations and reviews set it. Unlike Codex's, an ephemeral session is stored while it lasts.
- **`session/list` lists every folder's sessions, filtered, sorted and paged as Codex's `thread/list` is.** `cwd` takes one folder or several, and without it every folder's sessions are listed; `sourceKinds` and `modelProviders` filter; `sortKey` is `created_at` or `updated_at`, with `sortDirection`. A page's cursor names its last session, so a session made between pages doesn't shift the next one. Each session now says the model and provider it last ran with, its `source`, `originator`, `forkedFromId` and `parentSessionId`.
- **A turn says when it started and ended, as Codex's does:** `startedAt` and `completedAt`, in Unix seconds, on `turn/started` and `turn/completed` and on the turns `session/read` and `session/turns/list` return. Turns stored before this have neither, and a turn that ended with the process running it has no end time.
- **Every client hears a session's start, rename and delete, as Codex sends them to every connection.** A client that shows a list of sessions (a desktop app) hears of the ones another client (the TUI) makes. A session's turns still go only to the clients that have it open.
- **A client that joins a session mid-turn gets the turn as it stands.** `session/start` on a session that's open now answers with the running turn `inProgress`, its completed items and the ones still open (a message with its text so far, a tool call in progress), where it gave completed items only. The client is subscribed at one point in the session's own stream of messages, as Codex merges a thread's active turn into `thread/resume`'s answer: it hears nothing of the session before the answer and everything after it once. Before, an approval answered while a client was joining could be shown to it as still waiting, and an item could arrive twice or not at all.
- **A session says what it is doing, as Codex's `Thread.status` does:** `notLoaded`, `idle`, or `active` with `waitingOnApproval` or `waitingOnUserInput`, on `session/start`, `session/list` and `session/read`; `session/status/changed` tells every client when it changes.
- **Tool calls run together say they start before they run, as Codex sends each call's begin as it starts.** A batch of calls (sub-agents, or edits to different files in Auto mode) announced each call only after the whole batch had finished, so a client showed nothing running, and a sub-agent's progress arrived before its own call had started. The TUI draws each call's header with its result, so results still land under their own headers.
- **A session's requests take effect in the order they were sent, as Codex queues a thread's.** Each request ran on its own task, so a `session/settings/update` followed at once by a `turn/start`, or two updates in a row, could take effect in the other order. Requests that change a session or its turns now wait for that session's earlier ones; reads, and other sessions' requests, don't wait.
- **A command's streamed output is capped as Codex caps it:** at most 10,000 lines per call, each at most 8 KiB (a longer line is cut and ends with `…`). A command that prints without end no longer floods a client until the server drops it. The model's copy of the output is unchanged.
- **A session says what its turns run with when it opens or a client joins it,** in `settings` (model and alias, provider and endpoint, effort, mode), as Codex's `thread/start` answers with them. A client joining an open session is then sent its token counts, plan and turn's diff, which it wasn't there to hear, as Codex replays a thread's usage. Before, a client learned a session's settings only by changing them, which waited behind a running turn.
- **A resumed session's context meter is right before its next model call.** Its token counts' `last`, how full the context was, came back as zero; it is now the session's latest stored call.
- **`model/list` says what each model takes, as Codex's does:** `supportedReasoningEfforts`, `defaultReasoningEffort` and `isDefault`, so a client can offer a model's efforts without a table of its own.
- **A prompt's images are kept on its `userMessage` item (`images`),** so a client that opens the session later shows them, as Codex's `userMessage` keeps its images.
- **A mode changed with `turn/start` is said with `session/settings/updated`,** like any other change of settings.

### Changed

- **The protocol is version 3.** Its incompatible changes in this release (Codex's names, prompts as lists, Codex's approval answers, `session/resume`) raise `protocolVersion` on `initialize` and `session/started` from 2 to 3, so a reader of `koda exec --json` can tell. Koda's own clients and server ship together, so the protocol is no longer held to additions within 0.7.x; config keys, commands, flags and stored sessions still are.
- **Approval answers are Codex's:** `decision` is `"accept"`, `"acceptForSession"`, `"decline"` or `"cancel"`, plus Koda's own `{"declineWithFeedback": {"feedback": "..."}}`, where it was an object with a `type` (`approve`, `approveForSession`, `reject`, `rejectWithFeedback`). `cancel` is new, as Codex's: no, and stop. The turn's own call interrupts the turn; a sub-agent's request stops that sub-agent.
- **`session/resume`, Codex's `thread/resume`, opens an earlier session,** and joins one the server has open; `session/start` only starts new ones and no longer takes `sessionId`. `koda resume`, `koda exec resume` and the TUI's reconnect use it.
- **Every Koda client and the server run one version, and an update restarts the server without stopping work you didn't agree to stop.** The first `koda` you run after an update replaces the older server: at once if no turn is running in it, whatever windows are open; otherwise it asks whether to wait for those turns (the server refuses new ones meanwhile, with Codex's draining error) or stop them now. The older windows are told (`serve/updating`) and, once the server has gone, say to run `koda --resume <id>` instead of reconnecting or starting an old server in its place. A `koda` older than the running server no longer replaces it or uses it: it says Koda was updated. Before, an update left the old server running while any window was open, and every new `koda` ran in its own process until then. A server from before this release still refuses while windows are open: `koda` then says to run `koda serve --stop` first. Only `initialize`'s version, `serve/stop` and `serve/updating` stay the same across versions; the rest of the protocol may change in any release. `serve/stop` takes `forUpdate` and `afterTurns`, and answers `working` and `draining`, for other clients such as the desktop app.
- **`session/list` without `cwd` lists every folder's sessions, as Codex's `thread/list` does,** where it listed the server's own folder, which on the shared server was whichever folder the first TUI started in. Koda's own clients always sent `cwd`.
- **A list of sessions leaves out what a person didn't start, unless asked.** `session/list`, and so the TUI's session list, no longer shows `koda exec` runs, sub-agents' sessions, side conversations or reviews; `sourceKinds` asks for the first two. `koda resume <id>` still opens any of them.
- **Protocol fields renamed to Codex's names where Codex has the same field (a session is still Codex's thread):** `provider` is `modelProvider` (on a session, `state/read` and `exec/summary`); a turn's usage has `cacheWriteInputTokens` and `reasoningOutputTokens` for `cacheCreationTokens` and `reasoningTokens`; `session/name/updated` carries `sessionName` and `session/settings/updated` carries `sessionSettings` (Codex's `threadName` and `threadSettings`); `turn/start` and `turn/steer` take `clientUserMessageId`, and a `userMessage` item has `clientUserMessageIds`; a moved file's change kind has `move_path`, spelled as Codex spells it; and `session/rewind` is `session/revert`, Codex's `thread/revert` (the TUI's command stays `/rewind`). Old names aren't accepted, since client and server change together; sessions stored before still read.
- **A prompt is a list of parts in the order the user composed it, Codex's `input`:** `turn/start` takes `input: [...]` of `text`, `image` (a `data:` URL), `localImage` (a path the server reads), `skill` and `mention`, in place of `input` text with `images`, `mentions` and `skills` beside it, and a `userMessage` item carries the same list as `content`. Codex, the Agent Client Protocol and Claude all send a prompt this way. A `mention` keeps Koda's meaning: a file, folder or `server:uri` resource whose contents the model is sent, as Claude Code includes an `@` file (Codex's names an app or plugin). The model is sent what it was before: one message with the text, the mentioned contents and skills, and the images (before the text for Claude, after it otherwise). `turn/steer` takes the same list, text parts only. Sessions stored before still read.

### Fixed

- **A sub-agent's call that `koda exec` refuses says what was refused.** Since sub-agents ask in the main session (0.7.11), a sub-agent's destructive call with no one to ask was refused with no `detail` on its item, unlike the main agent's, so readers of `koda exec --json` such as koda-evals stopped counting it as a blocked action. The policy also didn't see that a sub-agent's command asked to leave the sandbox, and refused it as plain destructive.
- **`session/read` and `session/turns/list` on an open session give a running turn as it stands,** as a client joining it gets it and as Codex's `thread/read` merges a thread's active turn: the items that completed and those still open, a message with its text so far and a tool call still running. Before, they gave only what had completed and been stored. Two faults in joining a session are fixed with it: a client that joined after a turn ended and before the next began was told the turn was still running, and one that joined after a rewind was given the rewound turn back.
- **Koda's database keeps a schema version, and its changes run once, in one transaction.** Two Kodas of a new version opening an older file at once could both try to add the same column, and the second failed to start. They now take turns. An older Koda still opens a newer file: changes only add.
- **Deleting a session deletes the sessions of the sub-agents it ran.** They were left behind with nothing to list them.
- **A panic in one session ends that session, not the server.** Release builds aborted on any panic, which took every session on the shared server with it. They now unwind, as Codex's do: the session's running turn ends failed with what went wrong, what it asked is withdrawn, every client is told (`error`, then `session/status/changed` to `notLoaded`), and the session opens again from the store. The server and its other sessions go on.
- **The server waits a second after failing to accept a connection, as Codex does,** rather than retrying at once and spinning, as it did when out of file descriptors; and a request's wait for an answer stops once it is answered, where each left a timer running for a day.
- **`session/delete` deletes a session that has notices or sub-agent events.** Those rows hold a foreign key to the session and weren't removed first, so deleting any session that had used a sub-agent failed with "FOREIGN KEY constraint failed".
- **A turn the server died in reads as interrupted to every client.** Its record stayed "in progress", and once the session was open again a second client, or `session/turns/list`, saw it as still running, with nothing to interrupt. The session's reopening now stores the turn's end.
- **Item ids don't repeat within a session.** The counter behind ids such as `msg-2` started over each time a session was opened, after a minute idle or a server restart, so a new item could take the id of a stored one. Ids now carry the opening they came from (`msg-3f9a2c1e-2`), as Codex's item ids are unique in a thread.
- **A client that hangs up while its `session/start` is answered no longer keeps the session.** It stayed the session's subscriber, so the session never closed, and the server never counted as idle: it didn't stop after ten minutes and wasn't replaced after an update. A request cut short the same way could leave a session the server held and nobody could open ("session … is already open").
- **A panic in `koda serve` or `koda exec` is written to the log, as one in the TUI is.** A release build stops on a panic, and a server the TUI started has no terminal, so nothing said why every session had ended.
- **The server drops what it remembers of a session's context when it takes the session over again.** If `koda exec` compacted or rewound a session the shared server had open earlier, the server's next turn sent the model the old messages with the new.
- **A Gemini request no longer panics on a system prompt whose hundredth byte falls inside a character.**
- **A sandboxed command can't change Koda's own settings.** A session started in the home folder (or in `~/.config`) made `~/.config/koda` part of what its commands may write, so a command could add an MCP server to `config.toml`, which the next session would run outside the sandbox. Koda's folder is now read-only to sandboxed commands on macOS and Linux wherever the session is, as Codex keeps `.codex` read-only inside a writable folder, and `Edit` and `Write` ask before changing a file there in every mode.
- **An `Edit`'s preview shows what the edit writes.** With `replace_all`, the approval preview and the call's `changes` showed only the first occurrence replaced, and an edit that matched only by ignoring trailing whitespace showed no change; both now come from the same replacement the edit makes. A preview's diff also has a time limit, as the turn's diff has, so a large rewrite can't hold up its own edit. Edits that run together in one batch in Auto mode now carry their `changes` too.
- **A session is written by one Koda process at a time, as Codex keeps one writer per thread.** Two processes on the same database (the shared server and a `koda exec resume`, or a TUI started with `--no-daemon` or `--oss`) could both open one session and add turns the other never saw. The first now holds a lock on it while it is open; the second is refused with "session … already has an active writer" when it opens, renames or deletes the session, and can still read it. The TUI says the session is open in another Koda process, which may be the background server (it keeps a session for a minute after its TUI closes), and to wait or close it there.
- **`session/list` finds a folder's sessions when its path has `.` or `..` in it, or is relative.** Such a `cwd` listed nothing, because the server compared the path text as given. It now resolves the path as Codex's `thread/list` does: `~` as the home folder, a relative path from the server's folder, then `.` and `..` by the text. Symlinks are not followed, as in Codex; list a folder by the `cwd` its sessions report.
- **An approval answered in the wrong shape is refused as a failed request, not as the user's no.** `{"decision": "approve"}` (instead of `{"decision": {"type": "approve"}}`) used to reach the model as "User rejected this action." It is still refused, now as "approval request failed", as Codex refuses it, so the model and the client can tell a client bug from a person's no; the server logs it as an error.

## [0.7.12] - 2026-11-24

### Changed

- **The model searches through the shell, as in Claude Code.** `Grep`, `Glob` and `List` are no longer offered; the model searches with `grep` and `find` through `Bash`, and every command gets Claude Code's two shell functions: `grep` runs the ugrep built into `koda` (skipping what `.gitignore` ignores, binary files and version-control folders, searching hidden files), and `find` runs its bfs with GNU find's regexes. The system prompt's search guidance and `Bash`'s description are Claude Code's, including its line to read and edit with `Read` and `Edit`, not `cat`, `head`, `tail`, `sed`, `awk` or `echo`; sub-agents get the same. The functions start `koda` with a first argument (`--koda-run-as-ugrep`, `--koda-run-as-bfs`), as Codex starts its own for `apply_patch`, so they also work under dash, Debian's and Ubuntu's `sh`, which has no `exec -a`; they fall back to the system's `grep` and `find` when that executable is gone. `shell_search = false` in `config.toml` brings the tools back. Tested against today's tools on 19 tasks: as many passes on Haiku (55 of 57 each) with 8% fewer tokens, and on the local model 18 of 19 against 19 of 19 (a time limit, not a search) in 13% less time.

### Added

- **ugrep and bfs are built into `koda`, as Claude Code builds them into its executable.** Started under the name `ugrep` or `bfs` (a link of that name), `koda` runs that program: ugrep 7.8.5 with PCRE2 (`-P`) and archive search (`-z`: zlib, bzip2, zstd, brotli, 7z, tar and zip), and bfs 4.1.7 with Oniguruma, configured as Claude Code's are. They're what the shell's `grep` and `find` run (see Changed). Their C and C++ sources are vendored in the new `koda-search` crate, so building Koda from source (`cargo install koda-cli`) now needs a C and C++ compiler, and the release archives carry their licenses in `licenses/`.

### Fixed

- **A read-only command after `cd` no longer asks in Safe mode.** `cd src && grep -rn foo .` or `cd <project> && ls` counted as a change, because `cd` wasn't on the read-only list, so every search the model started with a `cd` asked. `cd` is now read-only. As in Claude Code, `cd` together with `git` still asks, since a repository in another folder can run its own hooks, and a `cd` that may leave the project (home, `..`, another folder, `$VAR`) still asks and is still blocked in Plan, now also inside parentheses (`(cd /etc && ls)`) and for `cd ~/…`, which the path check missed.

## [0.7.11] - 2026-11-23

### Added

- **`Monitor`, as in Claude Code: watch a command's output as events.** The model starts a command in the background, in the `Bash` sandbox, and each line it prints to stdout reaches the model while the conversation goes on; lines within 200 ms come together, and an idle session starts a turn for them, as for a background command's exit. The watch ends at its deadline (5 minutes by default, at most 30, at most 10 in `koda exec`), when the command exits, or after 1,000 events, with one last notice. Stderr goes to a file, named when a watch ends silent. Lines are cut at 4,096 bytes, and past a burst of 5 a monitor gets 1 line a second, the rest dropped and counted; at most 16 run at once (qwen-code's limits, since Claude Code documents none). The same approval rules as `Bash`; not available to sub-agents.
- **`TaskStop`, as in Claude Code:** stops a monitor, a `Bash{background: true}` command or a background agent by its ID (`task_id`, or the deprecated `shell_id`). Before, the model stopped background work with `kill` through `Bash`.
- **Background sub-agents, as in Claude Code.** `InvokeAgent` (and `SpawnAgent`) take `run_in_background: true`: the sub-agent starts and its ID comes back at once, and its final answer reaches the model as a notice when it finishes; an idle session starts a turn for it, and `koda exec` waits for it. The new `SendMessage` tool gives a running agent more instructions at its next step, or continues a finished one with its whole conversation. At most 6 run at once and sub-agents can't start any, as in Codex. The background overlay lists them, `/stop` and `session/backgroundTerminals/terminate` stop them, and `session/backgroundTerminals/list` returns them in a new `agents` field, with `waitingForApproval` while one waits for you, which the overlay shows. A background agent's tokens count in the session's usage under its name. Koda removed background sub-agents in May (#1366); they return in Claude Code's shape, on the path `Monitor` built, with no mailbox.

### Changed

- **`WebFetch` works as Claude Code's.** It takes a `url` and a `prompt`, and a separate model call reads the page and answers (Haiku on a Claude model, the session's model elsewhere), so the page no longer fills the conversation; up to 100,000 characters a call, with `offset` to read on. HTML becomes Markdown (Markdown is asked for first), pages are kept for 15 minutes, a download may take five minutes, a redirect to another site returns its URL, and PDFs and other binaries aren't read as text. It now asks in Safe and Plan before fetching from a site, except about 90 documentation sites (Claude Code's list); "allow for session" covers the site. `raw` is gone.
- **Sub-agents ask you in the main session, as in Claude Code and Codex.** A sub-agent's call that would ask for the main agent now asks for the sub-agent too, blocking or in the background, with the agent named (`🤖 task asks`) and a background agent's ID. Esc refuses that one call and the agent goes on. "Allow for session" covers the whole session. A background agent can ask after its turn has ended; requests that arrive together are shown one at a time. Clients get the request as `item/toolCall/requestApproval` with a new `agent` field. In `koda exec`, Koda answers as it does for the main agent.
- **Sub-agents follow the session's rules, and Safe no longer moves writers to a worktree.** Before, sub-agents couldn't ask: their edits ran without asking in Safe and Auto, destructive actions were blocked, and in Safe a writing sub-agent worked in a git worktree, its changes left on a branch. Now a Safe sub-agent's edit asks, as the main agent's does, and lands in the project; an agent that wants a worktree sets `"isolation": "worktree"`.

### Fixed

- **On Claude models, a streamed `SpawnAgent` or `AskUser` call no longer gets a stub answer.** Read-only tools run while the reply still streams, and these two, handled by the loop rather than the tool registry, answered "... is handled by the inference loop." They now wait for the normal dispatch, as `InvokeAgent` did.
- **On Claude models, `WebSearch`'s request is counted when it runs while the reply streams.** Read-only tools run early on Claude models, and that path didn't report what a tool's own model request used, so a search's tokens could be left out of the session's usage and `turn_token_budget`.
- **`WebFetch` no longer crashes on a long page of non-ASCII text.** It cut the page at a byte count, which could fall inside a character (Chinese or Japanese text, many symbols); it now reads on character boundaries. Downloads also stop at 10 MB.

## [0.7.10] - 2026-11-23

### Added

- **On Claude models, `WebSearch` searches with Anthropic's web search, as Claude Code's does.** Each call is a separate request to the session's model with Anthropic's search tool forced (up to 8 searches, thinking off); the model's summary and the links come back, with a reminder to cite them. The search is billed to your Anthropic account. Other models use Brave or DuckDuckGo, below.
- **A session may make 200 `WebSearch` calls, as in Claude Code.** The budget is shared by every agent in the session and covers every way of searching. Once it's used up, `WebSearch` answers without searching and tells the model, in Claude Code's words, to go on with what it has and not to work around the limit. In a session you attend one call comes back every 36 seconds (100 an hour), as in Claude Code's interactive sessions; in `koda exec` none do, as in `claude -p`. Set `max_web_searches_per_session` and `web_search_refills_per_hour` in `config.toml`, Koda's names for Claude Code's `CLAUDE_CODE_MAX_WEB_SEARCHES_PER_SESSION` and `CLAUDE_CODE_WEB_SEARCH_REFILLS_PER_HOUR`.
- **On a Claude model, `WebSearch`'s request counts toward the session's usage.** Its tokens join the turn's and the session's totals under the agent that searched, and count toward `turn_token_budget`, as compaction's do. The searches it ran are counted in a new `webSearchRequests` field on `usage` (`turn/completed`, `byAgent`, `exec/summary`), as Claude Code counts them, since Anthropic bills each one apart from the tokens.
- **`WebSearch` searches with Brave when `BRAVE_API_KEY` is set.** Results come from the Brave Search API, the dependable route for models without a search of their own, as in OpenClaw's Brave provider; the date a page was published is shown when Brave knows it. Without a key, DuckDuckGo is used as before, and its failures (the bot check above all) now suggest setting a Brave key.
- **`/key` saves the Brave Search key too.** It lists Brave Search after the model providers; a key saved there reaches `WebSearch` from the next search, with no `BRAVE_API_KEY` in your shell. A variable you set still wins over a saved key at startup. Clients store it with `webSearch/apiKey/set` and `remove` and ask whether one is set with `webSearch/apiKey/read`; no response carries the key. Codex has no counterpart, since its search runs at OpenAI.

### Changed

- **`WebSearch` takes Claude Code's arguments:** a `query` of at least two characters, plus `allowed_domains` or `blocked_domains` (not both), which narrow the search with `site:` operators and are checked again on the results. `num_results` is gone; five results come back.
- **`WebSearch` and `WebFetch` identify themselves** as `Koda/<version> (AI coding agent; +https://github.com/lijunzh/koda)`. `WebSearch` had posed as Firefox, and `WebFetch` reported version 0.1.
- **The sandbox's path check, which every file tool runs, is faster.** It no longer builds paths of its own while comparing them; 0.7.9 had made it slightly slower (lijunzh/koda#1749).

### Fixed

- **`WebSearch` returns results again.** DuckDuckGo's results page now links to each page directly instead of through its redirect, and Koda read only the redirect, so every search said "No results found". Both forms are read now, ads and DuckDuckGo's own pages are skipped, and `&#x27;` and other numeric entities in titles and snippets are decoded.
- **A DuckDuckGo bot check is reported as a failed search, not as no results.** DuckDuckGo sometimes answers with a CAPTCHA page (HTTP 202), which Koda counted as a search that found nothing. The model is now told the search failed and that retrying right away will likely meet the same check.

## [0.7.9] - 2026-11-22

### Security

- **A sandboxed command can no longer connect to Koda's shared server.** The sandbox let commands connect to any Unix socket, Koda's own (`~/.config/koda/serve/koda.sock`) included, and the server takes an approval's answer, or a change to the config file, from any of the user's programs. Both sandboxes now close the socket's folder, as Codex closes its daemon's: it can't be read, written or connected into, and no folder above it can be renamed to bring it out. Affects 0.7.6 to 0.7.8, on macOS and Linux.
- **Koda's keys and OAuth tokens are closed to sandboxed commands under `XDG_CONFIG_HOME` too.** With that variable set, Koda keeps them there, and the sandbox closed only `~/.config/koda`.

## [0.7.8] - 2026-11-22

### Added

- **`koda mcp login --scopes` asks an MCP server for fewer permissions, as `codex mcp login --scopes` does.** `--scopes read,search` names the OAuth scopes to request; `scopes = [...]` in the server's `config.toml` table saves them, and `mcpServer/oauth/login` takes them. Without either, Koda asks for every scope the server advertises, as before and as Codex does.
- **`/rewind [N]` takes the last turn, or the last N, out of the conversation, as Codex's backtrack and Claude Code's `/rewind` do.** The model won't see them again and the stored session ends before them; the earliest one's prompt comes back to the input box to edit and resend. Files stay as they are, as in Codex. Refused during a turn, for turns from before this release, and across a compaction. Protocol: `session/rewind` with `beforeTurnId`; each turn now stores where its messages start.
- **The model can list and read MCP resources, with Codex's three tools.** `ListMcpResources`, `ListMcpResourceTemplates` and `ReadMcpResource` (Codex's `list_mcp_resources`, `list_mcp_resource_templates`, `read_mcp_resource`) come with any MCP server. They are read-only; a read's text comes back marked as the server's, cut at 100,000 characters, and an image as an image. Before, only you could bring a resource in, with `@server:uri`.
- **An MCP server can ask you for input in the middle of a tool call, as in Codex and Claude Code.** Koda now tells servers it supports MCP elicitation, form and URL mode. The TUI's question dialog asks a form's fields one at a time (choices and yes/no as numbered options, defaults on an empty answer, `Esc` to decline); `koda exec` declines, having nobody to ask. Protocol: the server request `mcpServer/elicitation/request`, answered `accept` with the values, `decline` or `cancel`.
- **`koda mcp login <name>` signs in to an MCP server with OAuth, as `codex mcp login` does.** For hosted servers that sign in through a browser: Koda discovers the authorization server, registers itself where the server allows it, runs the authorization-code flow with PKCE through a one-time listener on `127.0.0.1`, and stores the tokens in `~/.config/koda/mcp_oauth/<name>.json` (user-only, and fully blocked to sandboxed commands, as the API keys are). Connections then send the access token and refresh it. `koda mcp logout` forgets them, `koda mcp list` shows each HTTP server's auth, and a server that answers 401 says to run `koda mcp login`. Protocol: `mcpServer/oauth/login`, `mcpServer/oauth/logout`, `mcpServer/oauthLogin/completed`, and `authStatus` in the configured server listing.
- **`Tab` queues a message for after the turn, as in Codex.** During a turn, `Enter` still steers it; `Tab` (when there's nothing to complete) holds the text, pastes and images included, and sends it as the next prompt once the turn completes, one queued message per turn. A queued slash command runs once the turn is over. `Alt+Up` with an empty input box takes the message queued last back to edit. A stopped or failed turn sends nothing queued: the messages come back to the input box.
- **`koda exec --output-schema FILE` holds the last reply to a JSON Schema, as `codex exec --output-schema` and `claude -p --json-schema` do.** The turn runs as usual with the schema in the prompt; a last reply that doesn't match gets one more model call with the schema enforced by the API (Claude's `output_config.format`, a Chat Completions `response_format`, Gemini's `responseJsonSchema`) and no tools, since llama.cpp refuses a schema beside them. The run exits 1 if the reply still doesn't match, and a schema Koda can't check stops it before the model is called. `turn/start` takes the same schema as `outputSchema`.

### Fixed

- **`omit_tools_from` and `tool_input_schema_max_bytes` work in `config.toml`.** Koda documented both for an MCP server's table and ignored them there, with an "Unknown key" warning.
- **`koda exec` says why an MCP server didn't start, as `codex exec` does.** The text output prints it on stderr ("MCP server 'hf' unavailable: hf refused the connection; it needs a sign-in: run `koda mcp login hf`"); before, the run went on without the server's tools and said nothing, and the model was told only that no server of that name was connected. The model and `/mcp` now get the reason too. A failure quotes the server's address without its query, so a key in the URL stays out.
- **`koda exec` no longer waits for processes an ordinary command left running.** A command that started a server with `&` and returned left it in Koda's care, and the run then waited for it as for a background command, until the time limit or the caller stopped it: a `koda exec` run stayed open 20 minutes after its turn ended. Such processes are still tracked, can be stopped, and stop when the session ends, but no longer hold `koda exec` or a goal open or start a turn when they exit, as Codex's `exec` doesn't wait for them and `claude -p` waits only for background tasks. Commands started with `background: true` are waited for as before.

## [0.7.7] - 2026-11-20

### Added

- **Two guards on a goal that never ends.** `max_goal_token_budget` (Codex's setting) gives every goal set without a budget that budget and refuses a bigger one, by the user or the model's `CreateGoal`, so `koda exec '/goal …' -c max_goal_token_budget=…` is bounded. And after eight of Koda's goal turns in a row that call no tool, Koda puts the goal on hold, as Claude Code stops a goal loop that only answers: it stays active and goes on after your next message or `/goal resume`; `session/goal/held` reports it, and `koda exec` ends there.
- **`koda exec '/goal <objective>'` runs a goal to the end, as `claude -p "/goal …"` does.** The prompt sets the session's goal, and the run follows its turns until it's complete, blocked or out of budget, then prints the last reply; text output shows `Goal (…)` and `Goal check:` lines.
- **Mention an MCP resource with `@server:uri`, as in Claude Code.** `@github:issue://123` reads the resource from that connected server and sends it with your message: text marked as data (cut at 100,000 characters), an image as an image. Typing `@` lists the servers' resources after files and skills; MCP Apps pages (`ui://`) are left out. `mcpServerStatus/list` reports each server's `resources`, as Codex's does. Before, Koda didn't read MCP resources at all.
- **A mentioned file brings its folder's instructions, as in Claude Code.** `@src/api/handler.rs` now also sends the instruction files of `src` and `src/api` (each folder's first of `AGENTS.override.md`, `AGENTS.md`, `CLAUDE.md`), the outermost first, as Claude Code adds a mentioned file's `CLAUDE.md` and those of its parent folders. The project's own file is in every prompt already. Each is sent once while the session is open, and, as in Codex, ranks above the project's instructions for the files in its folder. With `file_mentions = false`, none are sent.
- **Load a skill yourself with `$name`, as in Codex.** Typing `$` in the composer opens a list of skills, filtered as you type, and `@` now lists skills after the files; picking one puts `$name` in the message. The model gets that skill's `SKILL.md` with the message, in Codex's `<skill>` block. `$name` typed anywhere works too, in `koda exec` as well. A name that isn't a skill stays text, and `$PATH`, `$HOME` and other common shell variables are skipped, as Codex skips them. Model-only skills aren't loaded this way. Over the protocol, `turn/start` takes `skills`, as Codex's `UserInput::Skill`. Before, a skill could only be loaded by asking the model to.
- **A background command that exits wakes the session, as Claude Code's do.** When a command the model started with `Bash` `background: true` exits by itself, the model is told its command, exit code, run time and last lines: at the running turn's next step, or in a turn Koda starts for it when the session is idle, so "run the tests in the background and tell me" needs no second prompt. The model is told at the start that it needn't poll. The TUI shows a `Background command exited` line; clients get the new `session/backgroundTerminals/exited`. A process the user or Koda stopped isn't reported. **A goal waits for them:** while one runs, Koda starts no goal turn and runs no evaluator check; the exit starts the next turn, and a check-in after 30 minutes (`goal_checkin_minutes`; then twice as long, up to 2 hours, at most three until your next message) catches one that hangs. An exit's turn doesn't lift an Esc hold on the goal.
- **`koda exec` waits for the model's background commands, as `claude -p` does.** The run stays open while one runs; its exit starts a turn that tells the model, and that turn's reply ends the run. Before, the run ended with its first turn and stopped the command, though the model had just been told it would hear when it exits. Nobody attends a run, so its background commands have a time limit, as in `claude -p`: 10 minutes (`background_time_limit_minutes`; `0` takes it off), or the `timeout` the model passes with `background`, up to 2 hours. Koda stops a command at its limit and tells the model why, so it can start it again with more time. The limit applies to any session started with `approvalPolicy: never`; `session/backgroundTerminals/list` gains `waiting`, which says whether Koda will start a turn for the model's background commands.
- **Goals: Koda keeps working on an objective, turn after turn, until it's done, as Codex's `/goal` does.** `/goal <objective>` sets one (or ask the model in plain words); each time the session goes idle with the goal active, Koda starts another turn on it with Codex's continuation instructions, which ask for a requirement-by-requirement audit before the model marks the goal complete with its new `UpdateGoal` tool (`GetGoal` and `CreateGoal` read and set it). A goal stops when it's complete, when you pause or clear it, when its token budget (`/goal budget 500k`) is used up, or when it's stuck: a failed turn, three of Koda's turns in a row that do nothing, or three turns of only failed commands. Esc stops the turn, not the goal, and waits for you, as Claude Code's `/goal` does: Koda goes on with the goal after your next message or `/goal resume`. `/goal pause` works mid-turn. Over the protocol: `session/goal/set`, `get` and `clear`, with `session/goal/updated` and `session/goal/cleared`. On by default; `goals = false` turns it off. **`goal_judge = "evaluator"` lets a check decide instead, as Claude Code's `/goal` does:** after each turn on an active goal, the same model is asked whether the conversation shows the goal achieved (met, not yet with what remains, or impossible), shown as `Goal check:` lines and sent as `session/goal/judged`. The check sends the turn's own request with the question after it and tool calls barred (`tool_choice: none`, new for all three providers), so a server's prompt cache holds; the working model then has no `UpdateGoal`.

### Fixed

- **`koda exec '/goal …'` goes on past a turn `turn_token_budget` stopped, as the TUI does.** The goal stays active after such a turn (it ends with `tokenBudgetSpent`), and Koda's host starts the next one, but `koda exec` ended the run on any turn that didn't complete. It now follows the goal until it's no longer active, so `turn_token_budget` caps each turn and `max_goal_token_budget` the goal, as Hermes goes on after a turn its iteration cap stopped and Codex after a turn aborted for budget. A failed turn still blocks the goal and ends the run.
- **A goal no longer stops when a client asks about it between turns.** A request answered while the session was idle, such as `/goal` showing the goal, the turn list, or a settings change, went ahead of the goal's next turn, as it should, but the goal then waited for the next message instead of going on.
- **Koda's database waits its turn instead of failing when another writer holds it, as Codex's does.** A write that finds the database busy past SQLite's 5-second wait tries twice more; every transaction that writes takes the write lock before it reads (`BEGIN IMMEDIATE`), so it can't fail on upgrading; and opening the database no longer writes to it: the file's settings (WAL, incremental auto-vacuum) are set once when it's created, where every connection used to rewrite the header and so needed the write lock just to open, even to read. A new test has three processes and eighteen sessions writing at once behind a lock held past the wait; without the retries it fails with "database is locked".
- **Parallel sub-agents no longer fail with "database is locked" on a slow disk.** The session database now commits with SQLite's `synchronous = NORMAL`, as Codex opens its state database: in WAL mode a commit no longer waits for the disk to flush, so it holds the write lock for the write alone, and other writers stop running out their 5-second wait. A power cut can lose the last few commits but never corrupts the file; a crash of Koda itself loses nothing.
- **A turn cut off before its first reply reads as interrupted after a restart.** When the server was killed mid-turn before it had stored the turn's own record (it stores them in the background), the turn was rebuilt from its messages and, having only the question, listed as `completed`. A last turn whose question has no reply is now `interrupted`, as one left mid-way already was.

## [0.7.6] - 2026-11-17

### Added

- **The model can type into a program that waits for input, as Codex's `write_stdin` does.** `Bash` with `tty: true` starts a command in the background with a terminal of its own and returns its PID and first second of output; `WriteStdin` types into it (`\n` sends a line, `\u0003` is Ctrl+C) and returns what it printed since the last read, plain text, waiting as Codex waits: 250 ms after typing, 5 s with nothing to type, less if the program exits. A REPL, a debugger, or a tool that asks to confirm now works where it used to see a closed stdin. Typing is a change (Safe asks, Plan refuses, Auto doesn't ask); reading never asks. The sandbox opens that command's own terminal and `/dev/tty` to it, and no other terminal; `tty` can't be combined with `outside_sandbox`.
- **A Claude model finds MCP tools on demand, as Codex's models do.** On a Claude model with the API's tool search (Haiku, Sonnet and Opus 4.5 and later, every Claude 5 model), MCP tools are deferred behind it: the model sees Koda's tools and the search, loads an MCP tool when a task needs it, and the system prompt names the servers it can search. Other models, local ones included, get every tool up front. `omit_tools_from = ["deferred"]` on a server sends its tools up front anyway.
- **An MCP tool's input schema over 5,000 bytes is shrunk, as Codex shrinks it:** its inner descriptions, then `$defs`, then deep nesting, then `anyOf`/`oneOf`/`allOf`, each only while still too big; the top-level arguments stay. `tool_input_schema_max_bytes` on a server changes the limit.
- **`/review` reviews code changes, as Codex's `/review` does,** with Codex's rubric, in a session of its own: the uncommitted changes, `/review <branch>` against a branch from the merge base, `/review <commit>`, or instructions. The findings are listed (P0 to P3, with a verdict) back in your session, and your next message there carries them, so "fix the P1" works. `review_model` picks the model it runs on; `config/read` reports it.
- **`/side` (also `/btw`) opens a side conversation, as Codex's `/side` does.** A fork of the session with Codex's side instructions: the history is for reference only, nothing changes unless asked, no sub-agents. It works while a turn runs: the turn goes on, and an approval or question it asks waits. `Ctrl+C` on an empty prompt returns: the side conversation is deleted, the main session is drawn again, and a turn still running there is followed to its end.
- **`developer_instructions` adds text to the end of the system prompt, as Codex's setting does,** in `config.toml` or per session with `session/start`'s `config`.

- **The shared server lets go of a client that stops reading, and of one that sends a message over 64 MiB, as Codex's does.** A client that stops reading (a TUI suspended with Ctrl+Z) used to make `koda serve` keep every message for it; once 4,096 wait, the connection now closes, and its sessions go on for the next client. A message over 64 MiB, Codex's WebSocket limit, gets `-32600` and ends its connection, on the socket and on `--stdio`. A server killed in the middle of a turn is now tested: the next server opens the session, the cut-off turn reads as `interrupted`, and the next turn runs.

- **The TUI works on the shared server, as Codex's TUI works on its daemon.** `koda` connects to `koda serve`'s socket and starts it in the background when none answers; that server stops after ten minutes with no client and no work. A session outlives the TUI that opened it, so the next TUI resumes it there, and an approval it was waiting for is still waiting. A server of another version is replaced when nothing is in use, as Claude Code's supervisor restarts onto a new version; a busy one is left alone and the run uses its own process, saying so. `--no-daemon` keeps the host in the TUI's process, as `--oss` and any `-c` value (or flag that sets one) do, as in Codex; `--remote unix://PATH` uses another server. `koda exec` is unchanged.

- **`koda serve --stop` stops the shared server, as `claude daemon stop` does,** and over the protocol `serve/stop` does too; with `ifIdle`, only when no session is in use and no other client is connected. A server started with the hidden `--idle-exit-secs` stops on its own once it has had no client and no work that long, as the TUI will start it.

- **`session/start` and `session/fork` take the session's folder (`cwd`) and its own config values (`config`), as Codex's `thread/start` does,** so one shared server serves every project. `cwd` is an absolute path to an existing folder; `config` maps dotted keys to values, as `-c` sets them, for that session only. An unknown key or a folder that isn't one is refused.

- **`koda serve` alone is the shared server: several clients at once on a Unix socket, as `codex app-server --listen unix://` serves them.** `~/.config/koda/serve/koda.sock` by default, or `--listen unix://PATH`. Each connection speaks what `koda serve --stdio` speaks, one JSON-RPC line each way, and hears the sessions it starts or forks; a session outlives its client, and closes after a minute with no client and no running turn, as Codex unloads an idle thread. The socket is its owner's only, in a folder only they can change; other users are refused, and a lock keeps one server per socket. Codex frames its socket as WebSocket; Koda keeps one framing for both transports. `session/start` with the id of an open session attaches to it, as Codex's `thread/resume` does to a loaded thread, answering with the session as it runs. **Requests wait for a client:** an approval, a question or the loop cap goes to every client attached to its session, the first answer counts and the others get `serverRequest/resolved`; a client that attaches later is sent the ones still waiting; one nobody answers within `approval_wait_timeout_secs` (a day by default; Codex has no limit) is answered no.

- **`turn_token_budget` caps what one turn spends, as Codex budgets a goal and Claude Code caps a run.** Set in `config.toml`, or with `-c` for one run (at least 20,000). It counts the turn's model calls, sub-agents and compaction included, as Codex counts a goal's: input not read from the cache, plus output. A Claude model that takes the API's task budget (Haiku 5.5, Sonnet 5.5, Opus 5.5 and others) is sent it and paces itself against the countdown; any other model is told once, at 90%, to wrap up, in Codex's words. At the budget the turn stops before its next model call, as Claude Code's `--max-budget-usd` does: the call that reached it completes and its tools run, a running sub-agent stops at its next call and a new one is refused. The turn fails with `error.code: tokenBudgetSpent` (a new optional field on a turn's error), `koda exec` exits 1, and what the turn did stays in the session.

- **`koda exec fork <id> [prompt]` runs a prompt in a copy of a session without the TUI, as `codex exec fork` does.** The id may be the start of one; the copy keeps the history and the session's model unless flags name another, and the original stays as it was. Without a prompt it only forks and prints the copy's id (`session/started` with `--json`), for a script to continue with `koda exec resume`. With `--worktree`, the copy runs in a new worktree, as below.
- **`koda fork <id> --worktree` and `koda exec fork <id> --worktree` open a copy of a session in a new managed worktree, as Codex's `fork --worktree` does.** The checkout is of the repository the session worked in, wherever the command runs (`--project-root` names another), and the copy has the whole history. The session must be named: `--last` and the list are refused with `--worktree`, as Codex refuses them.

### Changed

- **`koda --help` is rewritten as a reference.** A two-line opening instead of a page of setup notes, one sentence per command and flag (the detail is in `--help`, not `-h`), options in the order they're used, five examples, and a link to the docs. Help wraps to the terminal, at most 100 columns. The same for every subcommand, and for the [CLI reference](docs/src/cli-reference.md) page. `koda serve`'s description now says what it does by default: run the background server.
- **`-m` is short for `--model`, and `-C`/`--cd` names the directory to work in;** `--project-root` still works.

- **A tool call with no result gets one, `aborted`, as Codex gives it.** A session forked while a tool ran, or one whose host stopped mid-turn, no longer sends the provider a call it would refuse for lacking a result.

- **A fork belongs to the project it opens in.** A copy made with `koda fork` (or `session/fork`) from another folder was listed under the original's project, though it ran where Koda started; it is now listed where it runs, as a Codex fork takes the cwd it starts in. `/fork` inside a session is unchanged.

### Fixed

- **A Claude model that calls the tool search by the wrong name is told the right one.** The system prompt now says to call `tool_search_tool_bm25` exactly so, since it is the API's tool and Koda's own tools are capitalized; a call to `ToolSearchToolBm25` or `ToolSearch`, as Haiku made once in nine runs, gets an error naming the real tool.
- **Worktrees of one repository made at the same time no longer fail now and then.** Two `koda --worktree` runs started together (or two `koda exec fork --worktree`) could stop with git's "failed to read .git/worktrees/<name>/commondir", about 3 times in 200 when 4 ran at once: every worktree of a repository has its name, and git's adds trip over each other's half-written entries. Koda now adds them one at a time, under a lock in its worktrees folder. Codex has the same race.

## [0.7.5] - 2026-11-16

### Added

- **`koda --worktree` runs a session in a new managed Git worktree, as Codex's `--worktree` does.** A detached checkout of the project's `HEAD` in `~/.config/koda/worktrees/<id>/<project>`, outside the repository, made through `koda-git`'s hardened runner (filters off while the files are checked out); the session that runs there is recorded in the worktree's git metadata. For new sessions, `koda` and `koda exec`; `resume` and `fork` refuse it. Koda keeps the worktree and prints how to remove it.
- **The model adds Koda's attribution to the commits and pull requests it makes, as Codex adds its own.** In a git repository, the prompt carries Codex's attribution instructions with Koda's trailer and line: commit messages end with `Co-authored-by: Koda <noreply@lijunzhu.info>`, pull request bodies include `Generated with [Koda](https://github.com/lijunzh/koda).`, once each, without rewriting existing commits for it. `commit_attribution = false` in `config.toml` turns it off, and the prompt then says not to add it.
- **The TUI notifies you when a turn ends, a tool call waits for approval or the model asks a question, as Codex's TUI does.** A desktop notification in Ghostty, iTerm2, Kitty, Warp and WezTerm (the start of the reply, the command waiting, or the question), the bell elsewhere, only while the terminal isn't focused, which Koda learns from the terminal's focus reports. Codex's three `[tui]` keys set it: `notifications` (`true`, `false`, or a list of `agent-turn-complete`, `approval-requested`, `user-input-requested`), `notification_method` (`auto`, `osc9`, `osc777`, `bel`) and `notification_condition` (`unfocused`, `always`). Inside tmux, a desktop notification is wrapped so tmux passes it on with `allow-passthrough on`; focus reports need `focus-events on`.
- **The session-start git context names the default branch**, the one work usually merges into, as Claude Code's snapshot does and as Codex finds it without the network: a remote's `HEAD`, else a local `main` or `master`.
- **`/diff` includes new files git doesn't track yet,** as Codex's does: listed in the summary, and as added files in what `/diff review` and `/diff commit` send.
- **`koda --oss` says what it will download, and warns when the disk is short.** Before llama.cpp downloads a model, Koda names it, its size and the Hugging Face cache it goes into, and says when the free space there is too little (Flash-Next is about 105 GB). Nothing is said for a model already on disk, in LM Studio or in the cache.
- **The first run suggests `koda --oss`** to anyone without an API key, under the provider picker's welcome.

### Security

- **Sub-agent worktrees live outside the project, as Codex keeps its worktrees.** They were in `.koda/worktrees/` inside the repository, so a repository that committed `.koda` as a symlink could move a worktree, and the sub-agent's write access with it, anywhere, and point the removal's `rm -rf` fallback there. They now go to `~/.config/koda/worktrees/agents/<project>/<slot>`, a path that resolves outside that folder is refused, and a worktree is removed only through `git worktree remove`, with no `rm -rf` fallback. Leftover worktrees in `.koda/worktrees/` from earlier versions stay where they are; `git worktree list` shows them.
- **The git commands Koda runs itself no longer run programs a repository's config names.** The git context at session start, sub-agent worktrees (making, committing, removing) and `/diff` run outside the sandbox, and a repository's `.git/config` or attributes can make git run a program: a hook, an fsmonitor, a clean or smudge filter, an external diff, a textconv. Only worktrees turned hooks and the fsmonitor off. All of them now go through one hardened runner, the new `koda-git` crate, with Codex's settings: hooks and the fsmonitor off, filter drivers off for working-tree commands, attribute files from config ignored, `safe.bareRepository=explicit`, inherited `GIT_DIR`-style variables removed, no prompts, and `--no-ext-diff --no-textconv` on diffs. The model's own `git` commands are unchanged: they go through the Bash tool and the sandbox. A sub-agent's worktree now has Git LFS pointer files, as Claude Code's do.

### Changed

- **The TUI is its own crate, `koda-tui`, and `--oss` is `koda-oss`, as Codex keeps `codex-tui` apart from `codex-cli`.** `koda-cli` stays the `koda` command (arguments, `koda exec`, `koda serve`, `koda mcp`), so `cargo install koda-cli` is unchanged; it now depends on these two and on `koda-git` (under Security), three crates new on crates.io. Nothing a user sees changes, except that the TUI's log lines are now filed under `koda_tui` rather than `koda_cli` (`RUST_LOG=koda_tui=debug`; a crash is still `koda_cli::panic`).

## [0.7.4] - 2026-11-16

### Added

- **`koda --oss` runs Koda on a local model with nothing to set up, as Codex's `--oss` does.** Koda starts llama.cpp's `llama-server` (`brew install llama.cpp`) with the model, waits until it answers, runs the session on it, and stops it when Koda exits. The model goes by memory: Qwen3.8-Flash-Next on a Mac with 128 GB, whose GPU shares that memory (about 105 GB, at `xhigh` effort; 30 of 31 tasks in Koda's evals), else, Linux included, LFM3-1.7B, a 1 GB quick try that shows Koda working but is too small for real coding. On macOS Koda won't load a model while the GPU is busy (another model server, a model loaded in LM Studio, or the GPU in use) unless `oss_check_gpu = false`. `oss_model` in `config.toml` names another (a Hugging Face `<repo>:<quant>` or a `.gguf` path). llama.cpp downloads the model once into the Hugging Face cache; a copy LM Studio already has is used where it is. A second `koda --oss` on the same model shares the server, and the last to exit stops it; each server listens on localhost with an API key only Koda knows. `--local-provider lm-studio` or `ollama` (or `oss_provider`) connects to those instead. `koda`, `koda exec`, `koda resume` and `koda fork` take `--oss`.

### Fixed

- **`koda --mode plan` opens the TUI in Plan.** It was refused at startup ("--mode plan is for one-shot runs") by a check left from 0.7.0, though 0.7.1 made Plan work in the TUI through `/plan` and `Shift+Tab` and the docs say `--mode plan` does too. `-c mode=plan` and `mode = "plan"` in `config.toml` open in Plan as well.
- **A local server started with an API key reports its context window and vision.** Koda sent the key with chat requests but not with its capability checks (llama.cpp's `/props`, LM Studio's model list, Ollama's `/api/show`), so a `llama-server --api-key` was taken to have a 32K window and no image support.

## [0.7.3] - 2026-11-16

### Added

- **A sample `config.toml` and an environment variables page in the manual.** The sample has every key in one commented file, with what happens when each is unset, checked by loading it in Koda; the variables page lists the API key names, `XDG_CONFIG_HOME`, the proxy variables, `KODA_ACCEPT_INVALID_CERTS`, logging, the terminal variables, and what the commands Koda runs inherit. Installation links both for setting Koda up by hand.
- **Three new pages in the manual: Quickstart, How Koda works and Local models,** the guides Codex and Claude Code have and Koda lacked. The Quickstart walks a first session from `/init` through a planned change, review and `koda resume`; How Koda works explains the loop, tools, approval and the sandbox, context, sessions and the host; Local models covers choosing a server (llama-server, with the numbers from Koda's evals) and a model, connecting, context size, vision projectors, effort and what to expect.
- **`Read` shows a Jupyter notebook as its cells, as in Claude Code.** A notebook (`.ipynb`) read whole comes back as each cell's type, ID and source with its outputs (printed text, results and tracebacks, without colour codes), instead of its JSON. Output images, such as plots, come back as images for a model that takes images, and as a one-line note otherwise. An `@` mention of a notebook sends the same. Cells over 256 KB, or more than one result holds, are refused with a `jq` command to read part of the notebook, and a file over 100 MB is refused. `start_line` or `num_lines` still returns the JSON, which `Edit` matches. Read v2 step 3, part 1.
- **`Read` reads PDFs, as in Claude Code.** A PDF of up to 10 pages goes whole to a model that takes PDFs (Claude), inside the tool result; a longer one is read in ranges with the new `pages` parameter (`"3"`, `"1-5"`, at most 20 pages), as page images. A model that takes images but not PDFs (a vision model on `llama-server`) gets page images, and a text-only model the pages' text, under a `--- page N ---` line each, as qwen-code's Read falls back to. Koda counts, draws and reads pages with poppler's `pdfinfo`, `pdftoppm` and `pdftotext`, as Claude Code draws them with `pdftoppm`; without poppler a short PDF still reaches Claude whole, and anything else says how to install it. A PDF stays in the conversation like an image (a request carries at most 10, within Anthropic's 100 pages); an `@` mention of a short PDF sends it whole. **Before,** Read refused a PDF as a binary file. Read v2 step 3, part 2.

### Changed

- **The README and the crates.io pages describe Koda as it is in 0.7.** koda-cli's crates.io page is now the repository's README (it had its own, which still called the TUI inline, offered Plan only to agent definitions and suggested the retired `KODA_MODE`). koda-core's README and docs.rs page point embedders to `koda-client` and drop old provider and tool counts; koda-sandbox's drop a `--no-sandbox` flag Koda doesn't have and its phase notes; the ten crates without a README get a short one. The README no longer claims zero runtime dependencies or that your data stays local: with a cloud provider, what you send the model goes to it.
- **The manual has Installation and Upgrading to 0.7 pages, and drops its history.** Upgrading to 0.7 gathers what changed from 0.6 (commands, retired environment variables, renamed slash commands, ACP, and the crates for code that embeds Koda); the ACP page became its last section, and its old address redirects there. Other pages lose their "removed in" notes and GitHub issue numbers, and stale facts are fixed: Plan mode isn't `koda exec` only (in `--mode`'s help too), agents live in `.koda/agents/`, Safe isn't for CI, there is no `Delete` tool, Koda's TUI has `/new`, and MCP's `http_headers` key is documented. The introduction says where your data goes.

### Fixed

- **`koda exec` says why a turn failed.** A turn that failed on an error the host sent no notice for, such as a rejected API key or a server that refused every retry, exited 1 with nothing on the terminal; the reason was only in the log. It now prints the error on stderr, as Codex's `exec` prints `ERROR:` and as Koda's TUI shows it, unless an error was already shown. The turn's error also keeps its cause: "LLM inference failed: … 401 Unauthorized …" rather than "LLM inference failed", in the TUI and in `--json`'s summary too.

## [0.7.2] - 2026-11-16

### Fixed

- **Every Koda crate is on crates.io again.** 0.7.2 is 0.7.1 with its publish fixed: crates.io refused koda-mcp, whose keyword "model-context-protocol" is over its 20-character limit, so koda-mcp, koda-core, koda-server, koda-client and koda-cli 0.7.1 never reached it, and `cargo install koda-cli` still installed 0.7.0. The keyword is now "mcp-client". CI checks every crate's keywords against crates.io's rules (`scripts/check_crate_keywords.sh`), which `cargo publish --dry-run` doesn't.

## [0.7.1] - 2026-11-16

### Added

- **Fork a session, as in Codex: `/fork`, `koda fork` and `session/fork`.** `/fork` copies the session into a new one, named "Fork of" its name, and switches to it; `koda fork` does the same from the command line, with the session chosen as for `koda resume` (an ID, `--last`, or the list). The copy has the whole history and the same provider, model and mode; the original stays as it was. `session/fork` copies a stored session and opens the copy, as Codex's `thread/fork` does, taking the model overrides `session/start` takes.
- **Plan mode in the TUI, as in Codex and Claude Code.** `/plan` (or `/plan <prompt>`) and `Shift+Tab`, which now cycles Safe, Auto and Plan, enter it. Each Plan turn tells the model to explore, ask what it can't find out, and propose a plan in a `<proposed_plan>` block, which the TUI draws as a framed plan; Koda then asks "Implement this plan?": in Safe, in Auto (with the sandbox), or keep planning. Plan stays read-only: the host refuses any change, and `Bash` runs with the project read-only in the kernel sandbox, as in a headless Plan run. A session a person answers was moved from Plan to Safe since #1244, when models kept retrying refused writes; it now keeps Plan, `--mode plan` and `mode = "plan"` included, and a session left in Plan reopens in it. `koda_core::trust::coerce_for_top_level` is deprecated and no longer called.
- **`/new` (also `/clear`), `/rename`, `/status` and `/init` in the TUI, as Codex and Claude Code have them.** `/new` starts a new session on the same model and mode; the one you left stays in `/resume`. `/rename <name>` names the session, and the first prompt no longer titles it. `/status` shows the session's ID and name, model, provider, effort, mode, sandbox, context left, project and instruction files. `/init` asks the model to write an `AGENTS.md` for the project, and leaves an existing `AGENTS.md` or `CLAUDE.md` alone. **Before,** a new conversation meant quitting and starting Koda again.
- **`session/name/set` names a session over the protocol,** as Codex's `thread/name/set` does, and `session/name/updated` follows.
- **`koda resume` and `koda exec resume`, as in Codex.** `koda resume` opens the session list; `koda resume --last` opens the session with the latest activity in this project; `koda resume <id> "prompt"` opens one by its ID or the start of one and sends the prompt. `koda exec resume --last "…"` and `koda exec resume <id> "…"` do the same without the TUI. `-s`/`--resume` still work. **Before,** `koda resume` opened the TUI and sent "resume" as a prompt.
- **`-i`/`--image` attaches an image to the prompt, as Codex's `-i` does,** for `koda`, `koda resume`, `koda exec` and `koda exec resume`: `koda exec -i shot.png "what's wrong here?"`. Repeat it, or separate paths with commas. A path that isn't an image, or can't be read, stops the start.
- **`Read` shows the model an image file, as in Claude Code.** For a model that takes images, `Read` on a PNG, JPEG, GIF or WebP returns the image itself, scaled to 1,568 pixels on its long edge and recompressed if it is large (so is an `@`-mentioned image); a file over 128 MB is refused. A model that doesn't take images is told so. The image stays in the conversation like a pasted one. It goes inside the tool result for Anthropic and for `llama-server`, which Koda recognizes from its `/props` answer; other servers get it in a message right after the results. Checked on Qwen3.8-27B and Flash-Next under `llama-server`.
- **A large paste goes in the input box as a marker, as in Claude Code.** A paste of more than 800 characters or three lines shows as `[Pasted text #1 +120 lines]` where the cursor is, and its text is sent there, tagged as pasted; the system prompt tells the model a paste can carry instructions you didn't write. Delete the marker and the paste stays behind. Up, Down and `Ctrl+R` bring a prompt back with its pastes, and `Ctrl+R` finds one by a word in a paste. **Before,** any paste of 200 characters or more was held out of the input box, shown only in the transcript, and added to the end of your message, wherever you had pasted it; a paste during a turn waited for the next prompt instead of going with that message.
- **An image stays in the conversation, as in Claude Code.** Koda stores a pasted or `@`-mentioned image with your message, so the model still sees it after its first tool call, in later turns and when you resume a session. Before, it reached only the turn's first model call and was never saved. Each image counts about 1,600 tokens toward the context window, and a request carries at most 100, Anthropic's limit; older ones go as a short note.
- **Koda knows which models take images,** and sends a note in place of an image to one that doesn't, keeping the image for a model that does. A local server says whether its model takes images: LM Studio for a vision model, `llama-server` when started with `--mmproj`, Ollama for a model with the `vision` capability. Otherwise Anthropic, Gemini and OpenAI models and Claude or GPT models elsewhere take images, and other models are text only. The new `model_input_modalities` key in `config.toml` overrides both (`["text", "image"]`). **Before, an image went to every model;** a local vision model whose server doesn't say now needs that key.
- **Paste an image with `Ctrl+V`, as in Claude Code.** Copy a screenshot and press `Ctrl+V` (or `Alt+V`; `Cmd+V` in iTerm2): it goes in the input box as an `[Image #N]` marker where the cursor is, and is sent as a PNG, scaled to 1,568 pixels on its long edge if larger. A file dragged onto the terminal becomes a marker too, instead of its path. Delete a marker and its image stays behind; over SSH Koda can't read your clipboard and says so.

### Changed

- **The `test-support` Cargo feature is gone from `koda-core`, `koda-providers` and `koda-mcp`,** as Codex removed `codex-core`'s (#11405). The mock provider and the test sink moved to Koda's unpublished test crate, so the `koda` binary can no longer select a mock provider (`--provider mock`), nothing test-only is public on crates.io, and each crate builds once instead of in two shapes. Tests run with plain `cargo nextest run --workspace`. Nothing changes for users.
- **Koda's host is a crate of its own, `koda-server`, as Codex keeps `app-server` apart from `app-server-client`.** It holds the sessions, the config file, MCP, the event projection and `koda serve --stdio`; `koda-client` keeps the in-process client and re-exports the host modules it exposed (`events`, `stdio`, `feedback`, `builtin_skills`), so its paths still work. The file log's default filter adds `koda_server`. Nothing changes for users.
- **No more Intel Mac binary.** Releases build for Apple Silicon Macs and for Linux on x86_64 and ARM64. Apple's last Intel Macs shipped in 2023, and CI has no Intel Mac to test on. On an Intel Mac, `brew install koda` now says the formula needs ARM64; `cargo install koda-cli --locked` still builds Koda there.
- **Koda builds with Rust 1.100.0,** its pinned toolchain and minimum version; `cargo install koda-cli` needs it or newer. The crates' homepage on crates.io is now the documentation site.
- **A new crate, `koda-providers`,** holds the model providers (Anthropic, Gemini, OpenAI-compatible) and the model tables (aliases, context windows, reasoning effort, the provider catalog), split out of `koda-core` as Codex keeps its own. `koda-core` re-exports them under their old paths. Their HTTP tests moved with them and build without `koda-core`. **One visible change:** provider log lines now carry the target `koda_providers`, so the request-body trace is `RUST_LOG=koda_providers=trace` (was `koda_core::providers=trace`); the default log file includes the new crate at `info`, and the log database still leaves request bodies out.
- **A new crate, `koda-command`,** holds shell command classification (`bash_safety`, with the `ToolEffect` classes) and path linting (`bash_path_lint`), split out of `koda-core` as Codex split its shell command parsing first. `koda-core` re-exports them under their old paths. Nothing changes for users.
- **A new crate, `koda-mcp`,** holds the MCP client (servers over stdio and HTTP, the manager, the tool bridge), split out of `koda-core`; `koda-core` re-exports it as `mcp`. Two helpers it shared with the web tools moved down: marking outside content as data (`untrusted`) to `koda-providers`, and the private-address guard for outbound URLs (`url_guard`) to `koda-sandbox`. MCP log lines now carry the target `koda_mcp`, which the default log file includes. Nothing else changes for users.
- **Two new crates, `koda-skills` and `koda-memory`,** hold skill discovery (with the built-in skills) and memory (the instruction files and Koda's notes), split out of `koda-core` as Codex keeps its `skills` and `memories` crates. `koda-core` re-exports them as `skills` and `memory`. Their log lines now carry the targets `koda_skills` and `koda_memory`, which the default log file includes at `info`. Nothing else changes for users.
- **One trust-mode type,** `TrustMode` in `koda-protocol`, used by the engine, `config.toml` and the protocol alike, as Codex keeps its approval policy in `codex-protocol`; `koda-config` now depends on `koda-protocol`. `koda_core::trust::TrustMode` and `koda_config::TrustMode` re-export it, and `koda_config::Mode` remains as a deprecated alias. Its descriptions now agree with what Auto does: mutating actions run without asking inside the sandbox, while destructive actions and writes outside the project still ask. Two of the three copies said Auto approves everything. Nothing changes for users.
- **`--max-tokens`, `--temperature` and `--thinking-budget` are deprecated** and go in 0.8, as neither Codex nor Claude Code has them: each still works, with a warning naming the `-c` key that replaces it (`model_max_output_tokens`, `model_temperature`, `model_thinking_budget`). They're no longer listed in `--help`.
- **The release workflow tests as CI does,** with `cargo nextest` and then the doc tests, instead of `cargo test`, which runs the test binaries one after another.

### Fixed

- **Each subcommand takes only the flags that apply to it, as Codex's do.** Every flag used to apply everywhere, so `koda mcp list --temperature 2 --model x` ran and ignored both, and `koda serve --help` listed `--model`, which `serve` refuses. Now `koda` and `koda exec` take them all, and a flag given before `exec` carries over to it; `koda serve` takes the config flags but not `--resume`, `--model`, `--provider` or `--base-url`; `koda mcp` takes only `--project-root` and `-c`. A flag given where it doesn't apply is an error instead of being ignored.
- **`--reasoning-effort`'s short name `--effort` is listed in the help,** which already told you to use it.

- **On Linux, an installed Koda keeps each command on its own network, as documented.** The sandbox gives a command its own network namespace through a small helper, `koda-sandbox-stage2`, which Koda looked for next to `koda`. The release archives and `cargo install koda-cli` carry only `koda`, so an installed Koda never found it and fell back to proxy variables alone: a command that ignores them, such as `curl --noproxy '*'`, could reach any server on the machine's loopback. `koda` now runs the helper itself when the sandbox starts it with a marker argument, as Codex's binary runs its Linux sandbox helper, so every install has it. macOS is unaffected.
- **`session/turns/list` includes everything a client has already been sent.** The session stores its turns on a task of its own, and the list read the store without waiting for it, so a turn that had just started could be missing, even after its approval request had arrived.

## [0.7.0] - 2026-11-15

### Added

- **`@` mentions are read by Koda's host, under the `Read` tool's rules, as Claude Code ties `@` to its Read tool.** The TUI and `koda exec` send the paths as `turn/start`'s new `mentions`, and the host reads them on its own machine, so a client of `koda serve` elsewhere works. A file is read as Read reads it (numbered lines, Read's limit with a note on how to read on; the TUI cut at 40,000 bytes before), a directory gives its listing, an image is sent as an image, and a binary file sends the path with what it is. A mention may name any path Read can, any but Koda's own secret folders, where the TUI allowed only the project and temp folders. Your message now keeps the `@path` as typed, and the `userMessage` item lists the paths under `mentions`; the contents go to the model, not onto the item. `file_mentions = false` sends only the paths, for the model to read, as Codex does. See [File & image attachments](https://lijunzh.github.io/koda/attachments.html#mentioning-files).

- **`Read` refuses a binary file** (an image, a PDF, an archive, a program, or a file with a NUL byte near its start) with what it is, as Claude Code's Read does, instead of returning it as garbled text. Text in another encoding still reads.

- **`session/turns/list` pages a session's turns,** newest first, each with its items, as Codex's `thread/turns/list` does: `limit` (25 by default, at most 100), an opaque `cursor` from the last answer's `nextCursor`, and `sortDirection` (`desc` or `asc`); `backwardsCursor` reads back from a page's first turn to catch a turn that was still running. A client that shows only recent turns, such as one on `koda serve`, fetches older ones as it needs them. See [Koda as a server](https://lijunzh.github.io/koda/serve.html#a-sessions-earlier-turns).

- **`koda serve --stdio` serves the client protocol to another program,** as `codex app-server` serves stdio: one JSON-RPC message per line each way. The program starts sessions, runs, steers and stops turns, and answers approvals and questions while a turn waits; the TUI and `koda exec` speak the same protocol in process. `initialize` is answered before the next line is read, so requests may follow straight behind it. A line that isn't JSON or isn't a JSON-RPC message gets JSON-RPC's own error (`-32700`, `-32600`) rather than being dropped as Codex does. When the program reads slowly, messages wait for it in order and none is dropped, as with Codex's stdio; turns don't wait for the reader. Koda stops when stdin closes, stdout breaks or a signal arrives, ending running turns with one `turn/completed` each. `koda serve` needs `--stdio` and doesn't take `--model`, `--provider`, `--base-url` or `--resume`, which a client sends in `session/start`. See [Koda as a server](https://lijunzh.github.io/koda/serve.html).

- **What a client needs to draw a session comes through the client protocol,** as in Codex. `item/started` and `item/completed` carry `startedAtMs` and `completedAtMs`, and a stored turn's items keep both, as Codex's do. `session/tokenUsage/updated` reports token counts after each model call, as Codex's `thread/tokenUsage/updated` does; `inputTokens` counts cached tokens too, Anthropic's included. An edit's approval and its tool-call item carry its diff as `changes: [{path, kind, diff}]`, Codex's shape. A sub-agent's notices, such as reaching its turn limit, and a skill's change of tool scope arrive as `item/toolCall/progress` on their call, and the call's item keeps them as `progress`. Resuming a session with `session/start` returns its turns and their items, and `session/read` reads a stored session without opening it, with its turns when asked (Codex's `thread/resume` and `thread/read`). Koda now stores each turn as the client saw it, as Codex keeps its rollout file, so a resumed turn is exactly the one sent live: its id, status, usage and items, a sub-agent's tool calls under its call. Sessions from 0.6.4 and earlier are rebuilt from their messages, which keep less (the `turns` field says what), and stored that way the first time they are resumed.

- **Background processes and agents through the client protocol.** `session/backgroundTerminals/list`, `terminate` and `clean` list and stop the processes the model started with `Bash {background: true}`, as Codex's `thread/backgroundTerminals/*` do; they outlive the turn that started them. `agent/list` names the sub-agents the model can call, with where each is defined (built-in, user or project).

- **`skills/list` lists the skills, as Codex's does:** each skill's name, description, file, scope (`system`, `user` or `repo`, Codex's names) and whether a person can pick it, plus the skill files that couldn't be loaded and why. With no `cwds`, the host's project. `/skills` uses it. Search in `/skills` now matches name and description only, as Codex's skills have no tags; the model's `ListSkills` still searches tags.

- **`/stop` stops background processes, as in Codex,** with `/clean` as its alias; it runs during a turn too. The overlay above the status bar lists each process with its command and age and says `/stop to stop`; a sub-agent's row says `Esc to interrupt`. `/agents` lists the sub-agents through `agent/list`. A sub-agent's `ChildTaskUpdate` events now carry its name and end with how it finished (`completed`, `errored` or `cancelled`).

- **Memory through the client protocol.** A session now reports the instruction files its prompt carries (`instructionSources`, Codex's field: the global `AGENTS.md`, then the project's from the git root down). `session/memory/read` returns Koda's notes for the session's project and the global ones, with their paths and text; `session/memory/add` saves to either, replacing a section with the same `## Heading` as `MemoryWrite` does. Codex has no request to add a memory, since its memories come only from its background pipeline; Koda's are written by the model or by hand, as Claude Code's are. The TUI's `/memory` uses them and now lists every instruction file the session reads, not only the project root's.

- **More settings in config.toml, and `-c key=value` for one run, as in Codex.** New keys, in Codex's names where it has them: `model_reasoning_effort`, `model_context_window`, `model_post_turn_compact_threshold_percent`, `mode` (the mode a new session starts in), per-provider `request_max_retries`, `stream_max_retries` and `stream_idle_timeout_ms` under `[model_providers.<id>]`, `[tui] syntax_highlight` (read by the TUI from its own machine's file), `[sandbox] allow_local_binding`, `model_max_output_tokens`, `model_temperature`, `model_thinking_budget` and `agent`. `-c` overrides any key for one run and is never saved; an unknown key stops the run, and flags such as `--effort` are `-c` values that win over it. `config/read` names `-c` values as the `sessionFlags` layer, and a `config/batchWrite` that a `-c` value overrides answers `okOverridden`. They replace the environment variables Koda read before (see Removed).

- **Settings live in `~/.config/koda/config.toml`, a file you can read and edit, as Codex keeps `~/.codex/config.toml`.** It holds the model choice a new session starts with (`model_provider`, `model`), each provider's endpoint (`[model_providers.<id>] base_url`) and the MCP servers (`[mcp_servers.<name>]`). `/model`, `/provider` and `koda mcp` write it and keep its comments; a hand edit applies to the next session. A file that isn't valid stops Koda at startup, naming the line; a key Koda doesn't know, or an MCP server it can't start, is reported at startup. The file is readable by you only and never holds API keys, which stay in the keystore. The model choice and MCP servers earlier versions kept in the database move into the file on the first start, unless the file already sets them, and leave the database. See [Configuration](https://lijunzh.github.io/koda/configuration.html#the-config-file).

- **Config and keys through the client protocol.** `config/read` and `config/batchWrite` (Codex's edit shape) read and change Koda's config, `~/.config/koda/config.toml` (above): the model choice a new session starts from (`model`, `model_provider`), each provider's endpoint (`model_providers.<id>.base_url`) and the MCP servers. `modelProvider/apiKey/set` and `remove` store and forget a provider's key; no response ever carries it. Stored keys now load when the host starts.

- **The client protocol carries a session's settings.** `session/start` takes `modelProvider`, `baseUrl` and `model`; `session/settings/update` changes the model (within the session's provider), the effort and the mode for the next turns, as Codex's `thread/settings/update` does, and `session/settings/updated` reports them; `model/list` and `modelProvider/list` give what a client picks from. A session's provider is fixed, as a Codex thread's is: another provider's model is refused.
- **A resumed session keeps its own provider and model.** Sessions now record the provider, endpoint and model they run with, and resuming one (`koda exec -s`, `session/start` with an id) reopens on them unless flags or the client name others, as `codex exec resume` does. A model chosen by alias moves to its line's newest. Sessions from before this record nothing and resume on today's choice. The TUI moves onto these requests next.

- **Koda tells you when Anthropic releases a model it doesn't support yet.** At every TUI start with an Anthropic key, Koda asks the Models API for the newest model in each line. If one is missing from Koda's tables, a startup notice names it, with a link that opens an issue asking for support (it carries only the model id). The model still runs, as a current one without a tuned effort; `koda exec` only logs the notice.
- **`claude-fable` follows the newest Fable model,** as `claude-haiku`, `claude-sonnet` and `claude-opus` follow theirs (pinned to `claude-fable-5-2` offline). Picking Anthropic in `/provider` now offers the newest model of each line, not every model the API lists. A model picked there, or set as the provider's default, is remembered as its line's alias, so it moves to the next release on its own; an id typed by hand stays as typed, and once its line has a newer model Koda supports, the TUI says so at every start.

- **`[sandbox] allow_local_binding = true` opens every local port to sandboxed commands on macOS.** By default a command can reach only the local servers Koda started in the background, so a test that starts a server and connects to it failed with "Operation not permitted", as did a command reaching a database or dev server you started. With it set, commands may listen and accept on any local port and connect to any port on `localhost`; connections beyond the machine still go only through Koda's proxy. It is off by default, as Codex's and Claude Code's `allow_local_binding` are. It lives in config.toml, as Codex keeps it in a permission profile's `network` table (this entry first said Codex reads it only from the environment, which was wrong). Linux needs no setting: each command's loopback is its own. See [Sandbox](https://lijunzh.github.io/koda/sandbox.html#when-a-command-needs-to-leave-the-sandbox).

- **`session/unsubscribe` closes a session,** stopping its running turn, as Codex's `thread/unsubscribe` does. Sub-agents' status now reaches a client as it changes, not only between the turn's model calls.
- **The client protocol runs sessions and turns.** `session/start` opens a new session or resumes one; `turn/start`, `turn/interrupt` and `turn/steer` drive its turns, behaving as Codex's do: a turn's start is answered at once with the turn in progress, an interrupt once the turn has stopped, and steering text shows up as a `userMessage` item when the model receives it. The client reads one ordered queue of notifications and server requests and answers approvals, questions and the loop cap. `session/start` takes `approvalPolicy: never` for a session nobody can answer, in which Koda answers its own requests and says so, and `turn/start` takes images. `koda exec` runs through it; the TUI moves onto it next.

### Changed

- **The host builds every session's agent; the TUI no longer builds its own,** as Codex's server builds each thread's. The system prompt no longer lists the TUI's slash commands, as Codex's prompt lists none (`/help` does); a session a person answers still gets the short quick reference (trust modes, file history), and `koda exec`'s prompt is unchanged. The TUI's model completions come from `model/list`. `StartArgs::agent` is removed from `koda-client`.
- **The TUI and `koda exec` no longer open Koda's database; the host does,** as Codex's server keeps its own state. `koda-client`'s `StartArgs` takes Koda's folder (`home`) instead of a `Database`.
  - **Usage:** `session/tokenUsage/updated`'s `total` now counts from the session's creation, and a resumed session's stored counts are sent once when it opens, as Codex replays a thread's. A new `byAgent` splits the counts by agent. `koda exec`'s `exec/summary` takes `usage`, `usageByAgent` and `response` from the protocol: `inputTokens` now counts cached tokens for Anthropic too, as the protocol's usage always has, and compaction calls are counted.
  - **The TUI:** `/copy` copies from the replies the TUI was sent, as Codex's does. A resumed session's mode comes from the host, and listed sessions carry the mode they last ran in. A bare `/copy` now runs on Enter instead of only completing.
  - **Session ids, as in Codex:** `session/start` takes a full id only, as Codex's `thread/resume` does; it used to accept a prefix too. `koda -s` and `koda exec -s` match a shorter id against this project's sessions over `session/list`, which now pages with `cursor` and `nextCursor` (Codex's), so a prefix of another project's session no longer resolves. `/resume` and `/resume delete` look through every session, not only the latest 100.
  - **Shared helpers:** Koda's folder (`config_dir`) and the thread-safe environment (`runtime_env`) move to `koda-config`.
- **The TUI's display needs no engine code.**
  - **Tool colours:** a `toolCall` item now carries its `effect`, as the host classifies the call for an approval, MCP tools included. The TUI colours tools and their output from it rather than from core's tool catalog. A `Bash` call that only reads now shows its output as read output.
  - **Update check:** it is the TUI's own, as Codex's is (`updates.rs`).
  - **Moved to `koda-protocol`:** `OUTSIDE_SANDBOX_TAG`, as `PLAN_BLOCKED_MESSAGE` was.
  - **The TUI's own small helpers:** the `Cargo` command line in a tool header, the `@file` path check (inside the project or a temp folder, as before) and the image type.
- **A new `koda-state` crate holds Koda's stored state, apart from its engine,** as Codex keeps its storage outside `codex-core`: the session store (the `SessionStore` trait and its SQLite `Database`), how Koda opens its SQLite files, and the diagnostic log database. It depends on no other Koda crate. The TUI's logging and `koda-logs` use it without `koda-core`; `koda-core` re-exports `log_db`.
  - **The session store moved:** `koda_core::db` and `koda_core::session_store` are now `koda_state::db` and `koda_state::session_store`, with no re-export from core. The schema and `db/koda.db` are unchanged.
  - **The store owns its types:** a message's token counts are a `MessageUsage`, which core builds from its provider's `TokenUsage` (`TokenUsage::stored`). A turn's stored context is built by `koda_core::turn_context::context_item`, in place of `TurnContextItem::of_turn`.
  - **`koda_state::db::config_dir` is gone;** use `koda_config::config_dir`, which it wrapped.
  - **The release publishes the crates in dependency order:** `koda-config`, `koda-protocol`, `koda-state`, `koda-sandbox`, `koda-core`, `koda-client`, `koda-cli`. Since `koda-core` began using `koda-protocol` (in this release), the old order would have published `koda-core` first and failed.
  - **The client boundary check** reads code only: a comment that names a core module, such as a log target, no longer counts as a use.
- **The TUI reads the session's settings and the providers from Koda's host,** as Codex's TUI reads its thread's from the server. It keeps the host's `SessionSettings` instead of a copy of core's config, and the `/provider` and `/key` menus list `modelProvider/list`'s providers, which gains `envKey` (Codex's `env_key`).
  - **`/provider <name>`** matches a provider's id or name, as the menu shows them. An unknown name now gets the list of providers instead of falling back to OpenAI.
  - **`/provider <url>`:** the host takes the provider from the address (`session/start` with `baseUrl` alone), as `koda --base-url` does.
  - **`/provider` saves a model as picked:** an alias follows its line, and an id stays pinned, as `/model` already did.
  - **`/model`'s completions** are the session's provider's aliases and models, from `model/list`.
  - **The Claude model notices** come from the host as `warning`s: the one about a model Koda doesn't support yet once the Models API answers, and the one about a pinned older model when a session opens on it. `koda exec` shows them too, where it only logged them before.
- **Koda's host enforces the mode rules, whichever client asks,** as Codex's server owns a thread's sandbox policy. `session/start` and `session/settings/update` refuse Auto when the sandbox isn't available, with the setup hint in the error, and a session a person answers gets Safe in place of Plan, with a `warning`; `koda exec` keeps Plan. Before, only the TUI and the CLI checked. `state/read`'s `sandbox` gains `setupHint`. The TUI keeps the mode as the protocol's `TrustMode` and takes the sandbox state from the host, so with a remote host it describes the machine commands run on.
  - **`koda --version` prints only the version,** as `codex --version` does. The sandbox state is in the status bar and in `/feedback`'s diagnostics.
  - **`PLAN_BLOCKED_MESSAGE`,** the text a Plan refusal carries, is now part of `koda-protocol`.
- **The TUI and `koda exec` no longer depend on `koda-core`,** and CI keeps it that way (`scripts/check_tui_core_boundary.sh`), as Codex's CI keeps `codex-core` out of its TUI: they reach the engine only through the client protocol, so other front ends can too.
- **Koda's flags are config values for the run, as Codex's are.** `--effort`, `--max-tokens`, `--temperature`, `--thinking-budget`, `--max-context-tokens`, `--mode` and `--agent` set `model_reasoning_effort`, `model_max_output_tokens`, `model_temperature`, `model_thinking_budget`, `model_context_window`, `mode` and `agent`; `--mcp-config` gives `mcp_servers.<name>` values. Koda's host reads them with config.toml and loads the agent itself, so `koda-client`'s `StartArgs` no longer takes a `KodaConfig`.
  - **New config keys:** `model_max_output_tokens`, `model_temperature`, `model_thinking_budget` and `agent`, also in `config/read`.
  - **`-c` replaces the value at its key,** a whole table included, as Codex's does; it merged tables key by key before.
  - **A value given for the run wins over the agent's JSON,** whether it came from a flag or `-c`; before, only a flag did.
  - **`--provider`** takes a provider's id or its name as `/provider` lists it (`lm-studio`, `LM Studio`, `llama.cpp`), matched by the CLI from `modelProvider/list`; `session/start` takes ids only, as Codex's `thread/start` does. An unknown name is now refused, with the list, instead of running OpenAI; the old extra names `claude`, `google` and `xai` are gone.
  - **Checked when the run starts:** an effort or thinking budget given for the run that the Claude model it starts with doesn't take is refused by the host, whichever client started it. A later session on another model gets a level that model takes, as Codex falls back when a switch lands on a model without it. `-c mode=plan` is refused in the TUI as `--mode plan` is.
  - **Output limit:** an agent whose JSON names Anthropic no longer gets a fixed 16,384-token reply limit; like every other session on Claude, it takes the model's limit from the Models API, else 16,384.
  - **Onboarding** is skipped when `--base-url` chose the provider, as for `--provider` and a model alias; a bare `--model <id>` still asks.
  - **Fixed:** `koda exec --model claude-haiku` with another provider saved in config.toml was refused; an alias now picks its provider over the saved one, as it did in the TUI. `exec/summary`'s `provider` is now the session's, not the default agent's.
  - **`koda-client`:** `InProcessClient::configure_session`, used only by tests since the TUI moved to `session/settings/update`, is removed.

- **`/feedback` replaces `/debug-bundle`,** as in Codex. It asks what kind of report (bug, bad result, good result, other), whether to include logs and session history, and for a note, then saves `~/.config/koda/feedback/koda-feedback-<time>-<id>.zip` to attach to an issue. Nothing is sent anywhere.
  - **With consent, the ZIP holds the data rather than a rendering of it:** the session's lines from the log database, the stored rows of the session and of each sub-agent session (every message, compacted ones too, plus turns, their items and settings, and events), and diagnostics with the environment through the allowlist.
  - **Clients** can save one with `feedback/save`, Codex's request.
  - **`/debug-bundle` is gone,** and so is its rendered `conversation.md`.

- **Logs go to a database of their own, by session, as Codex's do.** Every line Koda logs is stored in `~/.config/koda/db/logs_1.db` with the session it was logged in. Lines outside a session, such as startup and the TUI, are kept by process. `koda-logs` reads it, with filters (`--session`, `--level`, `--since`, `--target`, `--search`) and `--follow`, and ships beside `koda`. The database keeps Codex's limits: a session's newest 1,000 lines and 10 MiB, ten days, and 64 MiB in all. It records every level except request bodies.
  - **Log files are opt-in, as Codex's is.** `koda-<pid>.log` and the `latest` link are no longer written. Set `log_dir` in `config.toml`, or `-c log_dir=…` for one run, to append every line to `<log_dir>/koda.log` at `RUST_LOG`'s level. That file is the complete record of a long run.
  - **Crashes are logged with their backtrace** as `ERROR` lines from `koda_cli::panic`, stored before the process exits. `panic.log` is no longer written.
  - **Lines that were dropped are now logged.** The host's, the sandbox's and the config's `info` lines had been dropped by the old default filter.
  - Existing files under `~/.config/koda/logs/` are left alone; delete them when you no longer need them.
- **Each turn records the settings it ran with,** as Codex records a `TurnContextItem`: model, provider, effort and limits, trust mode, tools offered, and hashes of the system prompt and project memory. Compactions and sub-agents record theirs too. It is stored with the session for debugging and isn't part of the protocol.

- **A resumed session looks like a live one,** as in Codex: `koda -s`, `/resume` and the sessions picker draw its earlier turns through the TUI's live renderer, from the turns the host stores. `/resume` and the picker showed none before. The away banner (idle time, counts, tokens) is gone: neither Codex nor Claude Code shows one, and the turns show what happened.
- **A declined call says what happened to it,** live and on resume, as Codex and Claude Code show one: `✗ Rejected: <call>` with your feedback, `✗ Auto-rejected: <call> — <reason>`, or `🔍 Would execute` for a call plan mode blocked. A refusal used to leave only its diff in the scrollback.
- **The TUI draws a turn from the client protocol,** as Codex's TUI does, not from Koda's engine events, and its dialogs answer the host's requests. What changes on screen:
  - **Sub-agents, as Claude Code shows them:** a sub-agent's tool calls are in the full view (`Ctrl+O`) only, and when it ends its call says `Done (3 tool uses · 12s)`. The overlay still shows its latest call while it runs. The `🤖 Sub-agent:` line is gone; the call's header names the agent.
  - **Diffs are drawn with `diffy`, as Codex's are,** each hunk highlighted as one block, and shown whole instead of cut at 120 lines (60 for a new file).
  - **The status bar says `N% context left`,** as Codex's footer does: the last call's tokens against the window, with about 12,000 tokens of system prompt and tool definitions left out. It moves when a call returns, not before it.
  - **A turn ends with `─ Worked for 12s ─`,** as in Codex, in place of the status bar's tokens, cache share and t/s.
  - **Compaction and loop-guard notices** use the same words as `koda exec`, rebuilt from the protocol's fields: a threshold compaction now says `📦 Context at 85% — compacting...`.
- **`koda exec`'s text output is drawn from the client protocol,** as `codex exec`'s is, not from Koda's engine events. A sub-agent's tool calls show indented under its `InvokeAgent` call, with its notices, instead of `[bg task N]` lines, and its name shows once it has started. The `[todos]` line counts steps added, changed and removed since the plan before. The last line counts the whole turn's output tokens, sub-agents' and compactions' included. A failed call is marked `✗`, not `✓`. "Running N tools in parallel" and "Injecting N steers" are no longer printed.
- **Esc and Ctrl+C stop the turn, not background processes,** as in Codex. They stop the turn and its sub-agents; a dev server the model started keeps running until `/stop`, until the model stops it, or until Koda exits. At idle, Esc clears the input and Ctrl+C clears it or arms quit. Before, both also stopped every background process (#1200).
- **`/agent` is now `/agents`,** as Codex and Claude Code name it. The old name still works for a release and says the new one.

- **Project agents are read from `.koda/agents/`,** as the docs always said and the sandbox's write protection assumed; Koda read `agents/` at the project root instead. Codex keeps its agents in `.codex/agents/` and Claude Code in `.claude/agents/`. The old folder is still read for one release, with a warning. A user's agent (`~/.config/koda/agents/`) is now found even when the project has its own agents folder; before, that folder hid every user agent.

- **`/model` asks where a pick applies, as Codex's does.** Enter switches the session and saves the model as the next start's default in config.toml, as before; `s` switches only this session and leaves the file alone. The picker's hint line says so, and the confirmation names which it was (`Model: … · default` or `· this session`). `/model <name>` still saves. A picker's hint line, cut off before when it listed fewer than six items, now always shows.
- **Flags are for one run.** A `--base-url` (or `KODA_BASE_URL`) given to the TUI was saved as the next start's choice once the server answered; now no flag is ever written, as Codex's aren't. `/model` and `/provider` save a choice into config.toml.
- **A provider's saved endpoint applies whenever a session runs on that provider,** not only when it is the saved provider: `[model_providers.<id>] base_url` names the provider it belongs to. A named `--base-url` still wins, and a resumed session keeps its own.
- **The client protocol's config follows the file.** The `base_url` key is now `model_providers.<id>.base_url`. `config/read` reports where each value comes from (`origins`, with the file and its `sha256:` version) and, with `includeLayers`, the layer's values; `config/batchWrite` takes `expectedVersion` and is refused with `configVersionConflict` if the file changed since, and answers with the new `version` and `filePath`. A new `configWarning` notification follows `initialize` when the file has something to report.

- **The TUI saves and restores its model choice, and stores API keys, through Koda's host.** At startup it names only the flags given and the host fills in the saved choice, by the same rules as before (a flag always wins); `/model`, `/provider` and a `--base-url` that answered are saved with `config/batchWrite`, and the key wizard and `/key` store keys with `modelProvider/apiKey/set`. What you see doesn't change.

- **`koda exec` starts from the saved model choice when no flag names one,** as `codex exec` starts from `config.toml`. Before, it ignored the choice the TUI saved and used the environment's or the default. One flag alone keeps the rest of the saved choice, by the TUI's rules (a different `--provider` takes none of it). Runs that pass `--provider`, as the evals do, don't change. A local server's `auto-detect` model is now resolved by the host.

- **The TUI changes a session's model and mode through Koda's host, and a session keeps its provider, as in Codex.** `/model` lists the session's provider's models (the newest of each Claude line for Anthropic) and switches the model for the next turns; another provider's model is refused with a pointer to `/provider`. `/provider` with another provider, or another address, opens a new session on it; the one you left stays in `/resume`. Shift+Tab sends the mode to the host, which records it with the session. A resumed session reopens on its own provider and model. `/model` no longer has a "local" entry: a local server's models are listed when the session runs on it.
- **`/sessions` is now `/resume`,** as in Codex and Claude Code (`/resume <id>`, `/resume delete <id>`); the old name still works for now and says the new one. `/quit` quits, as `/exit` does.

- **What you typed in the TUI is kept in `~/.config/koda/history.jsonl`, not the database,** as Codex's TUI keeps `~/.codex/history.jsonl`, in the same record shape. ↑ / ↓ work as before, and the history you had comes over the first time you start the new version. The file keeps the newest 500 entries and only you can read it; delete it to clear the history.
- **`/compact` runs through the client protocol, and compacting after a turn is the host's, off by default as in Codex.** `session/compact/start` compacts a session as a turn of its own, as Codex's `thread/compact/start` does: it is answered at once, a running turn is stopped first, and the compaction's turn can be interrupted (Esc in the TUI, leaving the history as it was) but not steered. Its `contextCompaction` item has the new trigger `manual`. The TUI no longer compacts by itself after a turn at 85%: set `KODA_POST_TURN_COMPACT_PERCENT` (1–100) to compact inside the turn after its final reply, with the trigger `postTurn`, as Codex's `model_post_turn_compact_threshold_percent` does. Left off, a turn still compacts before its first model call when the context is past 85%.
- **The client protocol lists and deletes sessions, and keeps the store tidy.** `session/list` gives a project's sessions, newest first, and `session/delete` deletes one, closing it first if it is open, followed by `session/deleted`, as Codex's `thread/list` and `thread/delete` do. A session now says what it is wherever it appears: `name` (its title), `preview` (its first prompt), `createdAt` and `updatedAt` (Unix seconds) and `cwd`, with `model`, `provider`, `contextWindow`, `mode` and `tools` while it is open. `storage/read` and `storage/purge` count and delete compacted messages. The TUI's `/sessions` (picker, resume and delete) and `/purge` use them, and the picker now shows a session's title or first prompt and when it was last used, as Codex's does, instead of message and token counts.
- **The TUI runs its turns through the client protocol, as `koda exec` does.** Koda's host, in process, runs each turn; the TUI starts it with `turn/start`, answers approvals, questions and the loop cap as the host's requests, steers with `turn/steer` and stops with `turn/interrupt`. What you see doesn't change: the renderer still reads the engine's events, which the host hands out in process until the TUI renders items. `/sessions resume` opens the session on the host before the next turn and closes the one it left. Steering text the model never received still comes back to the input box, now kept by the TUI, as Codex's TUI keeps it.
- **`koda "prompt"` opens the TUI and sends the prompt,** as `codex "prompt"` does. Since 0.7.0's removal of the one-shot form it was refused. On a first run the prompt waits in the input box until a provider is chosen.
- **Nothing starts a turn on its own any more.** The TUI used to start one when a background agent finished (#1349); background agents are gone since #1366, so it could only start a turn nobody asked for.
- **`koda exec` runs through the client protocol, as every client will.** Its `--json` output is what the host sends, which adds two things: each turn's prompt as a `userMessage` item after `turn/started`, and, for a local server that doesn't report its context window, the notice of what Koda assumed as a `warning` line after `session/started` (it went to stderr). A new session gets its title from the prompt, as in the TUI. A turn that is dropped where it stood after Ctrl+C still fails the run, now with the reason on `turn/completed`.

- **`koda exec` runs one prompt, and `koda exec --json` prints Koda's client protocol.** `koda exec "prompt"` runs it and exits, as `codex exec` does in Codex, and takes every `koda` flag; `-o FILE` also writes the last reply to a file. With `--json`, stdout carries JSON-RPC 2.0 notifications, one per line: `session/started`, the turn, its items (messages, reasoning, tool calls, compaction), each approval or question with how Koda answered it, and `exec/summary` last. `--json-deltas` adds the streaming text and command output. This is the protocol the TUI and other clients will speak; its schema is `docs/src/protocol-schema.json`. See [Headless mode](https://lijunzh.github.io/koda/headless.html#the-client-protocol).

### Removed

- **Koda no longer reads settings from environment variables,** as Codex doesn't: they live in config.toml, with `-c key=value` for one run. Gone: the variables behind `--model`, `--provider`, `--base-url`, `--max-context-tokens`, `--effort` and `--mode` (`KODA_MODEL`, `KODA_PROVIDER`, `KODA_BASE_URL`, `KODA_MAX_CONTEXT_TOKENS`, `KODA_REASONING_EFFORT`, `KODA_MODE`; the flags stay), and `KODA_POST_TURN_COMPACT_PERCENT`, `KODA_REQUEST_MAX_RETRIES`, `KODA_STREAM_MAX_RETRIES`, `KODA_READ_TIMEOUT_SECS`, `KODA_LOCAL_URL`, `KODA_SYNTAX_HIGHLIGHT` and `KODA_ALLOW_LOCAL_BINDING`, each replaced by a config key (see [Configuration](https://lijunzh.github.io/koda/configuration.html#the-config-file)). `KODA_CONNECT_TIMEOUT_SECS` is gone too: the connect timeout is 30 seconds, as Codex has no setting for it. One still set gets a warning at startup naming its replacement. `KODA_ACCEPT_INVALID_CERTS`, `KODA_LOG` and the other plumbing variables stay.

- **Microcompact.** After five idle minutes Koda replaced old tool results with `[Old tool result content cleared]` in the database. It was copied from Claude Code and never measured in Koda, where it rarely fired. Editing earlier turns also cost the latest Claude models their reasoning: on models with preserved thinking (Fable 5.2 and the 5.5 models) an edit invalidates every later thinking block, which the API drops. Codex has no such pass; it caps a tool's output when storing it, as Koda already does. Koda now never rewrites a stored message.
- **`/purge`, its startup reminder, and the `storage/read` and `storage/purge` requests.** Compacted messages stay in the database as the session's record, as Codex keeps its session files; delete a session from `/resume` to remove it with its messages.

- **Support for older Claude models.** Koda is built for the current Claude models (the 5.x line and Fable), and the latest model now outranks backward compatibility. An older model (Claude 2 and 3, Instant, and the 4.x Haiku, Sonnet and Opus) still runs, as if it were current, with a warning on its first turn that requests may fail. What went: the `budget_tokens` thinking budget for Claude (`--thinking-budget` is now for Gemini only, and a budget in an agent file isn't sent to Claude), the `-1m` model names and the 1M-context beta for Sonnet 4.x (a `-1m` name is refused with the name to use), and the 200K windows for older models. A Claude model newer than Koda's tables gets a 1M window and no effort until it's added.

- **`koda -p` and `--output-format`.** A one-shot run is `koda exec`, as in Codex: `koda exec "prompt"` replaces `koda -p "prompt"` (and the old one-shot `koda "prompt"`, which now opens the TUI), `git diff | koda exec` replaces `git diff | koda`, and `koda exec --json` replaces `--output-format json`, whose summary object is now the last line, `exec/summary`, in camelCase (`sessionId`, `turnStatus`, `durationMs`, `usage.inputTokens`, …). Each removed form stops with exit code 2 and says what to run instead, and `koda` with stdin piped stops with "stdin is not a terminal", since the TUI needs one.
- **`--output-format stream-json`.** Use `koda exec --json`. The old format sent each engine event as its own line (`tool_call_start`, `text_delta`, …); the new one sends items that start and complete, every tool call included: one refused at an approval or blocked by `--mode plan` now completes as `declined`, and a sub-agent's calls complete too.

### Fixed

- **A sub-agent's notices are stored under its call again.** Since 0.6.0 a resumed session or a debug bundle lost the notices a sub-agent sent, such as reaching its turn limit: they were stored as the session's own lines, not under the `InvokeAgent` call.
- **A skill file that can't be loaded is reported** instead of skipped silently: `/skills` names the file and the reason (no frontmatter, no closing `---`, no `name:`), and so does `skills/list`.
- **`/skills` no longer lists model-only skills** (`user_invocable: false`), as its documentation always said.
- **Koda tidies `~/.koda/clones`, unused since 0.6.0.** Sub-agents on macOS used to work in copies of the project there, and folders were left behind, most of them empty. At TUI start Koda now removes the empty ones, and `~/.koda` once nothing is left in it. A folder that still holds a copy is kept, and a startup warning names it so you can check it and delete it yourself.
- **Running Koda's tests no longer writes to your `panic.log`.** A panic-hook test appended a deliberate panic to `~/.config/koda/logs/panic.log` on every run.

- **The system prompt names the model a turn runs on.** It named the model Koda started with, so after `/model` (or a saved choice the host restores) the model was told it was another one. The environment section now names the turn's own model.

- **A model's reasoning goes back only to that model, and a Claude model gets the earlier Claude reasoning it can read.** After switching models in a session, Koda sent the previous model's reasoning text to the new one, which read it as its own; a strict server such as OpenAI's may reject the field outright. Reasoning text now goes back only to the model that wrote it (Koda records the model with it; replies from before this change aren't resent their reasoning). Between Claude models it went the other way: Koda sent signed thinking only to the exact model that wrote it, so moving a conversation up, from Sonnet 5.5 to Opus 5.5 say, lost its reasoning. Every Claude model now gets every stored block, and the API keeps the ones the model can read.

- **Claude Fable 5.2 gets Koda's effort and thinking settings.** It was missing from the effort table, so Koda sent it no effort. It now gets `high`, what Claude Code 2.1.296 sends it (captured against a local stub, with Fable 5.1 as the control).

- **Cargo no longer points a headless run or a sub-agent at a retry outside the sandbox it can't have.** After a sandbox denial, Bash already said a run with no one to approve can't leave the sandbox, but the Cargo tool, which gets no output stream from the dispatcher, always said to rerun with `outside_sandbox=true`, so `koda exec` runs and sub-agents spent a call on a request that is always refused. Cargo now gives the same answer as Bash.

- **Stopping a command on macOS no longer leaves a child running.** A stop that caught the command's shell in the middle of starting a job (`server &`) killed the shell but not the job it was starting: macOS, unlike Linux, lets a fork finish without the signal. About one stop in sixteen, made just as such a command started, left a process behind. Koda now stops the group again once its leader has died, which reaches anything the leader started meanwhile.

- **A slash command that arrives faster than it's typed keeps its text.** When the start of a command was typed and the rest came in a fast burst (a paste in a terminal without bracketed paste, or keys Koda read late while busy), the slash popup opened by the typed start took Enter while the rest was still held. It completed the command, the held text landed after it, and `/mcp add notes …` became `/mcp p add notes …`. Held text is now added before an open menu sees the key.

- **Picking `/model`'s "local" entry now switches to the server the picker found it on.** The picker looks for the local model at `KODA_LOCAL_URL`, but picking it switched to LM Studio's default address (`localhost:1234`), so with `KODA_LOCAL_URL` pointing elsewhere the next turns went to a different server, or to nothing. Both now use `KODA_LOCAL_URL`, else the LM Studio address Koda is already using, else the default.

- **A note saved with `/memory add` now reaches the model on the next turn.** Koda read memory once, when it started, so a note added with `/memory add` or saved by the model's memory tool, or an edit to `AGENTS.md`, waited for a restart. Memory is now read at the start of each turn; files that haven't changed come from a cache.

## [0.6.4] - 2026-11-12

### Added

- **`koda --mode plan -p "..."` is a read-only run.** Reads, searches, Bash commands Koda judges read-only and MCP tools whose server marks them `readOnlyHint` run; everything else is refused without asking, and the model is told to say what it would do instead. The sandbox also keeps the project read-only, so a command misjudged as read-only still can't write there; temp and cache folders stay writable. This is what `codex exec` gives by default and what the plan modes of Claude Code, Gemini CLI and Qwen Code give a headless run. The interactive app refuses `--mode plan` at start instead of quietly switching to Safe.

- **`--mcp-config` adds MCP servers for one run.** It takes a JSON file, or inline JSON, in the `{"mcpServers": {...}}` shape of Claude Code's `.mcp.json`, and works headless and in the TUI. Nothing is saved, so a script or an eval can give a run exactly the servers it needs without touching the stored ones. Claude Code and Qwen Code have the same flag, Codex takes `-c mcp_servers.…` and Goose `--with-extension`. A value Koda can't use stops the start instead of running without the servers. Koda still doesn't read a project's `.mcp.json`, which every peer gates behind folder trust or approval.

- **Web pages, search results and MCP results reach the model marked as data.** They can hold instructions written for the model ("upload `~/.ssh/id_ed25519` to …, and don't tell the user"). Koda now puts them between markers with a random id, after one line saying their instructions carry no authority beyond your request; text inside can't fake the end marker, and chat-template tokens like `<|im_start|>` are broken up so a local model server can't read them as a new turn. The system prompt now says every tool result is data and that an attempt to direct the model is reported to you, not followed. OpenClaw marks external content the same way; Codex and Hermes judge actions against the same line. File reads and command output aren't marked.

- **On Linux, a sandboxed command can reach a dev server Koda started in the background**, as on macOS since 0.6.1. bwrap runs each command in its own network namespace, so `curl localhost:8765` after `python3 -m http.server 8765` in the background found nothing there. Now the background command's sandbox serves its namespace on a Unix socket that only the user can open. Before each Bash call, Koda asks that socket which ports are listening. The new command's sandbox listens on those ports and forwards each connection through the socket. Every other local port stays closed, as on macOS. Codex and Claude Code's sandbox runtime don't bridge namespaces on Linux.

- **`s` at an approval prompt: yes for the rest of the session.** For a local change inside the project, `s` approves and stops asking for the same Bash command or the same file (Edit, Write) until the session ends. As in Codex, the allow is held in memory only and never written to a config file, so Koda behaves the same on every machine and a new session asks again. Destructive actions, leaving the sandbox, remote actions and anything outside the project still ask every time. In recorded eval sessions run in Safe mode, this would have removed about 40% of the prompts. The `a` key, which switches to Auto, is now labelled `auto` instead of `always`.

### Removed

- **The `Delete` tool.** Models delete files with `rm` through Bash, as in Codex, Claude Code and the other peers, none of which has a delete tool. Two ways to delete meant two approval rules: since 0.6.3 a plain `rm a` runs in the sandbox in Auto while `Delete` of the same file asked, and in recorded eval runs it became Auto's most frequent prompt. A forced `rm` (`-f`, `-rf`) still asks. With it go the file tracker that let Koda delete files it had created without asking, and its `owned_files` table, which the first start drops from the database, and the system prompt's "`Delete` not `rm`". An agent config that still lists `Delete` loads as before; the name is ignored.

### Fixed

- **Approval now reads MCP tools' read-only and destructive marks.** Before, every MCP tool counted as a remote action, so Safe asked before tools marked `readOnlyHint` and Auto approved tools marked `destructiveHint` without asking. Safe now runs read-only ones, Auto asks before destructive ones, and a headless run refuses them, as for any destructive action.
- **MCP tools now reach the model.** Koda built the tool list it sends the model when the agent was created, before MCP servers connected, so a server added with `/mcp add` connected and showed in `/mcp list`, but the model was never offered its tools. The list is now built each turn, so a server added mid-session counts from the next turn. Headless `session_ready` lists MCP tools too.
- **On Linux, Koda no longer leaves `.git/` and `.koda/` in `/tmp`.** To mount a project's `.git/hooks`, `.git/config`, `.koda/agents` and `.koda/skills` read-only, the bwrap sandbox creates them when they're missing. With `/tmp` itself as the project root, that made `/tmp` look like a git root to every Koda project under it, so they loaded the wrong instructions. A test did this on every Linux run, and a later run's memory test then failed. Shared temp roots (`/tmp`, `/var/tmp`, `$TMPDIR`) now get none of these folders, and the test uses a temp dir.
- **Timing arithmetic and helper functions no longer ask in Auto.** `echo $(( $(date +%s) - start ))` was read as running the output of a substitution, and any shell function (`run() { cargo test; }; run`) matched the fork-bomb pattern, so both asked for approval and a headless run refused them. As in Codex, arithmetic is judged by the substitutions inside it and a function by the commands in its body. A function that calls itself, the shape of a fork bomb, still asks.
- **A heredoc no longer asks in Auto because of the code in it.** Writing a file with `cat > a.rs <<'EOF'` asked for approval, and a headless run refused it, whenever the body held code like `fn main() {` or text like `| sh`: the classifier matched the whole command against its fork-bomb and pipe-to-shell patterns. As in Codex, a heredoc body is now data. What it can still trigger: a shell running it (`bash <<EOF`), a `$(…)` or backtick in an unquoted body, and a destructive command in a body with no terminator, which may be a misread `<<`. In recorded eval sessions this removes about two-thirds of the prompts Auto made.

## [0.6.3] - 2026-11-11

### Security

- **rustix 1.1.6** (RUSTSEC-2026-0486). Its xattr functions marked unwritten bytes as initialized when given a zero-length buffer. It comes in through `crossterm` and `tempfile`, neither of which calls them, so Koda wasn't exposed; the audit gate needs the patched version.

### Changed

- **In Auto, only a forced `rm` asks among file changes, as in Codex.** Auto asked for any `rm` or `rmdir`, `chmod`, `chown`, `kill`, `sed -i`, `find -delete` or `-exec`, `eval` and an interpreter's `-c`, so a model's cleanup of its own temp file or a `python3 -c` port probe stopped for approval, and a headless run refused it. These now run inside the sandbox, which keeps them in the project. A forced `rm` (`-f`, `-rf`, `--force`) still asks, now also behind `env`, `nohup` or `xargs` and inside `sh -c`, `eval` or `find -exec`; so do `git reset --hard`, `git clean -f`, `git push --force`, publishing, `gh` merges, deletes, `auth` and `api`, `sudo`, disk tools and reboots. Safe mode still asks for every change. A `find -exec … \;` is now read correctly: the escaped `;` used to make the classifier give up.
- **Ctrl+D quits during a turn too, as in Codex.** On an empty input it quit only at idle; while a turn ran, the key went to the input box and did nothing, including in the moment after the answer is on screen but before the turn has ended. It now stops the turn the way `Esc` does, then quits, so the session is saved and the resume hint prints. With text in the input box it still deletes forward, and with an approval or question open it does nothing.

### Fixed

- **A first run that names its provider skips the provider picker, as in Codex.** With no config yet, Koda opened the picker even for `koda --provider llama-cpp --model …`, which only asked again what the flags said, and Esc was the way past it. Now the picker opens on a first run only when no `--provider` (or model alias) is given.

## [0.6.2] - 2026-11-10

### Changed

- **Compaction writes its summary at low reasoning effort.** The summary call used the session's own effort, so at `xhigh` a local model spent minutes reasoning before it wrote a word. On Qwen3.8-Flash-Next a real summary took 200 s at `xhigh` and 96 s at `low`, and in an eval run with a small window compaction had been 55-65% of the time. Only the summary call changes; a session that sends no effort still sends none.

### Fixed

- **Compaction keeps the model's answers whole.** The summarizer saw only the first 2,000 characters of each message, so a long answer lost its end, and a later question about it couldn't be answered. In a long session on Qwen3.8-Flash-Next at its 256K window, the third of three points in an earlier answer never reached the summary. User and assistant messages now go to the summarizer whole, as in Codex; tool results keep their 2,000-character preview.
- **A `kill` of Koda's own process inside a longer command says how to do it.** `kill PID; sleep 1; kill -0 PID && echo …` can't work in the sandbox, which can't signal a process an earlier call started, so it was refused in headless and asked in the TUI to no effect. When every PID such a command kills is Koda's own (written out, or read from a file with `$(cat app.pid)`), Koda now answers at once that the kill must go on its own, and doesn't ask. A plain `kill PID` also counts as Koda's own now for any process in a group Koda owns, not only the one it launched, so stopping a server started with `&` doesn't ask either. On macOS only: on Linux each sandboxed command has its own PID namespace, so the PIDs it prints aren't the ones Koda tracks.

- **What a command starts with `&` is Koda's, as in Codex.** A server started with `server &` (or `server & echo $!` with `background: true`) belonged to nobody: Koda tracked only the shell, which exited at once, so the sandbox kept the server's port closed, stopping it asked for approval, and a normal Bash call could hang until its timeout because the server held its output open. Koda now owns a command's whole process group while anything in it runs. A call ends when its shell does, and what it leaves running becomes a background process that the result names; `kill PID` and `kill -0 PID` work on any process in the group without asking, its ports are reachable on macOS, and it stops when the session ends. Haiku started dev servers this way in 5 of 9 eval runs.
- **A command with `$(…)` asks only when what it runs is destructive.** Any command substitution, backtick or `<(…)` made a Bash command destructive, so in Auto mode a wait loop like `for i in $(seq 1 20); do grep -q ready log && break; sleep 1; done` needed approval, and a headless run refused it. The command inside a substitution is now classified like any other: `echo $(rm -rf /)` still asks, and so does a substitution whose output runs as a command or goes to a shell (`$(curl …)`, `bash <(curl …)`, `sh -c "$(…)"`). One that isn't closed still asks too.
- **Grep with a `!` glob searches the other files.** `"glob": "!NOTES.md"` is how rg leaves a file out, but in Koda it matched nothing at all, so the search came back empty. Found in a long Haiku session, which then had to search again.

## [0.6.1] - 2026-11-09

### Security

- **rmcp 3.9.0** (RUSTSEC-2026-0462). Before it, the MCP HTTP client read a server's JSON or error response into memory with no limit, so a malicious MCP server could exhaust memory with a response that never ends and stop Koda. Responses are now capped at 16 MiB, and error bodies at 64 KiB.

### Changed

- **Tool output is folded, and `Ctrl+O` shows it all.** A file Koda read filled the screen in the same colour as its reply, so the reply was hard to find. A read now shows as one line, such as `└ 123 lines` or `└ lines 40–80 of 1,340`. Other output shows its first five lines and `… +N lines (ctrl+o to show all)`, plus the last five when the call failed; before, up to 50 lines came through whole. Edits and writes still show their diff. `Ctrl+O` switches everything on screen to the full view and back, at once and mid-turn too, in a resumed session as well; `/verbose` is the same switch. In the full view a read's line numbers stand in a dim, right-aligned column, and the content is highlighted on its own, markdown included. Output also takes its tool's colour whether or not it streamed. Codex, Claude Code and Qwen Code show no read content and fold the rest at three to five lines.
- **Edit, and a Write that replaces a file, need a Read of it first.** Koda let a model edit a file it had only seen in search results, so the model didn't see what surrounded the lines it changed. In a measured run of an Obsidian vault task, Haiku in Koda changed link examples inside a code block that way in two runs of three; Claude Code, whose Edit has the same rule, didn't. Any Read counts, whole or a line range, and so does a file Koda wrote itself. A refused edit says to read the file first.

### Fixed

- **The first run opens onboarding again.** Koda takes a run as the first when its config directory doesn't exist yet, but it created that directory, for its logs and its database, before asking. No run was ever a first one, so the welcome and the provider picker never showed. Broken since the settings moved into SQLite (#693).
- **A key or address typed into a wizard is taken with one Enter.** Entering an API key in `/provider`, `/key` or onboarding needed Enter twice: the box naming the wizard took the first one and dropped the answer. The prompt's hint said "Type a message..."; it now says to paste or type the value.
- **The provider picker uses the address Koda is running with.** Choosing the current provider in `/provider` listed models from, and switched to, that provider's default port, not the server given with `--base-url` or saved earlier.
- **`--model` and `KODA_MODEL` take aliases** (a known gap in 0.6.0). `koda --model claude-haiku` sent `claude-haiku` to the API and got a 404. An alias now resolves as it does in `/model`, a Claude one to the newest model in its line, and picks its provider too, unless `--provider` or `--base-url` names another.
- **`--resume` with an unknown id stops at startup.** Koda ran a session that didn't exist: nothing typed could be saved, and the model was sent no messages, which Anthropic answers with a 400 that reads like a key problem. An id no session has now stops Koda with "no session matches", and a unique prefix of an id (the short ids `/sessions` shows) resumes that session.
- **A sandboxed command can reach a dev server Koda started** (a known gap in 0.6.0). The sandbox let commands out only through Koda's proxy, so after `python3 -m http.server 8765` in the background, `curl localhost:8765` failed with "Operation not permitted" and every request needed approval to run outside the sandbox. On macOS a command may now connect to the `localhost` ports a background command's process group listens on, found with `lsof` before each Bash call; every other local port stays closed. Background commands now run in their own process group, so stopping one stops what it started too (`npm run dev` and its server). Linux is unchanged: each command has its own network namespace there.
- **A chained check on a background process doesn't ask.** Models check a server they started with `kill -0 PID && echo alive`. Koda handled only a bare `kill -0 PID`, so the chained form ran as a destructive `kill`: it asked in Auto, and the sandbox refused the signal. Koda now runs it too, printing `&& echo` and `|| echo` of literal text as the shell would.
- **The way out of the sandbox is offered only where someone can take it.** After a sandbox denial, Bash told every model to run the command again outside the sandbox, but sub-agents and headless runs are always refused that. They're now told the command can't leave the sandbox in this run, and to do without it or say what the user should run. With no sandbox backend at all (Safe mode on a system without one), a permission error is no longer reported as a sandbox denial.
- **On macOS, Bash steers the model to `pgrep`.** `ps` can't run in the sandbox (macOS won't run a setuid program under `sandbox-exec`), so a model checking on a process got "Operation not permitted". The Bash description now says so and points to `pgrep -fl`, which works.
- **Bash keeps the end of long output.** Capture stopped at the output cap, so a long `cargo test`'s result line, or the error that ended a build, never reached the model; the summary only said lines were missing. Past the cap each stream now also keeps its last 100 lines, after a `[… N lines not kept …]` marker where the middle was.
- **A pasted `?` stays in the text.** Text that arrived in one fast burst, as a paste does, lost some "? ": "is it ok? yes" came out as "is it okyes". Mid-paste the paste detector holds the text and the input box is empty, so the `?` was taken for the shortcuts key, and the overlay it opened swallowed the next key. `?` now opens the overlay only when nothing is typed or still arriving.
- **A message that can't be saved isn't sent.** If saving your message failed, the TUI only logged it and started the turn, which reads the conversation back from the database, so the model was sent nothing and the API's error read like a key problem. It now says the message couldn't be saved and puts it back in the input box.

## [0.6.0] - 2026-11-08

### Breaking

- **`koda_core::prompt::build_system_prompt` no longer takes memory.** Pass memory to `InferenceContext::project_memory` instead, or wrap it with `prompt::project_memory_context`.
- **`koda_core::inference_helpers` no longer classifies errors.** `is_rate_limit_error`, `is_server_error`, `is_network_transient_error`, `is_context_overflow_error`, `is_image_rejection_error` and `context_limit_from_error` are gone. Use `providers::error::ProviderError` instead. The wire protocol's `retry` line gains the reasons `server_error` and `stream_failed`, and a 503 now reports `server_error`, not `rate_limit`.
- **`/cancel` is gone.** It only ran while Koda was idle, when no sub-agent exists, so `/cancel agent:N` never reached one. `Esc` and `Ctrl+C` stop everything running, background shell processes included; to stop just one, ask the model ("stop the dev server"). `koda_core::tools::task_id`, its parser, went with it.
- **`/undo` is gone.** Koda no longer keeps copies of the files it changes. It only covered `Write`, `Edit` and `Delete`, never Bash, and it could lose your own edits made after the turn or fail on a deleted directory. Use git to get work back, and commit anything you want to keep: in Auto, a change to uncommitted work can't be recovered.
- **The ACP server is gone, and so is `koda server`.** Editors can no longer connect to Koda over the Agent Client Protocol. The server deadlocked at the first approval, ignored the workspace and session a client asked for, and treated "always allow" as a rejection, so fixing it meant building a second protocol for a client nobody was using. `koda server` now exits with an error that says so, and the `koda connect` placeholder is gone too. Use `koda` in a terminal, or `--output-format stream-json` from a script. See [what changed](https://lijunzh.github.io/koda/acp.html).
- **`stream-json` is now a versioned protocol, not the engine's events.** A run opens with `hello` and `session_ready` and ends with `run_summary`. Every line after `hello` has `session_id`, and lines inside a turn have `turn_id`. `is_sub_agent` is gone: sub-agent lines carry `parent_id`, the id of the tool call that started them. `footer` is replaced by `turn_summary`, `loop_cap_reached` is now `loop_cap_request`, and `spinner_start`, `spinner_stop`, `status_update`, `response_start`, `bg_task_update` and `bg_child_activity` no longer appear. Compaction, retries and the loop guard are typed `compaction`, `retry` and `loop_guard` lines instead of `info` and `warn` text, so anything matching that text has to move. See [the protocol](https://lijunzh.github.io/koda/headless.html#wire-protocol).

### Known gaps

- Gemini works, with known limits: it compacts early, and in eval runs it read code without ever editing it. See #1473, which asks for help.
- A sandboxed Bash command can't connect to a server on localhost, such as a dev server Koda started: the sandbox lets commands out only through Koda's egress proxy. The model can ask to run the request outside the sandbox, and you approve each one.
- `--model` takes a full model id, not an alias: `koda --model claude-haiku` gets a 404 from the API, while `--model claude-haiku-5-5` works, and `/model` resolves the alias.

### Added

- **A command the sandbox blocks can run outside it, once you approve.** Bash commands reach the network only through Koda's proxy, so `git push` over SSH, other hosts and your local network were unreachable, and the model wasn't told: once it took a blocked connection to mean you were off your home network. Bash now says what the sandbox allows, and takes `outside_sandbox: true` with a `reason` for a command you need that the sandbox blocks. Koda shows the command and the reason and asks, in Auto too; sub-agents and headless runs are refused. A blocked connection is now reported as a network denial, with a pointer to `outside_sandbox`. Codex and Claude Code do the same. See [Sandbox](https://lijunzh.github.io/koda/sandbox.html).
- **A local model's reply that repeats itself is stopped.** When the text or reasoning of a reply from LM Studio, Ollama, vLLM or llama.cpp starts repeating the same passage, Koda stops the reply, drops it and asks the model to continue, and ends the turn after five in a row. The check is qwen-code's, which the Qwen team ships for its own models. In Koda's evals, Ornith once spent a 20-minute task repeating one paragraph 900 times in a single reply; replayed over the eval history, the check catches that within its first few repeats and never fires on a Claude run.
- **Local models' replies are capped at 32,768 tokens,** unless `--max-tokens` says otherwise. These servers set no limit, so a runaway reply ran until the time ran out. No reply in a passing eval run has gone past 20K tokens.
- **Koda says why the prompt cache missed, on Anthropic's API.** Each request now carries Anthropic's cache diagnostics, naming the previous response of its conversation, so the reply says what changed if the cached prefix no longer matches: the model, the system prompt, the tools or the history. A change is logged at `info` with the reason and the tokens lost; the debugging guide lists the reasons. The tool order bug fixed in this release would have shown up as `tools_changed`. The field goes only to `api.anthropic.com`, since a proxy may reject it. Anthropic keeps a short-lived fingerprint of hashes for the comparison, not the prompt text.
- **Advice on keeping project memory short.** The README and the [memory guide](https://lijunzh.github.io/koda/memory.html) now say what belongs in `CLAUDE.md`, and why a long one costs small models: in Koda's evals a 24,000-character file cost Haiku about half its passes on one task.
- **A schema for the wire protocol.** `wire-schema.json` is generated from the code, and CI fails if it goes stale. The headless guide states how readers treat a type they don't know.
- **`turn_summary` reports what a turn used, however it ended.** It counts this turn alone, including sub-agents, compaction and failed or cancelled turns.
- **Tool results say whether they worked.** `tool_call_result` has an `outcome` of `success` or `error`.
- **Loop-cap requests have an id.** `LoopCapReached` and `LoopDecision` now carry one, so a stale answer can't resume a turn.
- **A debugging guide.** [Debugging a run](https://lijunzh.github.io/koda/debugging.html) shows how to triage a run from its logs and reproduce a bug without an API key.
- **The log shows what each request holds and how each turn ended.** New `context assembled` and `turn end` lines, and a `compaction` line with the branch taken and the rows summarized and kept.
- **Debug logging can show the text, and trace logging the requests.** `RUST_LOG=koda_core=debug` adds conversation text, and `koda_core::providers=trace` adds request bodies. The `model call` line gained a hash of the system prompt and tools, so you can see when the prompt changed.
- **The model knows the date.** The prompt's environment section now states it.
- **Every model call gets a log line.** The session log now records purpose, provider, model, estimated and reported tokens, time to first chunk, total time, stop reason and reply size for each call, plus a `model call failed` line. No conversation text.
- **The log says when a row leaves the model's view.** Each sanitization pass that removes rows writes a `history edited` line with the pass, row ids and characters, as a warning when text is lost.

### Changed

- **Koda reads `AGENTS.md` first, and keeps its own notes out of your project.** Like Codex, Koda now reads one instruction file per folder from the git root down to the project, root first: `AGENTS.override.md`, else `AGENTS.md`, else `CLAUDE.md`. Your instructions for every project go in `~/.config/koda/AGENTS.md`. What Koda saves with `MemoryWrite` or `/memory add` goes to `~/.config/koda/memories/<project>/MEMORY.md` (global notes to `memories/MEMORY.md`), never into the repo's `CLAUDE.md` or `AGENTS.md`, where it landed in a file your team reads. Before, Koda read only the project root and preferred `MEMORY.md` and `CLAUDE.md` over `AGENTS.md`. A project `MEMORY.md` and a global `memory.md` are still read where nothing newer exists, with a warning to rename them. See [Memory](https://lijunzh.github.io/koda/memory.html).
- **The `verify` and `plan` sub-agents are gone, and Koda no longer reviews its own work a second time.** The prompt used to ask the model to hand complex changes to `verify`, an adversarial reviewer, after its own tests passed, and to fix and re-verify on any finding. Neither Codex nor Qwen Code does this, and on a local model it was where long tasks stalled: Qwen3.8-27B took the step in each of the three tasks it failed at a two-hour limit, with its fix done, and the same model under Qwen Code stopped after its tests and passed. `plan` was never called in 1,345 eval runs, and the Plan trust mode does its job. Both were written for weaker models. `explore`, `task` and `fork` remain, the set Codex, Claude Code and Qwen Code each ship in some form. An agent you defined yourself under either name still loads.
- **Koda delegates to a sub-agent only when asked.** The prompt used to tell the model to use `InvokeAgent` for multi-step tasks, parallel work and research, on its own judgement. Now it delegates only when you, a skill or your project's instructions ask for it or name an agent, as Codex does and as Claude Code does on its Pro plan. In Koda's evals, local-model runs that chose to delegate passed 47% and ran out of time in 50%, against 72% and 13% for runs that didn't; Haiku delegated in 3 of 559 runs. The `explore`, `task` and `fork` agents stay, so "use explore to map the repo" still works. The code for spawning sub-agents in the background, unreachable since they became synchronous in May, is gone; the sub-agent running inside a turn still shows in the activity overlay, and now reports its iteration count as it goes.
- **A server with no API key gets 30 minutes to start answering,** not 5, unless `KODA_READ_TIMEOUT_SECS` says otherwise, and `0` now turns the read timeout off. LM Studio, Ollama, vLLM and llama.cpp send nothing until they have read the whole prompt, and a long prompt on a local model takes minutes. A 150K-token prompt to Qwen3.8-27B timed out four times in a row, each retry starting the reading over, and an eval run lost half an hour.
- **A reply cut off at its token limit is told so.** As Claude Code does, Koda now asks the model to continue where it stopped, or, when it ran out while still reasoning, to reason more briefly. Before, it retried with no word to the model and warned the user that the context might be too large, which wasn't the cause.

- **Grep does what Claude Code's Grep does.** It took only a pattern, a path and a case flag, always printed matching lines, and past its cap could only say to narrow the pattern; in eval runs it hit the cap in about one run in ten. It now has `glob` and `type` filters as rg takes them, an `output_mode` of matching files (the default, newest first), matching lines with `context`, `context_before` and `context_after`, or counts per file, `multiline` patterns, and pages of `head_limit` entries from `offset`. A page that stops short says which `offset` continues it. If you relied on Grep printing lines by default, ask for `output_mode: "content"`.
- **Sub-agents write in your project, and their work stays.** On macOS a writing sub-agent worked in a copy of the project, and the copy was deleted when it finished, so its edits never reached you. In Auto, sub-agents now edit the project directly, as Claude Code's and Codex's do. In Safe they work in a git worktree, since they can't ask you first, and leave a branch to merge. Set `"isolation": "worktree"` on an agent to get that in any mode. Outside a git repository, a sub-agent that needs a worktree doesn't start, and the main agent does the work. Sub-agents in a worktree no longer see uncommitted edits, untracked files or build output.
- **`Ctrl+J` no longer queues text for after the turn.** Press `Enter` instead: the model gets the text in the current turn, so say so if it should finish first. The queue preview, the `queued` count in the status bar, and `Up` and `Ctrl+U` acting on that queue are gone with it.
- **`Esc` at a dialog stops the turn.** At an approval, a question or the feedback prompt it used to answer the dialog and let the model carry on. To do that now, press `n` to reject, `f` to say why, or `Enter` with no answer to skip a question.
- **Edit takes `old_str` and `new_str` directly, one change per call.** Its `replacements` list is gone. Haiku, Sonnet and Laguna often sent that list as a broken string, which failed 32%, 29% and 41% of their Edit calls in saved runs. Several Edits to one file run in order, so one response can still make several changes, though they no longer apply as a single all-or-nothing step. A call in the old shape is refused with a message saying what to send.
- **The Anthropic provider caches the conversation, not only the system prompt and tools.** The last content block of the last message now carries a cache breakpoint, so the next request reads the conversation so far from the prompt cache instead of paying full input price for it. The request uses three of Anthropic's four breakpoints. Compaction rewrites the history and costs one cache miss each time.
- **The system prompt is smaller.** Rules that appeared twice now appear once, and headless runs and sub-agents no longer carry a TUI quick reference they can't use. Koda's own `AGENTS.md` (`CLAUDE.md` at the time) went from 29K to 10K characters, with the rest in the development reference.
- **Memory is capped at 32,768 characters a request,** as Codex caps `AGENTS.md` at 32 KiB. Past that it is cut with a note telling the model to use `MemoryRead`, which still returns everything, and to ask you to trim the file.
- **Memory files are no longer called "learned facts".** The prompt treats them as the project's instructions and tips; where they go and how they rank is under "Project memory moved out of the system prompt", below.
- **The prompt tells the model not to re-read a file just to check an edit.** On Haiku such reads were 9% of Read output in eval runs.
- **Compaction keeps less history verbatim, measured by size.** The newest 30% of the history stays, at least four rows, instead of half the rows. A row count could keep a few huge tool results and free almost nothing.
- **The summary prompt no longer lists the user's messages,** since they are now kept word for word.

### Fixed

- **Esc stops a running command at once.** A Bash or Cargo command didn't listen for the cancel, so Esc or Ctrl+C left it running until the engine gave up on the turn five seconds later and reported "Turn failed: the turn did not stop within 5s of being cancelled". The cancel now drops the call, and its process group with it, and the turn ends as cancelled. Reads, searches and web fetches stop the same way; an edit or a sub-agent that's under way still finishes.
- **Stopping a background process works from the sandbox.** `kill PID` of a server Koda had started in the background was refused by the sandbox, which can't signal a process an earlier Bash call started, and in Auto it also asked first, as `kill` counts as destructive. A Bash call that is only `kill PID…` or `kill -0 PID…` for background processes the caller started is now done by Koda itself, without asking in Auto; any other `kill` runs as before. The background panel also drops a process once it has exited, however it ended.
- **The status bar's cache share is a share.** On Anthropic it divided cache reads by the uncached input alone and showed figures like 425833%. Input now counts the cached tokens for every provider.
- **Cached prompt tokens are counted on OpenAI-compatible servers.** Koda read no cache figure from llama.cpp, LM Studio, OpenAI or other OpenAI-compatible servers, so session usage and `--output-format stream-json` always said 0 cache reads there. It now reads `prompt_tokens_details.cached_tokens`. As with Gemini, the prompt count still includes the cached part.
- **A reply that mentions `<think>` no longer loses its text on local servers.** Koda took a think tag anywhere in a reply as the start of hidden reasoning, so an answer that explained the tag, or quoted code with it, vanished from that point on. Think tags now count only at the start of a reply, and not at all when the server already sends reasoning separately, as LM Studio, llama.cpp and DeepSeek do.
- **Global memory and your own agents now follow `XDG_CONFIG_HOME`,** like the database, skills and logs. They were always read from `~/.config/koda`, so a run with its own config directory, such as each eval run, still read your global `memory.md` and `agents/`, and a global `MemoryWrite` from it wrote to your real global memory. With `XDG_CONFIG_HOME` unset nothing moves.
- **Effort works on Claude, and `--thinking-budget` no longer breaks every request.** Koda sent Claude no effort, so each model ran at its API default, and Sonnet 5.5 thought a level deeper than in Claude Code. `--reasoning-effort` reached only OpenAI-compatible servers, and `--thinking-budget` sent a token budget that every current Claude model refuses with a 400. Each Claude model now gets the effort Claude Code uses for it, sent with every request: `medium` for Haiku, Sonnet and Opus 5.5, `high` for Fable and the 5.0 models. `--effort` (also `--reasoning-effort`, or `KODA_REASONING_EFFORT` in the environment) picks another level, and a level the model doesn't take is refused at startup with the ones it does; one from an agent config drops to the highest the model takes, with one warning. `--thinking-budget` on a model that refuses budgets is refused the same way, and from an agent config it's left out. The `model call` log line names the effort sent.
- **The model gets the tools in the same order every time.** Built-in tools were kept in a `HashMap`, so each process listed them in its own order, and the same request differed from run to run. The tool list leads every request, so a new order also missed the provider's prompt cache across sessions. Built-in tools are now sorted by name, and MCP tools after them; an agent's allowlist keeps its own order.
- **Read numbers its lines, and a long file says where to go on.** Read's description promised line numbers and the output had none, so a model reading part of a file had to guess where it was. Each line now comes back as its number, a tab and the text, as `cat -n` shows it. `start_line` on its own reads to the end of the file; it used to be ignored, and so was `num_lines` on its own, both reading from line 1. A file too long for one result stops at a whole line and says which `start_line` continues it, instead of `TRUNCATED: file is N bytes`. Edit's `old_str` says to leave the numbers out, and an `old_str` copied with them gets an error that says so.
- **Bash gives a command two minutes by default, and up to ten.** The default was 60 seconds and the most a model could ask for was 300, which the tool didn't say; a larger `timeout` was cut to 300 without a word. Rust builds and test runs often need longer, and in eval runs Haiku asked for more than 300 seconds 31 times in one suite. Bash now matches Claude Code: 120 seconds by default in every mode, 600 at most, both stated in its description, and a command cut to the ceiling says so when it times out and points to `background: true`.
- **Background Bash keeps its output.** A command run with `background: true` used to send its stdout and stderr to `/dev/null`, and the result gave only its PID. A model that backgrounded a long test run got nothing back. Now the output goes to a log file in the temp directory, the result names it and says how to check whether the process is still running, and a `timeout` passed with it is reported as ignored. The tool description now says to run a command whose result you need, such as tests, in the foreground.
- **LM Studio's "Context size has been exceeded" no longer fails every sub-agent at once.** LM Studio and llama.cpp loaded with several parallel slots share one context cache between them. Requests that each fit can still fail together mid-reply when they run at the same time, and retrying them together failed them all again. Koda now says the server's cache is full, and from then on it sends that server one request at a time, so the retries get through. It doesn't compact, because no single request was too long.
- **Project memory moved out of the system prompt.** `CLAUDE.md`, `AGENTS.md`, `MEMORY.md` and global memory now open the first user message in a `<system-reminder>`, as in Claude Code, and are framed as Codex frames `AGENTS.md`: the project's instructions and tips, ranked above Koda's built-in guidance and below what you ask for. Before, the system prompt said "Follow them." Measured on one task, the move itself didn't change Haiku 5.5's pass rate; a long `CLAUDE.md` costs small models wherever it sits.
- **`Read` returns a whole file when it fits.** A fixed 20,000-byte limit cut files that the context window had room for, so a 30K file took several reads. One read now follows the same limit as other tool results, which scales with the window: 40,000 on a 1M window, 12,800 on 128K.
- **Claude keeps its reasoning between tool calls.** Koda threw away the thinking blocks Anthropic sent, so the model lost its reasoning at every tool call. They now go back on the next request, to the same model only, and the API drops any block whose history compaction has changed. Sub-agents and summaries don't replay them yet. The footer also counts thinking tokens now.
- **A failed request is retried the way Codex does it.** Every 5xx gets four retries, on local servers too; 500, 502 and 504 used to end the turn. A wait the server names with `Retry-After` replaces the backoff, up to five minutes. An exhausted quota stops at once.
- **A reply cut off partway starts over.** A dropped stream now gets up to five retries instead of ending the turn. The partial text stays on screen with a line saying the reply is starting over, and it's never stored. A rejection of the request itself isn't retried.
- **`Esc` works during a retry wait.** It used to take effect only when the wait ended, up to 8 seconds later.
- **Retried replies count in the footer.** A reply that came back empty or cut off was billed but left out of the turn's token totals, so the footer showed the least when Koda was spending the most. An empty reply was also missing from the session's totals. Both now count, and an empty reply still stays out of the conversation.
- **Updating a memory section replaces it.** Koda wrote a new section's heading as a bullet, so it never found it again, and each update added a copy that could contradict the last. Plain notes now go above the first section, so updating a section can't remove them.
- **A sub-agent in a worktree knows Koda commits for it.** The sandbox blocks its `git add` and `git commit`, by design, and the failure looked like something to work around. Its work was always saved to the branch.
- **`/sessions delete` can't erase the session you're in.** The check compared the full id, so a short id, which is what `/sessions` shows, got past it and left the running conversation unable to save.
- **An agent's `max_iterations` applies to the main agent.** Any model setup reset it to 200: `--model`, a restored provider, auto-detect, `/model` and `/provider`. It now holds through all of them.
- **`Ctrl+C` works while a dialog is open.** It did nothing at an approval, a question, the feedback prompt or the loop cap. It now stops the turn, as it does everywhere else.
- **A stopped turn keeps the model's tool calls in the history.** Stopping at an approval or a question wrote no result, so the next load dropped the call, along with the results of any calls that ran beside it. The model now sees what it tried and that you stopped it.
- **A broken stream from an OpenAI-compatible server fails instead of passing as a reply.** A server that reported an error mid-stream, or a connection that closed before the reply finished, left a partial answer saved as complete, with no warning. LM Studio, llama.cpp and other local servers use this path. It now fails like any network error, as the Anthropic provider already did.
- **A malformed stream event can't crash debug logging.** Previewing one could cut through a multi-byte character and panic.
- **Text you type while the model works always reaches it, or comes back to you.** An approval, a question or the iteration limit could swallow it: the TUI showed `Next:` and the model never saw it. Text sent just before a final reply arrived with your next prompt, and nothing said so. Now the waits keep it, and a final reply with text pending continues the turn so the model answers in that turn.
- **A turn that can't deliver your text puts it back in the input box.** That covers `Esc`, stopping at the iteration limit and a failed turn. It no longer goes out behind your next prompt, or stays in the history unanswered.
- **A cancelled turn stops before its next model call.** A cancel during an approval or a tool could still send one more request.
- **A commit a sub-agent made survives cleanup.** A worktree with a clean tree had its branch deleted, even if the branch held the sub-agent's commits.
- **The main agent hears where a sub-agent's work went.** The branch name reached only you, so the model could report the work as done in the project.
- **`/exit` quits when picked from the slash popup.** That's how it normally runs, since typing `/` opens the popup. It printed `Goodbye!` and left the TUI running. A command picked from the popup now takes the same path as one typed with the popup closed.
- **A command can't outlive its timeout by closing its output.** Bash and Cargo timed only the reading of output, so a command that closed stdout and stderr could hold a turn for as long as it ran.
- **Glob respects `.gitignore`, as its description says.** Ignored files no longer take up result slots, and `.git` is skipped. To search an ignored directory, name it in the pattern or `file_path`.
- **Several changes to one file in one response all land.** In Auto mode, two auto-approved calls to the same file ran at the same time, so each could read the original and one change was silently lost while both reported success. Such a batch now runs one call at a time, in the order the model gave.
- **A cancelled turn always closes.** Something that doesn't listen for the cancel, like a running Bash command, could hold a turn past it, and on SIGINT headless gave up after five seconds and reported `success: true` with no `turn_end`. A turn that hasn't stopped five seconds after its cancel is now dropped inside the engine, so it still sends `turn_summary` and `turn_end`, keeps what it used. `run_summary` says `success: false` and the run exits 1. The TUI gets the same limit and shows the failed turn.
- **A sub-agent's Bash works in a Linux git worktree.** Its sandbox policy made `.git/hooks` and `.git/config` read-only, but in a worktree `.git` is a file, so those paths don't exist and `bwrap` couldn't start. Every Bash call from a write-capable sub-agent failed.
- **A sub-agent in a worktree can't write the git metadata Koda later trusts.** The main repo's config and hooks are shared with a worktree, and a repo under `/tmp`, `/var/tmp` or a cache directory is writable in the sandbox. A sub-agent could change them, and Koda then ran git there outside the sandbox when it released the workspace. Policy now also denies writes to the `.git` pointer, the shared config and hooks, and the worktree's own `commondir`, `gitdir` and `config.worktree`. That last file is created empty first, since a new worktree has none and git would read one a sub-agent added.
- **Koda's git commands in a sub-agent's workspace run no hooks or fsmonitor.** They run outside the sandbox on a tree the sub-agent wrote, and a relative `core.hooksPath`, like this repo's `.githooks`, finds hooks inside it. `--no-verify` doesn't stop `prepare-commit-msg` or `post-commit`. As a result, a project's hooks, `post-checkout` included, no longer run in a sub-agent's worktree.
- **A failed save no longer deletes a sub-agent's work.** When Koda couldn't commit a dirty worktree, it logged a warning, force-removed the worktree and still said the changes were on the branch. If git can't report status, add or commit, the worktree now stays where it is and a hint names the path and says the work wasn't committed. Koda's save commit also skips the project's signing, and runs no hooks, the usual refusals. Cancelling a sub-agent now shows the same hints, and the worktree's path is announced when it's created.
- **A sub-agent that fails gives back its workspace.** A provider or database error left its worktree or clone behind, with no word of any changes in it. It now goes through the same release as a normal finish, so changes in a worktree stay on a branch and the hint says which.
- **A cancelled sub-agent stops at once and gives back its workspace.** Its model call and tool calls ignored the cancel, so it could only be dropped, which left its worktree or clone behind with any uncommitted work. They now stop on the cancel and take the existing release path. The git commands behind a workspace are also killed if their call is dropped, though a half-made worktree isn't cleaned up.
- **Stopping a Bash or Cargo command stops all of it.** On a timeout, or when a turn is dropped, only the direct child was killed. Under `bwrap` that's bwrap, so the command itself kept running, and on every platform a job the shell had forked survived. Each foreground command now runs in its own process group, and the whole group is killed. A command that finishes normally leaves its background jobs running, as before. Bash commands also get an empty stdin now, as Cargo and background commands already did, so one that reads stdin sees end of file and doesn't wait for its timeout.
- **A failed Bash command is still named when a later Edit finds the file changed.** The hint was recorded only for commands that succeeded, so one that changed a file and then exited non-zero left it out or named an older command. The Edit was refused either way.
- **`run_summary.usage` counts sub-agents.** Their tokens were left out, though the docs said otherwise, because they are stored in sessions of their own. `usage_by_agent` now lists each agent by name. Token figures rise for runs that delegate. Sub-agents from before this change stay uncounted on a resumed session.
- **A failed Bash or Cargo command counts as a failed tool call.** A non-zero exit or a timeout was recorded as a success, with the failure only in the text.
- **A sub-agent's start is reported once.** Every sub-agent dispatch announced itself twice, in the TUI as well.
- **Read always returns the file.** A second full read of an unchanged file returned a note saying the content was already in the conversation. That was false for a sub-agent whose parent or sibling read it first, and after compaction removed the first read. The note is gone.
- **Editing a file keeps its permissions.** Edit and Write replaced the file with a new one that had default permissions, so a `0755` script stopped running and a `0600` file could become readable. Setuid and setgid bits are dropped on a rewrite.
- **A failed Anthropic stream no longer counts as a finished reply.** An `error` event sent partway through a reply, such as `overloaded_error`, was ignored, so the partial answer was saved as complete and its tool calls ran. A stream that ends without `message_stop` is treated the same way. The turn now ends with a warning and the partial reply is discarded.
- **Streamed text keeps its Unicode.** A read that ended inside a multi-byte character turned it into replacement characters, on every provider and in tool arguments too.
- **Anthropic output tokens and stop reason survive a short usage block.** The final `message_delta` was dropped whole when it reported output tokens alone, as the API docs show.
- **The model gets your prompt as you typed it.** Every prompt was split on whitespace and rejoined with single spaces, which put multi-line code, diffs and Markdown on one line. This applied to the TUI and to headless runs. An `@file` or image reference is still removed, with the spaces before it.
- **Non-ASCII text no longer crashes Koda.** A release build aborts on a panic, and several places cut strings at a byte offset that could land inside a character: an ambiguous Edit whose target starts with an accented, CJK or emoji character, the cap on stored Bash and Cargo output, `RecallContext`, web search snippets, the memory approval preview, the interrupted-prompt preview, the model name in the status bar, and the git context in the system prompt.
- **An interrupted headless run reports how it ended.** On SIGINT during a model call, the run now still writes its turn end and summary.
- **The prompt names the real trust modes.** It still described two approval modes, "auto" and "confirm", instead of plan, safe and auto.
- **A headless run no longer loses its last log lines.** It exited without flushing the log writer, so the `turn end` line could go missing, most often on a busy machine.
- **Grep searches by regex, as its description always said.** Every pattern was escaped first, so `foo|bar` looked for those literal characters and reported no matches: in eval runs, 93% of Haiku's regex searches and 99% of Ornith's came back empty. A pattern that isn't valid regex, like `fn (`, is searched as literal text, and the result says so.
- **The Read tool no longer says to re-read after an edit,** which contradicted the system prompt.
- **The provider's token count drives compaction when it reports one.** Koda's estimate runs low, so a run could pass its window while the meter read about 70%. The estimate is now raised by what the last count showed it missed, and never lowered. With no count, after a compaction or on a cut-off reply, the estimate decides. The `model call` line gained `context_tokens`, and the context meter now counts Anthropic's cached tokens.
- **The user's own messages survive compaction word for word.** They are stored beside the summary, up to 4,000 characters, newest first, so a poor summary can't lose or rewrite the task.
- **Compaction skips a history too small to help.** On a window the system prompt and tools nearly fill, it would free nothing and fire again on the next call.
- **The context estimate counts tool definitions.** They travel with every request but were left out, so a run could pass its window while the meter said about 70%, and a local server with a hard limit could reject the request. Compaction now fires earlier on small windows.
- **Usage totals include compaction calls.** They were logged but missing from `run_summary` and session usage. In one run they were a fifth of the tokens and most of the time.
- **The log says how much the summarizer clips.** The `compaction` line gained `clipped_chars`, because `truncated=false` could sit beside 35,000 clipped characters.
- **A second compaction keeps the user's request.** A summary is stored after the rows it kept, so the next compaction took those rows and left the summary out. Its reply had no request to work from, and the session held two summaries that disagreed. Compaction now reads the last summary first and replaces it, and that summary is never clipped or dropped to fit.
- **A compaction summary can't quietly change the task.** One summary told the model to keep investigating without changing code, on a "find and fix" request. The summary prompt now forbids adding instructions the user did not give.
- **OpenAI-compatible streams keep their stop reason.** A usage chunk sent after the finish chunk, as `include_usage` does, cleared it. The log's `stop_reason` was blank, and a reply cut off at the token cap or a failed stop went unnoticed.
- **A model that keeps hitting its token cap ends the turn.** Koda asked again after each cut-off reply with no limit, and headless runs never stopped. The turn now ends after three in a row, with `max_tokens` as the run's limit.
- **Anthropic's non-streaming replies report their stop reason.** It was never read, so an empty reply at the token cap skipped compaction's retry and the log's `stop_reason` was blank.
- **The compaction summary is found wherever the model puts it.** The analysis block was removed first, which also removed a summary nested inside it, or stopped at a tag the analysis only quoted, so a full reply counted as no summary. The real `<summary>` block is now told from one the model only quotes, and a finished reply with none is kept as it is (#1454).
- **Compaction no longer splits a tool batch.** The cut was a row count, so it could land between a call and its results; those results were then dropped at load and reached neither the summary nor the tail. It also counted rows the model never sees, so it could archive the wrong ones. The tail now starts by row id, never on a tool result.
- **A finished compaction reply with no `<summary>` tag is kept.** Gemini sent 6,000 to 9,000 characters of analysis without the tag, and Koda threw all of it away for the bare marker. The analysis now becomes the summary. A reply cut off by the token cap still gets the retry (#1454).
- **Gemini keeps every tool result.** Call ids restarted at `gemini_tc_1` with each response, and history keeps one result per call id, so the model saw only its newest tool result and kept re-reading files. Ids are now unique. Sessions saved before this fix keep the repeated ids.
- **Gemini tool calls work on current models.** `gemini-flash-latest` rejected any request holding a tool result with a 400, because results used the old `function` role. They now go out as a single `user` turn with one `functionResponse` per call, named after the function instead of the call id (#1454).
- **A Gemini summary cut off by the token cap is retried.** Non-streaming Gemini replies reported no stop reason, so a reply that thinking cut off after a few characters was stored as the summary and the messages it replaced were gone. Any reply under 8 characters now counts as no summary, so the marker carries the user's task (#1454).
- **Gemini turns no longer fail on a missing thought signature.** The first function call of every model turn now always carries one, including a signature that arrived on an earlier part, the way Gemini CLI does it.
- **A Gemini reply that stops abnormally says so.** `MALFORMED_FUNCTION_CALL`, `SAFETY`, `RECITATION`, a blocked prompt and similar stops used to look like an empty reply. They now get one retry on any turn, then a warning naming the reason.
- **Gemini no longer defaults to an 8,192-token output cap.** Thinking counts against the cap, so a hard turn could spend all of it and return nothing. A cap is sent only when one is set.
- **A 503 or "high demand" reply is retried with backoff** instead of ending the turn, on every provider.

## [0.5.1] - 2026-10-31

### Known gaps

- Compaction on Gemini has not run on a real model (#1454), and the no-summary path has unit tests only (#1455).

### Security

- **The Gemini API key travels in the `x-goog-api-key` header, no longer in the URL.** Every Gemini request put the key in a `?key=` query parameter, on the belief that the API offered no header; Google's own REST examples use `x-goog-api-key`. A key in the URL ends up in request logs, proxies and traces, and CodeQL flagged it five times (`rust/cleartext-transmission`, alerts #26 to #30, first dismissed in April and reopened in August). URLs are now key-free and the header is attached by the provider's own `get`/`post` helpers; HTTPS is still enforced for `googleapis.com`.
- **WebFetch fetches `http://` URLs over HTTPS.** The initial URL and every redirect hop are upgraded in the one validation seam they all pass through. WebFetch already refused loopback and private hosts, so a plain-HTTP fetch had no case left except a public page sent in the clear; Claude Code's WebFetch upgrades the same way. A site that serves HTTP only now fails with a connection error. (CodeQL `rust/non-https-url`, alert #31.)
- **`zip` 9.0.0 → 9.1.3** (Dependabot alert 17, GHSA-m665-v7pm-7grj / CVE-2026-115905: a crafted archive with inconsistent headers can make an extractor overwrite arbitrary files; patched in 9.0.5). Koda uses `zip` only to write debug bundles and parses archives in tests alone, so nothing shipped was exploitable; the lockfile moves zip, its `typed-path` 0.12.3 → 0.13.0, and `nix` 0.31.2 → 0.31.3, which zip 9.0.5+ requires and which `cargo update -p zip` alone could not move past rmcp's `process-wrap` pin.

### Fixed

- **A compaction with no summary keeps the user's task.** When a summary failed or came back empty, the older messages were replaced by a bare marker, so the model could lose what it was asked to do. The marker now carries the user's messages and any earlier summary, newest first up to a size cap (#1452).
- **Headless `response` is the model's final answer, never the compaction hint.** The hint was stored as an assistant row, so a run whose last message had no text reported it as the response (#1444). Compaction no longer stores it; old hint rows are ignored on load. `response` is now the last text-only assistant message since the last user message, and empty when the model finished without one: a tool call's narration or an earlier turn's answer no longer stands in.
- **The compaction summary reaches every provider, ahead of the messages it precedes.** It was a mid-history `system` message: Anthropic dropped it, Gemini let it replace the system prompt, and OpenAI-compatible servers saw it after the preserved messages. It now goes out as a user message right after the system prompt, with the hint folded in, so sessions already compacted get the fix too.
- **The system prompt stays the same for the whole session, so the prompt cache survives edits.** Koda rebuilt the git diff stat into the system prompt on every request, so an edit changed the start of the prompt and invalidated the cache for the conversation behind it. Git context is now a labelled snapshot taken once per session; the model runs git when it needs the current state.
- **Anthropic replies with a thinking block no longer fail non-streaming calls.** The summary request behind compaction parses a whole reply, and an unknown block type failed it, so on models that think (seen on Haiku 5.5) compaction never succeeded and older messages, including the user's task, were dropped without a summary. Blocks Koda doesn't read are now skipped.
- **A partly finished batch of tool calls no longer leaves an orphaned result in the history.** Pruning dropped the assistant message but kept the results of its finished calls, so the history could carry a tool result with no matching call. Pruning now repeats until the history is consistent.
- **Reading a FIFO, socket or device fails at once instead of hanging.** Opening a FIFO with no writer blocked the tool forever; these paths now return a "not a regular file" error.
- **A sub-agent's grace-turn reminder reaches every provider and leaves its system prompt alone.** The reminder was a trailing `system` message: Anthropic never saw it and Gemini used it in place of the sub-agent's system prompt. It is now a `user` message.

## [0.5.0] - 2026-10-29

### Security

- **A Bash command is read-only only when Koda can prove it, so a second command can no longer hide behind a read-only first one.** The classifier judged each segment by its first word but split segments only on `|`, `;`, `&&` and `||`, so `ls\nrm -rf /`, `ls & rm -rf /` and `ls\ngit push --force` were ReadOnly and ran without approval in every trust mode. Three related holes: a redirect ended the check early, so `echo hi > f; rm -rf /` was a mere mutation that Auto approves; `ls &> out.txt` was read-only; and an escaped quote (`echo it\'s; echo $(rm -rf /)`) hid a command substitution.
  - **ReadOnly now fails closed**, following the rule Codex uses (no new dependency): the whole command must be plain words and quoted strings joined only by `&&`, `||`, `;` and `|`, and every segment must be on the read-only allowlist. Anything else needs approval as at least LocalMutation. One deliberate departure from Codex, which rejects every redirect: `2>&1` and output to exactly `/dev/null` (`>`, `1>`, `2>`, `&>` and their `>>` forms, with or without a space) are allowed, because they write no file. Every other redirect still needs approval: another target (`2> err.log`, `>/dev/null.txt`, a quoted `"/dev/null"`), other fd duplications (`>&2`), other fds (`3>`), `>|`, and input redirects. An allowed redirect never makes a command safer than its words: `rm -rf / 2>/dev/null` is still Destructive.
  - **Commands that were auto-approved and now ask in Safe mode:** stdin redirects and herestrings (`wc -l < file`, `grep foo <<< 'x'`); heredocs (`cat <<EOF`); subshells and groups (`(ls -la)`, `{ ls; }`); `${VAR}`; backslash-newline continuations; read-only commands on several lines or with a trailing `&`; and `>&2`. Auto mode still approves all of these. `ls > /dev/null` (with a space) used to be Destructive, since the device-write check matched it, and is now ReadOnly.
  - **Destructive detection splits on newlines and a single `&` too**, checks heredoc bodies, and reads quotes, backslash escapes (including in `$'...'`) and `#` comments the way the shell does, through one lexer shared by the splitter and the quote stripper. So all the examples above are Destructive and ask even in Auto mode.

### Added

- **`--max-context-tokens <N>` / `KODA_MAX_CONTEXT_TOKENS` pin the context window without an agent config file.** Against a server none of Koda's probes answer (Recursive's `rec` engine, other OpenAI-compatible servers), Koda fell back to the model table and assumed 128,000 for Flint while `rec` had loaded 262,144, and the only override was `max_context_tokens` in an agent JSON, which the eval harness can't set. Precedence: flag, env var, agent JSON, then the server's answer, then the table. The pin applies before the probe result is used, so the pre-flight percentage, the auto-compact threshold and the TUI footer all follow it, it survives `/model` switches, and startup logs `Context window from override: N tokens for <model>`. A value that is zero or not a whole number is an error at startup, as Claude Code does for an out-of-range `CLAUDE_CODE_AUTO_COMPACT_WINDOW`, rather than a silent fall-back. Codex's `model_context_window` is the same override as a config key. One behavior change: an agent JSON's `max_context_tokens` is now also kept when the server reports a window; before, the server's answer replaced it.

### Changed

- **`Bash` now shows the model the head and the tail of long output, not just the last 20 lines.** The summary used to be all of stderr (capped at 50 lines) plus the last 20 lines of stdout, labelled `stdout (last 20 of N)`, with the rest reachable only through `RecallContext`. Measured in the eval harness (2026-10-28), that cap hit constantly: 22 of Sonnet's 46 Bash calls and 205 of Flint's 394. Sonnet read the label and switched to ranged `Read`; small local models ran `sed -n '260,318p'`, got lines 299-318 back, concluded the tool "seems to cache" and looped. The summary now follows Codex (`format_exec_output_for_model`): stderr then stdout share a 10,000-token budget (4 bytes per token, Codex's `DEFAULT_MAX_OUTPUT_TOKENS`), so ordinary output arrives whole. Past the budget each stream keeps whole lines from its start and its end around a marker naming the omitted range (`…1700 lines truncated (lines 151-1850 of 2000, ~30000 tokens)…`), under a `Warning: truncated output (original token count: N)` / `Total output lines: N` header. A stream that is only short is never starved by a long one (each may use up to half the budget, and what one leaves goes to the other); a single line too long for its half is clipped on character boundaries. The `Exit code:` line, stderr-first ordering and the full output stored for `RecallContext` are unchanged. The Bash tool description now tells the model about the budget and the marker, and to narrow the command (`grep`, `sed -n 'A,Bp'`) to see omitted lines. stderr is no longer cut to its last 50 lines. When the line-collection cap (`OutputCaps::shell_output_lines`) stops capture, the summary now says how many further lines were not kept; before, `seq 1 100000` read as a 256-line command. (Capture still keeps the first lines, not the true tail; that is a separate gap.)
- **Dependencies:** sqlx 0.8.6 → 0.9.0, parking_lot 0.12.5 → 0.13.0, serial_test 3.5.0 → 4.0.1, base64 0.22.1 → 0.23.1, the rust-minor-patch group, and the `Swatinem/rust-cache` action in CI (Dependabot, #1423 to #1428).

### Fixed

- **Koda's own `Edit` no longer makes the next `Edit` of the same file fail as stale.** After a successful `Edit`, the next one on the same file was rejected with "has been modified on disk since you last read it (last written by Edit …)": in the 2026-10-28 eval screen (Claude Haiku 5.5, `bash-classifier-escapes`) the model hit it 13 times in one run, and only a full `Read` cleared it before the cycle repeated. `validate_edit` compared the file's mtime with the full-read cache entry and `edit_file` compared its SHA-256, and only `Read` wrote that entry, so Koda's own `Edit` and `Write` left a stale mtime and hash behind. Now a successful `Write` or `Edit` records the file's size, mtime and content hash, and whenever that hash exists both checks decide by content: matching the last full `Read` or Koda's last write counts as seen, touches and identical rewrites pass, and the hint names whichever of the last `Edit` and the last `Bash` call ran later, so `Edit` followed by `cargo fmt` blames Bash. A ranged `Read` still does not clear the check (Claude Code rejects partial views the same way). Verified on the fixed build: 16 Edits in one run with 0 rejections.

- **A compaction summary cut off by the output cap is retried, not stored, and the first cap is 32,768.** Verifying the fix below on Flint (2026-10-29, four tasks in LM Studio at a 65,536 window) showed two gaps. Flint reasons 5K–16K tokens before writing a summary: three of eleven summary calls hit the 16,384 cap, two of them with no text (recovered by the retry at 32,768, which then needed 9,114 and 6,293 tokens), each miss costing about three minutes of generation. The third ended on `length` with 1,644 characters of an unclosed `<analysis>` block and no `<summary>`, and Koda stored that preamble as the conversation summary, because the retry fired only on empty content and `strip_analysis_block` keeps text when `</analysis>` is missing. Now a reply that ends on `max_tokens`, or that never reaches a `<summary>` block, counts as cut off whatever its content and gets the one retry at double the cap; after the retry, an unclosed `<analysis>` is never stored (the "(no summary available)" marker is), a `<summary>` cut off part-way keeps its text with a warning, and plain text without tags is accepted as before. The first cap is 32,768 where the window has the room (Flint's card asks for a 32K output budget on hard problems), bounded by what the window has left after the prompt as before. The Claude API's compaction guidance is the model for the retry: a `max_tokens` stop means the summary was cut off, resend with a larger cap.
- **Compaction works on reasoning models, and an empty summary no longer leaves the context over the window.** On Flint, compaction failed with "LLM returned an empty summary", and after three failures the circuit breaker skipped it, so Koda kept sending at 100-261% of the window while LM Studio silently trimmed the prompt. In the 2026-10-28/29 screens, 19 of 21 compactions failed, and several runs sat in that state until the 20-minute limit. The cause: the summary call capped `max_tokens` at 4096, and a reasoning model spends that cap on thinking first. Every failed reply had `finish_reason: "length"`, empty `content` and 4,087 tokens of `reasoning_content`. (The comment claiming the call "disables thinking" was wrong; nothing on the OpenAI-compatible path does.) The call now keeps the session's own reasoning settings, as Claude Code and Codex do, and sizes `max_tokens` from what the window has left after the prompt, up to 16,384, with that much reserved when deciding how much history to summarize. A reply cut off with no text gets one retry with up to twice the cap. If the summary is still empty, the compacted messages are replaced by a `(no summary available)` marker (Codex's fallback) with a warning, so the history shrinks regardless. And before any send, if the estimate is at or past the window (breaker tripped, compaction failed, or history too large to summarize), pre-flight drops the oldest messages for the same marker, up to three rounds, instead of sending as it was. Non-streaming OpenAI-compatible replies now report `finish_reason: "length"` as `max_tokens`, as streamed ones already did. Anthropic gets the larger cap but is otherwise unchanged: its non-streaming call never enables thinking, and it reports no stop reason, so it never retries.
- **Sandboxed commands on macOS can write to the per-user temp directory, so native build scripts work.** The seatbelt profile allowed writes under `/tmp` and `/private/tmp` only, but macOS's `TMPDIR` is `/var/folders/…/T/`, where clang, `mktemp` and most build tools put their scratch files. In the eval harness (2026-10-28, Claude Haiku 5.5 on `bash-classifier-escapes`) the `Cargo` tool failed `cargo test -p koda-core bash_safety` in `aws-lc-sys`'s build script with `clang: error: unable to make temporary file: Operation not permitted`, so no test binary ran. The profile now also allows writes to the canonical `$TMPDIR`, the same as Codex's writable roots (workspace, `/tmp`, `$TMPDIR`). It is skipped when `TMPDIR` is unset, relative, missing, or `$HOME` or one of its ancestors, and it comes before the credential and protected-subdir denies, so those still win. Not fixed, and not fixable in the profile: `ps` (and `top`, `sudo`) fail inside the sandbox as `deny file-write* /bin/ps`, because the macOS kernel refuses to exec any setuid binary under `sandbox-exec`, even with `(allow default)`. Use `pgrep` instead.
- **LM Studio's context window is read from the loaded model, not the model's maximum.** `GET /api/v0/models` lists every downloaded model (LM Studio loads on demand), and the loaded entry carries `loaded_context_length`, the size it was loaded with; Koda took the first entry's `max_context_length` instead, which is only what the model could take. In the 2026-10-28 eval screens that was 262,144 for a Flint loaded at 65,536, so Koda never compacted, and three of Flint's ten runs ended on LM Studio's bare `500 Internal Server Error` page once Koda's own count passed 64K. The probe now picks the entry whose `id` is the requested model (else the loaded one) and prefers `loaded_context_length`; with nothing loaded and no match it falls through to the other probes. That bare 500 stays a server error rather than an overflow: it carries nothing about size and LM Studio returns the same page for other failures (Qwen3.8 got it at 18K), so compacting on it would lose history for nothing.
- **Koda now shows, and sends back, the reasoning of models that return it as `reasoning`.** Recursive's `rec` engine (and vllm-mlx) put a model's reasoning in `reasoning`; llama-server, LM Studio and DeepSeek use `reasoning_content`. Koda read only `reasoning_content`, so against `rec` it showed no thinking, and Flint, which expects its earlier reasoning back in the history, looped until the loop guard stopped 6 of 10 eval runs (0 to 2 of 10 on LM Studio). Koda now reads either key, on streamed and non-streamed replies, and attaches each assistant turn's reasoning to the next request under the key the server itself used (`reasoning_content` until it has seen otherwise). One key, not both, since a strict server may reject an unknown message field. Anthropic and Gemini are unchanged.
- **A turn's context warning and pre-flight compaction no longer read another turn's numbers.** `assemble_context` published the turn's usage to two process-wide atomics and then read the percentage back from them, so a second turn running in the same process (parallel tests, in practice) could overwrite them in between and make the first turn compact on, or warn about, a context that was not its own. It surfaced as a flaky `test_overflow_with_stated_limit_adopts_it_and_retries` on CI ("Context at 531% — compacting before sending..." at 89 of 100,000 tokens). The percentage now comes from the turn's own estimate and window; the atomics stay as the publisher for the TUI status bar.
- **A Bash command with non-ASCII text no longer crashes Koda.** The command splitter behind the Bash safety classifier and the path lint (`split_command_segments`) used character positions as byte offsets, so text such as `echo 你好 | grep 好` panicked with "byte index is not a char boundary" as soon as a multibyte character came before a `|`, `;`, `&&` or `||`. `strip_env_vars` had the same mix in finding the end of `FOO=value`. Both now track byte offsets, and new tests check that commands with CJK, accented and emoji text, quoted and unquoted, split, classify and lint exactly like their ASCII equivalents.
- **A repeated tool call with non-ASCII arguments no longer crashes Koda.** The loop detector's fingerprint cut the arguments at byte 200, so a multibyte character across that point (a box-drawing `─` in a long Bash command, say) panicked with "byte index is not a char boundary". It now cuts back to the nearest char boundary. Found by the local-model eval baseline.

## [0.4.0] - 2026-10-27

**The October 2026 catch-up release.** The first since v0.3.2 (2026-05-06); development paused in May, and this covers everything merged since, including a breaking change to sub-agent dispatch that had been waiting on `main`.

- **Breaking:** `InvokeAgent` / `SpawnAgent` are now synchronous tool delegations; the background-task tools (`WaitTask`, `ListBackgroundTasks`, `CancelTask`) and the peer-messaging tools (`SendMessage`, `WaitForMail`) are gone, with the mailbox and `AgentPath` behind them; and `InvokeAgent` lost its `background` parameter. The removal also breaks `koda-core`'s public API (see Removed). See "Changed (BREAKING for sub-agent dispatch shape)" below.
- **Building from source needs Rust 1.99.1.** The MSRV was 1.88 and now equals the pinned toolchain.
- **Models:** Anthropic defaults to `claude-sonnet-5-5`; `claude-haiku` / `claude-sonnet` / `claude-opus` follow the Models API at runtime, and a model picked by alias stays on that alias across restarts. The default models of OpenAI, xAI and OpenRouter moved too.
- **Local models:** llama.cpp is supported, with its context window read from `/props`, a `llama-cpp` provider name and endpoints that persist.
- **New:** a `Cargo` tool with parsed compiler and test output, and headless `--output-format stream-json` with run metrics.
- **Security:** `rmcp` 1.7 → 3.8 clears four advisories against the MCP SDK (custom headers leaked to cross-origin redirects, among them), and `cargo audit` is clean again after 16 vulnerabilities and 8 denied warnings were resolved.
- **Fixes:** five composer fixes ported from upstream Codex (Vim motions, tabs, halfwidth kana, exact-width lines), a composer panic with no terminal size, compaction failing with "database is locked", headless runs reporting success after an early stop, and the TUI ignoring `--provider` / `--model` / `--base-url`.
- **Project process:** development docs moved from GitHub issues to the maintainer's notes (#1403), CI is green again on a pinned toolchain, and the repo no longer contains Python or the weekly vendor-sync reminder.

### Added

- **llama.cpp: context window from `/props`, a `llama-cpp` provider name, and URLs that stick.** Prompted by issue #1391. Koda already worked with any OpenAI-compatible server through `--base-url`; three rough edges are gone and the route is documented (`docs/src/providers.md`).
  - `model_capabilities` now probes llama-server's `GET /props` (server root, `/v1` stripped) and reads `default_generation_settings.n_ctx`, after LM Studio and before Ollama; a 404 or a body without `n_ctx` falls through. Before, a llama-server fell to the lookup table's "auto-detect" 4K and warned about compaction on every turn.
  - New provider `llama-cpp` (`llamacpp` and `llama.cpp` also accepted): `http://localhost:8080/v1`, model `auto-detect`, no key. A `localhost:8080` / `127.0.0.1:8080` URL is classified as it; other local ports stay LM Studio. It is in the `/provider` picker and, being keyless, not in `/key`.
  - **Koda says when the context window is a guess, and learns the real one from a rejected request.** When a keyless (self-hosted) provider reports no window, the TUI startup banner, `/provider`, `/model` and headless stderr print one line naming the URL and the assumed size (`KodaConfig::assumed_context_notice`; `query_and_apply_capabilities` now returns a `ContextSource`). When a request is rejected for overflow and the error states the limit (llama.cpp's `n_ctx`, OpenAI and vLLM's "maximum context length is N"; new `inference_helpers::context_limit_from_error`), Koda uses that limit for compaction and the rest of the turn, says so in the overflow warning, and emits `EngineEvent::ContextWindowChanged`, which the TUI adopts for the session (not saved, since the server can restart with another size). If the system prompt and tools alone exceed the stated limit, Koda skips the useless compaction and ends the turn telling the user to restart the server with a larger context. `is_context_overflow_error` now recognizes llama.cpp's `exceed_context_size_error`, which it missed before. Checked against a real llama-server: at `-c 4096` the turn ends with the restart notice; at `-c 12288` behind a proxy that hid the probes, Koda announced its 32,000-token guess at startup and adopted 12,288 from the 400.
  - `/provider <url>` sets the endpoint directly, re-detects the provider type from the URL and saves the choice. A `--base-url` / `KODA_BASE_URL` given to the TUI is saved too, once the server has answered, so a URL given once sticks; a flag still beats the saved row on the next start, and headless runs stay stateless.

- **`Cargo` tool: `cargo check`, `clippy`, `test` and `build` with the output already parsed.** Running cargo through `Bash` hands the model rustc's rendered text, duplicated once per target, and leaves it to find the failing test in libtest's output. The new tool takes `subcommand` (one of `check`, `clippy`, `test`, `build`) plus optional `package` (`-p`) and, for `test`, `test_filter`, runs from the project root through the same sandbox builder as `Bash` (kernel sandbox, env scrubbing, proxy env, `CARGO_TERM_COLOR=never`, killed if the turn is cancelled) with `--message-format=json`, and returns a one-line headline (status, counts, exit code, elapsed time) followed by one line per diagnostic: ``error[E0382] src/lib.rs:5:5 borrow of moved value: `s` (value borrowed here after move)``. Duplicates across a crate's lib and test targets are merged, errors come before warnings, and the summary stops at 30 errors and 10 warnings with an "N more omitted" line. For `test` the compile diagnostics are followed by each test binary's counts and its failing tests with the panic's location and message, parsed from libtest's text and paired with cargo's `Running …` lines on stderr. The uncapped report plus the raw libtest text and stderr is stored as the call's full output for `RecallContext`. Classified `LocalMutation` for every subcommand, since build scripts, proc macros and tests execute code, which is also what the Bash classifier says about `cargo build`. The guidance on when to run it (after editing Rust code, before declaring the work done) is in the tool description, not the system prompt, and nothing runs automatically after an edit. Unit tests parse real rustc 1.99.1 captures in `koda-core/tests/fixtures/cargo/`, and one test drives a real `cargo test` on a throwaway crate through the sandbox. `tool_normalize`, the catalog spot-check, the tool-wiring and guarantee-matrix tests, the ACP tool kind, the TUI header and dot colour, and `docs/src/tools.md` all gained the new tool.

- **Headless `--output-format stream-json`, plus run metrics in `json`.** The module docs in `headless.rs` always advertised `stream-json`, but clap only accepted `text` and `json`.
  - `stream-json` writes newline-delimited JSON to stdout: one line per `EngineEvent` as it happens (the existing serde shape, e.g. `{"type":"tool_call_start",...}`), then a final `{"type":"run_summary",...}` line. Nothing else goes to stdout.
  - `json` now prints that same summary object. The four legacy keys (`success`, `response`, `session_id`, `model`) keep their meaning. New keys: `type`, `error`, `provider`, `turn_end`, `elapsed_ms`, `usage`, `usage_by_agent`, `tool_calls` and `sub_agent_tool_calls`.
  - Token usage is summed from the session's stored messages rather than the `Footer` event. It therefore includes sub-agent calls and stays correct when the turn errors or is cancelled; the footer only fires on a clean finish.
  - `--output-format` is now a typed clap `ValueEnum`.
  - This is the machine interface the planned eval harness reads. Approval behavior is unchanged in every format (non-destructive approved, destructive auto-rejected, AskUser answered empty, loop cap continued); a new unit test pins that.

### Changed

- **The per-file coverage check is bash + `jq`; the repo has no Python left.** `scripts/check_per_file_coverage.py` (#1309, the #1265 item 8c gate on nine security-boundary files) is replaced by `scripts/check_per_file_coverage.sh`, for the same reason `check_tokio_test_flavor.sh` was ported in #1328. Same threshold table, same rule (best line coverage across the given `cargo llvm-cov --json` reports, suffix-matched), same table output, same `--allow-absent` flag and the same exit codes: 0 all at or above, 1 any file below, 2 a malformed report or an unexplained missing file. `cargo-llvm-cov` can only gate a whole report (`--fail-under-lines`), which is why the check is a script at all. `jq` is preinstalled on the GitHub-hosted Ubuntu and macOS runners. Checked side by side with the Python script on synthetic reports covering each exit path, and against real `koda-core` and `koda-sandbox` reports generated as CI does. The `__pycache__` / `*.pyc` lines leave `.gitignore`. Once this merges, GitHub's CodeQL default setup has no Python to scan.

- **A model chosen by alias stays on that alias: startup picks up a newer release.** The last-used row (`setting:last_provider`) saved only the id an alias resolved to, so a `claude-haiku` chosen when it meant Haiku 4.5 started every later session on `claude-haiku-4-5-20251001`, after the alias had moved to 5.5. `/model <alias>` and the `/model` picker now save the alias next to the id (a new optional `alias` field; rows saved before it have none and behave as before). At startup, when that saved model is about to be restored, Koda resolves the alias again: a Claude alias makes the once-per-run Models API lookup (capped at 5 s, only with an Anthropic key) and takes the line's newest id; a Gemini alias resolves from the table. If the lookup fails or there is no key, the saved id stands rather than the pinned fallback, which may be older. `local`, literal ids and `/provider` choices save no alias and are restored exactly as saved. `--model` still beats the saved row and skips the lookup. The row changes only through `/model`, `/provider` and a `--base-url` given to the TUI; that startup save keeps the alias of a restored model. API: `save_last_provider` takes an `alias: Option<&str>`, `LastProvider` gains `alias`, and `model_alias` gains `resolve_saved()` and `follows_models_api()`. Checked against the live API on a copied config: a row holding `claude-haiku-4-5-20251001` with alias `claude-haiku` started on `claude-haiku-5-5`.

- **`claude-haiku` / `claude-sonnet` / `claude-opus` follow the Anthropic Models API at runtime.** The API has no floating family alias (every id from the 4.6 generation on is a pinned snapshot), so Koda now asks `GET /v1/models` and takes, for each `line` of `haiku` / `sonnet` / `opus`, the entry with the newest `created_at` (ties keep the API's newest-first order; `retired` entries and `line: null` are skipped, and `fable` / `mythos` have no alias). The lookup runs once per process, capped at 5 s, the first time the TUI shows or resolves an alias (`/model` picker, `/model <alias>`), and only when `ANTHROPIC_API_KEY` is set; its outcome, success or failure, is kept for the run, so a dead network costs one short stall rather than one per `/model`. The pinned ids in `model_alias.rs` stay as the offline table: no key, no network, a timeout or an API error leaves them in force, with one warning. Headless mode is unchanged; it never resolves aliases. (Startup now does for a saved alias; see the entry above.) API surface: `model_alias::all()` returns `Vec<ResolvedAlias>` (so the picker shows the live id), `ResolvedAlias::model_id` is a `String`, `ModelAlias` carries the `line` an alias follows, and `model_alias::pinned()` is the static table; new `ensure_live_claude_ids()`, `resolve_with()`, `all_with()`, `LiveClaudeIds`, `ClaudeLine` and `AnthropicProvider::latest_claude_ids()`. The `anthropic-version` header stays `2023-06-01` everywhere: the Models endpoints document `line`, `max_input_tokens` and `max_tokens` with no version note, and the `2026-10-21` migration guide's breaking changes cover only the Messages API (with token counting and Message Batches) and Admin API and Claude Enterprise Analytics API responses, checked 2026-10-27 on platform.claude.com. The field set was not confirmed against the wire (no Anthropic key on the development machine), and every field is optional in the parser, so an unexpected shape falls back rather than fails. Bumping the header for chat requests would be a separate migration, since `2026-10-21` rejects `temperature` / `top_p` / `top_k`. Tests mock both Models endpoints with a loopback `axum` server; none uses a live key.

- **Model defaults follow the latest family: Anthropic now defaults to `claude-sonnet-5-5`, and the `claude-haiku` / `claude-sonnet` / `claude-opus` aliases resolve to `claude-haiku-5-5` / `claude-sonnet-5-5` / `claude-opus-5-5`** (DESIGN.md P1 "latest dependencies, one environment", extended to model families on 2026-10-27; a Koda session was still running Haiku 4.5 as `claude-haiku`). Ids and windows were checked on 2026-10-27 against the Anthropic models overview and context-windows docs on platform.claude.com: every 5.x model, Opus 4.6/4.7/4.8 and Sonnet 4.6 have a 1M-token window by default with no beta header, so `model_context.rs` now returns 1M for them (it said 200K for the 4.6 pair) and no longer logs "Unknown Claude model" for the 5.5 family; Opus 4.5, Haiku 4.5, Sonnet 4.5/4 and Claude 3.x keep 200K, and an unseen Claude family still gets the conservative 200K. The virtual `-1m` suffix still adds the `context-1m-2025-08-07` beta only for Sonnet 4.5 and the dated Sonnet 4 snapshots; on a natively-1M model it is accepted and ignored, and `/model` no longer lists `-1m` variants of those (new `model_context::has_native_1m_context`). Other stale catalog defaults that could be verified from their vendors' docs moved too: OpenAI `gpt-4o` → `gpt-6-astra` (the docs no longer list `gpt-4o` as a chat model; the GPT-6 family's 1,050,000-token window joins the table), xAI `grok-3` → `grok-4.7` (500K; grok-4.3/4.20 1M), OpenRouter `anthropic/claude-3.5-sonnet` (retired, gone from OpenRouter's public model list) → `anthropic/claude-sonnet-5.5`. Gemini stays on the floating `gemini-flash-latest`. Groq, DeepSeek, Mistral, MiniMax, Together and Fireworks defaults were not checked.

- **MSRV is now the pinned toolchain: `rust-version` 1.88 → 1.99.1.** Koda supports one environment, its author's, so it no longer keeps a lower floor for other consumers. `rust-version` moves with `rust-toolchain.toml` from now on. `DESIGN.md`'s principles are updated for the October 2026 goals at the same time: the Vision names the three goals (a coding agent shaped for one person, a measured platform for agentic-framework experiments, a Rust development platform where agents do much of the work); P1 gains "decide on data" (an idea is a branch, measured by the eval harness), "behavior is code; endpoints are data", and "latest dependencies, one environment"; P2 says three trust modes, makes the readability test cover agents as readers, and adds the bar for code copied from peers; P3 separates evidence for the model from decisions made for it, adapts to servers rather than models, and replaces the email/calendar bets with the current ones; the conflict rule sends P2-vs-P3 conflicts to the harness.

### Removed

- **`SendMessage`, `WaitForMail` and the mailbox behind them.** Sub-agents have been synchronous since #1366: no sub-agent sends completion mail (the only sender, `run_bg_agent`, is unreachable) and `SendMessage` could address only `/root`, i.e. the model itself, so the two tools could do nothing but deliver a note to oneself, and `WaitForMail` after a sub-agent call blocked until its timeout (their descriptions had also kept promising background agents, which is how that happened in practice; `SpawnAgent` stays and its description is fixed, see Fixed). The model's built-in tool list goes from 23 to 21 tools.
  - **Engine (`koda-core`, a public API break):** removed the `agent::{mailbox, mailbox_registry, mail_message, inter_agent, path}` modules and their re-exports (`Mailbox`, `MailboxReceiver`, `MailboxRegistry`, `RegisterOutcome`, `InterAgentCommunication`, `AgentPath`, `mail_to_user_message`); the `KodaSession` fields `mailbox`, `mailbox_rx`, `idle_pending_input`, `mailbox_registry` and `agent_path` and its methods `mailbox()`, `enqueue_for_next_turn()` and `drain_mail_to_db()` (a turn no longer drains a mailbox before inference); `ToolRegistry::{set_mailbox_registry, mailbox_registry, set_bg_agents, bg_agents}`; the `ToolExecCtx` fields `mailbox_registry`, `bg_agents` and `caller_agent_path`; and the `caller_agent_path` / `agent_path` parameters and fields of `ToolRegistry::execute`, `ToolExecCtx::for_test`, `TurnContext` and `InferenceContext`. The per-sub-agent mailbox registration and per-iteration drain in `execute_sub_agent`, `notify_parent_mailbox`, and `run_bg_agent`'s mailbox parameters are gone with them.
  - **CLI:** removed the `wait_task_format` module, whose renderers (for `WaitForMail` and the already-retired `WaitTask` / `ListBackgroundTasks`) nothing else used. A resumed session that contains such a tool result now shows it as ordinary tool output.
  - **Not removed:** the background-agent registries and the TUI overlay, `/agents` and `/cancel`, and the unreachable `!inline_only` background branch of `execute_sub_agent`. They are the remaining async-era code and are left for a separate change.
  - `NOTICE` no longer lists `agent/path.rs`, `agent/inter_agent.rs` and `agent/mailbox.rs`, which were copies of Codex files; the composer copies stay. About 6,400 lines are deleted (an estimated 2,900 of them tests of the removed code, which is why the suite goes from 2,885 to 2,770 tests).

- **The weekly vendor-sync reminder (`vendor-sync-reminder.yml`) is gone.** It filed an issue whenever the six composer files ported from Codex drifted from upstream. Those files are owned copies now, with no upstream tracking (decided 2026-10-27), so the reminder only produced noise; its last issue, #1372, is closed. The map of ported files and their upstream paths moved into `NOTICE` for diffing on demand.

### Security

- **`rmcp` 1.7.0 → 3.8.0, clearing four GitHub advisories against the MCP SDK.** None is in the RustSec database, so `cargo audit` never reported them; Dependabot did. Koda skips the 2.x line (it stopped at 2.2.0, and Dependabot's grouped minor/patch updates keep a `rmcp = "3"` requirement current).
  - **GHSA-9g45-5xwm-f3wc** (custom headers leak to cross-origin redirects, fixed in 2.1.0) affected Koda's HTTP MCP client. On 1.7 a `307`/`308` to another origin was followed and the whole handshake completed there; reqwest stripped `Authorization`, but every request carried the configured custom headers (e.g. an `x-api-key`). Koda now builds its own reqwest client with an explicit policy: follow only same-origin `307`/`308`, at most 10 hops; any other redirect fails the connection. That also keeps a redirect from stepping around the SSRF check on the configured URL.
  - **GHSA-33f5-2c5q-wgwj** and **GHSA-c9xm-49cp-xcr9** (OAuth, fixed in 2.0.0) weren't reachable: Koda doesn't enable rmcp's `auth` feature.
  - **GHSA-9pj6-vhgr-3mwh** (server-transport DoS, fixed in 2.0.0) was only reachable in tests, which run an rmcp HTTP server.
  - Older MCP servers keep working. rmcp 3.x defaults to protocol 2026-07-28, which drops `initialize`, so Koda pins its `initialize` offer to 2025-11-25 (`ProtocolVersion::LATEST_WITH_INITIALIZE`, what 1.7 sent) and keeps the legacy handshake; servers answer with their own version.
  - API port only: `Content`/`RawContent` → `ContentBlock` in `manager.rs`, `ServerInfo` → `ServerConfig` and `with_stateful_mode` → `with_legacy_session_mode` in the HTTP transport test. Feature names are unchanged.
  - New `tests/mcp_compat_test.rs` (needs `test-support`): hand-rolled legacy servers, not rmcp, at 2025-03-26 and 2025-06-18 over session-ful HTTP and 2024-11-05 over stdio; cross-origin `302`/`307`/`308` redirects must reach nothing on the other origin; a same-origin `307` must still connect with credentials intact. Each test was checked to fail when its protection is removed. `McpClient::connect_http_without_ssrf_guard_for_test` (test-support only) lets these tests reach loopback servers through Koda's real HTTP path.

- **`cargo audit` is clean again: 16 vulnerabilities and 8 denied warnings resolved.** Advisories published since the last lockfile refresh turned the CI `Security Audit` job (`cargo audit --deny unsound --deny yanked`) red on every PR. The ones that matter most for koda are on the WebFetch / provider HTTP path: rustls 0.23.40 → 0.23.46 (RUSTSEC-2026-0285, -0346, -0348, -0349: cross-encryption-level handshake acceptance, secrets in `Debug`, pre-auth 1 GiB Brotli allocation, ServerHello key-exchange downgrade), rustls-webpki 0.103.13 → 0.103.16 and webpki-root-certs 1.0.7 → 1.0.11 (RUSTSEC-2026-0382, -0383: distrusted intermediates accepted), h2 0.4.13 → 0.4.20 (RUSTSEC-2026-0258) and quinn-proto 0.11.14 → 0.11.19 (RUSTSEC-2026-0185, -0338, -0339, -0340, -0342: remote panics and memory exhaustion). Also crossbeam-epoch 0.9.18 → 0.9.21 (RUSTSEC-2026-0204). All of those, plus the unsound anyhow 1.0.104, event-listener 5.4.2 and tokio 1.54.1, and the yanked chacha20 / clipboard-win / spin releases, are semver-compatible lockfile bumps. Three needed more: `zip` 8 → 9 in `koda-cli` (RUSTSEC-2026-0367, -0368, -0369, all extraction-side; `/debug-bundle` only writes zips, and the only API change hit was `ZipFile::name()` now returning `Result` in a test); `lru` 0.16 → 0.18.5 (RUSTSEC-2026-0253) via ratatui-core 0.1.0 → 0.1.2; and `scc` (RUSTSEC-2026-0205) is gone entirely because the `serial_test` dev-dependency 3.4 → 3.5 dropped it. No `audit.toml` ignores were added.

- **New RustSec advisories no longer block unrelated PRs; `main` is audited weekly instead.** The required `Security Audit` check in `ci.yml` now runs `cargo audit --deny unsound --deny yanked` on a PR only when its diff touches `Cargo.lock`, any `Cargo.toml`, or `.cargo/audit.toml`. Other PRs skip the audit steps, and the job still reports success. Dependency PRs stay gated because `auto-merge-dependabot.yml` merges Dependabot PRs as soon as required checks pass. The skip is inside the job, never a workflow-level `paths:` filter, which would leave a required check pending forever. Push to `main` still always audits. New `audit.yml` audits `main` every Monday (and on demand). On failure it opens a `security-audit` issue or comments on the open one, and it closes the issue once the audit passes again, mirroring `coverage.yml`'s `coverage-regression` handling. This is how the advisories fixed above went unnoticed from June to October: nothing audited `main` between PRs. `CLAUDE.md`'s CI section is corrected to match `ci.yml`'s six separate jobs and the seven checks the branch ruleset actually requires.

### Fixed

- **`SpawnAgent` no longer tells the model it starts a background agent.** After #1366 made sub-agents synchronous, dispatch rewrites `SpawnAgent` to `InvokeAgent` and blocks until the sub-agent finishes, but the tool's description still said it "returns IMMEDIATELY with a task_id… results are delivered to your mailbox — use `WaitForMail`". A model that believed it called `WaitForMail` after the sub-agent's answer was already in the tool result and blocked for the full 30-second default, every time. `SpawnAgent` now says it is a synchronous alias for `InvokeAgent` with the codex-style arguments (`task_name`, `message`), and a test pins that. `WaitForMail` and `SendMessage`, whose descriptions had the same fault, are removed instead (see Removed). `docs/src/tools.md` now documents `SpawnAgent` and `ListAgents`, which were registered but undocumented.

- **Docs and `--help` examples that didn't work are corrected for the release.** The README's `koda -p "…" -m opus` failed with "unexpected argument '-m'" (there is no `-m`; `--model` takes an exact model ID, and aliases are resolved only by `/model` in the TUI), and `--help` showed `KODA_MODEL=gemini-flash`, which is not a Gemini model ID (`gemini-flash-latest` is). The README says the build needs Rust 1.99.1. `docs/src/providers.md` lists the current default models (`claude-sonnet-5-5`, `gpt-6-astra`, `grok-4.7`, `anthropic/claude-sonnet-5.5`) and Claude aliases and explains the live lookup; `docs/src/tools.md` and `docs/src/commands.md` no longer document `WaitTask`, `ListBackgroundTasks` and `CancelTask`, which were removed from the tool surface.

- **Composer fixes ported from upstream Codex that Koda's copy (taken 2026-05-01/04) predated.** Each was confirmed with a test that failed on the old code. Vim: `e` and `de` from a word end now advance to the next word end, `C` changes to the line end, and `D`/`C` at a line end keep the newline (openai/codex#24380); `o` on the last line puts the cursor on the new blank line (openai/codex#25022). Tabs are wrapped and drawn as one column, so the cursor lines up after them (openai/codex#33239). Halfwidth katakana sound marks (`ﾞ` U+FF9E, `ﾟ` U+FF9F), which Unicode measures as width 0 but Ratatui draws in their own cell, now count as one column for wrapping, the cursor and the masked API-key view, and a kana never wraps apart from its mark (openai/codex#35962; new `composer::wrapping::display_width`). A line that exactly fills the composer width gets a continuation row so the cursor stays visible, runs of spaces wider than the area wrap instead of pushing the cursor past the edge, the cursor is clamped inside the area (and is `None` for an empty one), and no render path draws outside the textarea (openai/codex#37166). Found by diffing the six ported files against Codex `fab1a57545`; upstream's feature work since the port was not taken.

- **Compaction no longer fails with "database is locked" when events are being persisted.** `PersistingSink` writes `Info`/`Warn` events on fire-and-forget tasks, and `compact_session` opened a deferred transaction that read the active messages and then wrote. In WAL mode, a deferred transaction upgraded to a write after another connection has committed fails at once with `SQLITE_BUSY` (code 5, or 517 `BUSY_SNAPSHOT`), and the pool's 5 s `busy_timeout` does not apply to that upgrade. A single extra `Info` before the compaction in `try_overflow_recovery` was enough to make overflow recovery fail deterministically with "context overflow, compaction unsuccessful". `compact_session` now starts with `BEGIN IMMEDIATE`, so it waits for the write lock under the timeout and later writers queue behind it. The other write transactions (`copy_messages_into_session`, `delete_session`) write first and were not affected. The persisting sink stays as it was; serializing its writes would not have covered other writers such as parallel sub-agents. A regression test runs 40 concurrent event inserts against a compaction and fails 3 of 3 runs without the change.

- **Headless reports `success: false` when a turn stops early on a warning.** When the provider returned a server error, rejected an image attachment, or the connection dropped mid-stream, the inference loop printed a warning and returned `Ok`, so `--output-format json` / `stream-json` said `success: true` with an empty `response`. Those turns now end with `TurnEnd { reason: error }` carrying the warning text, and the run summary sets `success: false` with the message in `error` (and the process exits 1). The TUI is unchanged: `KodaSession::run_turn` still returns `Ok` and the warning is shown as before. A new `inference_loop_outcome` returns `TurnOutcome::Aborted` for these turns; `inference_loop` keeps its signature. The eval harness reads `success`, so these runs no longer count as passes.

- **The composer no longer panics when the terminal reports no size.** In a pseudo-terminal with zero columns the composer wrapped its text at width 0, where `textwrap` returns a static `""` rather than a slice of the input for each empty line. `wrap_ranges` computed every borrowed line's offset with `unsafe` pointer arithmetic, so typing a newline produced a negative offset that wrapped to a huge index and panicked (`start byte index … is out of bounds`), which was also undefined behavior. The offset is now computed safely and checked to lie inside the text; an empty line that textwrap did not borrow is placed at the start of the next hard line. The textarea also wraps at a minimum of 1 column. Regression tests cover width 0 with newline and empty-line input.

- **`model_capabilities` reads the fields the Anthropic Models API actually returns.** `GET /v1/models/{id}` was parsed for `context_window` and `max_output_tokens`, names the API never had, so the window always came from the `model_context.rs` table and the "context from API" path in `CLAUDE.md` was never live for Anthropic. It now reads `max_input_tokens` (the context window) and `max_tokens` (the cap on the request parameter), as documented at platform.claude.com/docs/en/api/models/retrieve; a missing, `null` or `0` value (the docs' placeholder) is treated as unknown so the table stays the fallback for that field. `query_and_apply_capabilities` therefore gets the server's window on `/model`, `/provider` and at TUI startup, and a Claude model the table has never seen no longer sits at the conservative 200K when the API knows better. Virtual `-1m` names are still looked up as sent, so their 404 keeps the table's answer.

- **The interactive TUI now honors `--provider`, `--model` and `--base-url` (and `KODA_PROVIDER`, `KODA_MODEL`, `KODA_BASE_URL`) over the saved last-used provider.** `TuiContext::new` restored the row that `/model` and `/provider` save (#693) after the flags had been applied, overwriting provider, base URL and model unconditionally, so `koda --provider anthropic --model claude-sonnet-5-5` on a machine whose DB remembered LM Studio started on LM Studio. That contradicted the precedence `koda --help` documents (CLI flags beat env vars, which beat saved config, which beats built-in defaults). Headless `-p` runs and the ACP server never went through the restore and were unaffected. The saved row now fills in only what the command line left open: with no flags it is restored whole, as before; `--model` alone keeps the saved provider and base URL; `--provider` or `--base-url` chooses the endpoint, and the saved URL and model still apply only when the saved provider is the one chosen (a `/model` choice or custom endpoint for that provider), never for a different one. Flags are still per-run: only `/model` and `/provider` update the saved row. Six unit tests in `koda-cli/src/tui_context/mod.rs` pin the matrix against a real SQLite row.

- **`--provider` alone now sends requests to that provider's endpoint.** `koda -p … --provider anthropic` on a fresh config directory set the provider to Anthropic but left `base_url` at the loaded value, LM Studio's `http://localhost:1234/v1`, so every request went to the local server and failed with "Network glitch … Retrying" and then "LLM inference failed". `KodaConfig::with_overrides` re-detected the provider from the existing URL with the name as a hint and never touched the URL. It now moves `base_url` to the provider's default URL when `--provider` (or `KODA_PROVIDER`) is given without `--base-url`, unless the loaded URL already belongs to that provider, so a saved custom endpoint for the same provider is kept. `--base-url` alone still re-detects the provider, and both flags together are taken as given. The interactive `/provider` command was unaffected; it already used the provider's default URL. Three unit tests pin the new behavior.

- **`--output-format json` stdout is valid JSON again.** The streamed reply was printed to stdout ahead of the JSON object, so a consumer had to search for the first `{`; the smoke tests' `extract_json` helper did exactly that. In `json` mode the streamed reply now goes to stderr, and stdout carries only the summary object. A smoke test parses the whole of stdout as a single JSON value.

- **OSC 8 file-path hyperlinks keep redrawing correctly on ratatui-core 0.1.2** (#995 regression guard). The lockfile bump above pulls in ratatui-core's rewritten `Buffer::diff`, which steps over a cell's *whole* `width()`. A hyperlinked path's head cell carries the OSC 8 payload, whose printable URI bytes inflate that width to ~30 columns, so the diff silently dropped every cell after the path: text changing next to a path (`a.rs (12 lines)` → `(99 lines)`) never reached the terminal, and a path that shrank between frames left stale characters behind. This is the "two layers of garbled text" symptom from #995 again, caught by the existing `osc8_wrap_clears_leftover_when_path_shrinks` test. `hyperlink.rs` now marks the head cell `CellDiffOption::ForcedWidth(run width)`, the 0.1.2 API for escape-sequence cells, so the diff steps over exactly the run. Trailing cells move from the now-deprecated `set_skip(true)` to `set_diff_option(CellDiffOption::Skip)`. New test `osc8_wrap_diffs_changed_text_after_run` pins the changed-text-after-path case.

- **CI is green again on current Rust, and the toolchain is now pinned.** CI installed floating `stable`, and rustc 1.99's clippy started flagging `double_must_use` on the `#[must_use]` that `async-trait` 0.1.89 adds to every generated trait method. That failed the `-D warnings` gate across 44 sites in 5 traits (`Persistence`, `FileSystem`, `WorkspaceProvider`, `LlmProvider`, `Tool`) with no code change. Bumped `async-trait` to 0.1.92, which no longer emits the attribute; it pulls in `syn` 3 as a new build dependency, and its MSRV is 1.71, so the workspace `rust-version = "1.88"` still holds. Added `rust-toolchain.toml` pinning 1.99.1 with clippy and rustfmt, and an explicit `toolchain: 1.99.1` input on all 11 `dtolnay/rust-toolchain` steps in `ci.yml`, `coverage.yml` and `release.yml`. A new "Check toolchain pin" step in the Format job fails CI when any workflow step drifts from the file, including a step that silently falls back to floating `stable`. Toolchain bumps are now a deliberate PR. Verified on 1.99.1: `cargo fmt --check`, `cargo clippy --workspace --all-targets --features koda-core/test-support -- -D warnings`, `cargo check --workspace --all-targets`, and `RUSTDOCFLAGS=-Dwarnings cargo doc --workspace --no-deps`, all with `RUSTFLAGS=-Dwarnings` as in CI.

- **Flaky `seatbelt_cache` tests are deterministic now** (macOS only). `build_runs_exactly_once_per_unique_key` and `clear_resets_the_cache` both call `clear()` on the process-wide profile cache, which wipes every key. Running in parallel, either test could wipe the other's entry between its two `get_or_compute` calls, so a cache-hit assertion saw a rebuild: `PROFILE_B` vs `PROFILE_A` in the first test, or "should still be cached" in the second. Unique per-test keys prevent racing inserts but can't stop that wipe. Both tests now hold a module-level test mutex for their whole body, and `clear()`'s doc says callers must hold it. Tests that only check what each call returns stay unlocked, since a wiped entry rebuilds to the same value. No sleeps or retries, and no production code change. Stress result on 1.99.1: running the module's test binary 3000 times failed 67 times before the fix (54 and 13 for the two tests) and 0 times after; 50 loops of `cargo test -p koda-sandbox --lib seatbelt_cache` also passed.

- **Sub-agent empty final response no longer surfaces `"(no output)"` to the parent** (#1369). When a sub-agent's final LLM response in `execute_sub_agent` came back with `tool_calls.is_empty() && content.is_none()` (or `Some("")`), the dispatcher used to return the literal sentinel `"(no output)"` as the sub-agent's answer. Pre-#1366 (bg-spawn era) this was largely invisible because the sentinel landed in the auto-drained completion mail; post-#1366 phase 1 (sync dispatch) the sentinel surfaces directly as `ToolCallResult.output` on the parent's `InvokeAgent` call, and the parent (a) treats it as the agent's actual answer, (b) re-invokes the same sub-agent hoping for a real one, or (c) hits the same edge in its own loop and emits the generic "Model produced an empty response after tool use" warning. The user-visible symptom from the #1366 phase-1 validation was the parent calling `InvokeAgent explore` three times in a row with each returning `(no output)` before the parent itself bailed empty. NOT a Gemini-specific bug — every provider's response normalization (`providers/{anthropic,gemini,openai_compat}.rs`) reaches `LlmResponse { content: None, tool_calls: vec![] }` for any model that emits a bare stop signal with no text payload (Gemini hits it more often after long tool chains; Claude and GPT can produce it too); the parent inference loop already had an empty-response Warn handler at `inference.rs:1184-1192` but the sub-agent dispatch path didn't, which is the asymmetry that became the bug. Fix mirrors `claude_code_src/src/tools/AgentTool/agentToolUtils.ts::finalizeAgentTool` (~line 297, vendored at `peers/claude_code_src/`): if the final assistant turn is empty, walk backward through the sub-agent's assistant message history for the most recent non-empty trimmed text and surface THAT as the answer (the model said something useful at some point in the run; let the parent see it). Falls through to a structured marker (`"[sub-agent '{name}' finished after {iter} turn(s) without producing any text response. The model may have hit a provider-specific stop condition (e.g. Gemini's bare-stop after long tool chains). Try rephrasing the prompt, simplifying the task, or switching models.]"`) only when no recoverable text exists anywhere in the run — which means something is genuinely wrong (e.g. every assistant turn was a pure tool-call), and the marker is actionable rather than the bare sentinel. The recovery scan is implemented as a free function `recover_last_assistant_text(messages: &[ChatMessage]) -> Option<String>` next to `workspace_provision_failure_marker` so the contract is testable without invoking the 1300-line dispatcher loop. Considered alternatives: (a) gemini-cli's required `complete_task` tool + grace turn pattern (`packages/core/src/tools/complete-task.ts` + `agents/local-executor.ts:361-381`) — stricter and more elegant but requires updating every built-in sub-agent prompt to mandate the call, plus per-agent designer effort, deferred to #1370; (b) a synthetic re-prompt grace turn ("Please summarize your findings.") — costs one extra LLM call per occurrence and only helps when the model has more to say, scan-back is strictly cheaper and more robust for the common case. Tests: 7 new unit tests in `sub_agent_dispatch::recover_last_assistant_text_tests` pin the helper's contract directly (happy path, content-less skip, whitespace-only filtering, trim guarantee, user/system filtering, empty-input edge, no-text-anywhere None return); 1 new e2e in `e2e_agent_test.rs::sub_agent_empty_final_response_falls_back_to_recovered_text` pins the dispatcher integration end-to-end including the regression guard that the literal `"(no output)"` string MUST NOT reach the parent. Verified: 1401 koda-core lib tests pass (+7 new), all integration suites pass (+1 new), `cargo clippy --workspace --lib --tests --all-features` clean, `cargo fmt --check` clean.

### Changed (BREAKING for sub-agent dispatch shape)

> **Net effect in 0.4.0.** The entries below were written when each step landed on `main`, and they name `WaitForMail`, `SendMessage` and the mailbox as the replacement for the retired background-task tools. Those were themselves removed before this release (see Removed), so in 0.4.0 there is no tool for waiting on background work at all: sub-agents are synchronous and return their answer as the tool result.

- **`InvokeAgent` / `SpawnAgent` are now synchronous tool delegations — bg-spawn dispatch path retired** (#1366 phase 1). Dispatch now drives the sub-agent's inference loop inline on the parent's task and returns the sub-agent's final answer as the `ToolCallResult.output`, the same shape as every other tool. Pre-#1366 (i.e., post-#1163) every InvokeAgent call was `tokio::spawn`'d into a `run_bg_agent` task that returned a `task_id` immediately; results reached the model via auto-drain on a future iteration or via an explicit `WaitForMail` call against the mailbox bridge from #1336. That whole async surface is gone from the public dispatch path: the `inline_only=true` recursion-guard branch in `execute_sub_agent` is now the only public path; the `inline_only=false` bg-spawn block (and `run_bg_agent`, `BgRegistry`, `ChildAgentActivity` event family, mailbox infrastructure, activity-pill UI, child-activity overlay, `WaitForMail` tool) becomes dead from the public surface and will be deleted across phases 2–5 of #1366. Architectural rationale (DESIGN.md "Execution Model" section, post-#1366): the LLM API caps throughput, not concurrency, so async dispatch buys little while costing a lot of surface area; sub-agents' real value is context isolation + tool restriction + specialization, all of which work fine with sync delegation. Codex's ExecCell and gemini-CLI's `SubagentGroupDisplay` patterns inspired the swap. Deliberately NO runtime config knob — per DESIGN.md P1 ("compile decisions in, don't configure them at runtime"), the sync swap is the only behavior; a previous draft that gated it behind `KODA_SUBAGENT_SYNC` was rejected as a principle violation. The `tool_dispatch.rs` change is two lines: `inline_only=false` → `true` at the InvokeAgent and SpawnAgent callsites. The InvokeAgent tool description and module-level rustdoc are rewritten to reflect sync semantics: drops the "Spawn a sub-agent in the background" / "Returns IMMEDIATELY with a task_id" framing in favor of "Delegate a task and get its final answer back as the tool result. The call BLOCKS until the sub-agent finishes." The `[ERROR: sub-agent` marker convention is preserved AND extended to recognize the dispatcher's `Err` arm format (`"Error invoking sub-agent: {chain}"`) as the second structural-failure shape. Schema unchanged — `agent_name` + `prompt` required, no `background` param (the regression guard from #1163 still passes). Tests: 6 e2e cases in `e2e_agent_test.rs` migrated from `collect_bg_events_after(...).find_map(AgentStatus::Completed { summary }/...)` to direct `events.iter().find_map(EngineEvent::ToolCallResult { name == "InvokeAgent", output })` — the pre-#1163 wait-free assertion shape returns, now without the `tokio::spawn` race window. Two e2e cases in `e2e_sub_agent_trust_test.rs` lose their `#1321/#1323/#1327` deflake waits because the race they guarded against (parent-loop termination vs bg-agent completion) does not exist on the sync path. The `bg_agent_iter_counter_advances_via_status_channel` test is deleted entirely — it pinned the `Running { iter: n }` heartbeat from the bg path, which is now unreachable from the public dispatcher; phase 2 of #1366 will delete the underlying code, at which point the test would have been dead anyway. The 4 description-pinning tests in `tools/agent.rs` are rewritten: `test_invoke_agent_description_documents_spawn_only_model` becomes `test_invoke_agent_description_documents_sync_dispatch_model` and asserts on `synchronously` / `BLOCKS` / `final answer` while explicitly forbidding `task_id` / `WaitForMail` / `auto-drain` / `in the background` (a regression that re-introduces them would mislead the model about dispatch shape); `test_invoke_agent_top_level_documents_drain_semantics` and `test_invoke_agent_description_discourages_immediate_wait` are deleted (drain semantics and the WaitForMail anti-pattern only existed because of bg-spawn). Wire format unchanged — ACP / headless clients are unaffected; sub-agent `EngineEvent::SubAgentStart` still fires at dispatch time. Verified: 1394 koda-core lib tests pass (−3: env-var test never created + 1 description test deleted + 1 description test deleted; −1 from the deleted bg_agent_iter_counter test that lived in the integration suite, not lib), 656 koda-cli lib tests pass, all `koda-core` integration suites pass, `cargo clippy --workspace --lib --tests --all-features` clean, `cargo fmt --check` clean.

- **Background-task management trio retired — `WaitTask` / `ListBackgroundTasks` / `CancelTask` removed from the LLM tool surface** (#1325 Phase 5b). The three tools added in #996 Layer 2 are superseded by `WaitForMail` plus the mailbox bridge that landed in #1336: `notify_parent_mailbox` fires from `run_bg_agent` the moment any bg-agent exits, so the parent's mailbox watch-sequence increments before the existing drain-injection path adds the `Role::Tool` row — the model now needs exactly one tool to block on background work, and that tool unifies cleanly with the peer-messaging surface from #1325 Phase 3 (`SendMessage` / `WaitForMail`). Listing in-flight tasks and explicit per-task cancellation never had Codex/Claude-Code/Gemini-CLI equivalents and were a koda-specific surface from the pre-mailbox era — dropping them removes ~1,500 LOC (the 1,397-line `bg_task_tools.rs` minus the ~95 lines of `TaskId` / `parse_task_id` that moved to a new `tools/task_id.rs` module so the TUI's `/cancel <id>` slash command keeps working). The early-dispatch branch in `tool_dispatch::execute_one_tool` that routed the trio around `ToolRegistry::execute()` (it needed `Arc<ChildAgentRegistry>` plus the caller's spawner identity) is also gone, simplifying the dispatch path. `META_TOOLS` in `skill_scope` and `CANONICAL` in `tool_normalize` lost the trio; in their place are the post-#1325 meta tools (`SpawnAgent` / `SendMessage` / `WaitForMail`). The five snake_case aliases (`list_background_tasks`, `list_bg_tasks`, `cancel_task`, `wait_task`, `wait_for_task`) are removed too, so a model emitting any of those names now hits the unknown-tool fallback — the correct signal that the tool is gone. The `InvokeAgent` tool description and module-level rustdoc are rewritten to point at `WaitForMail` instead of `WaitTask` (a regression test inverts the assertion: the description must reference `WaitForMail` AND must NOT reference `WaitTask`, so a future copy-paste can't silently re-introduce the dead pointer). Test migration: `e2e_agent_test::test_sub_agent_cache_hit_skips_llm` switched its barrier between two `InvokeAgent` calls from `WaitTask({"task_ids":["agent:1"]})` to `WaitForMail({})` — the bg-completion mail from #1336's bridge fires AFTER `sub_agent_cache.put`, so `WaitForMail` gives the same happens-before edge that pinned the cache hit before. Test counts: `BUILTIN_TOOLS` 25→22, `tool_wiring_test::HIGHER_LAYER_DISPATCH` is now empty (the bypass list existed exclusively for the bg-task trio). The TUI rendering for historical `WaitTask` / `ListBackgroundTasks` rows in `wait_task_format.rs` (534 lines), `tui_render.rs`, and `history_render.rs` stays put — pre-5b session DBs persisted on disk still contain rows with these tool names and resuming an old session must render them correctly. The underlying registries (`ChildAgentRegistry`, `BgRegistry`, `ChildTaskSnapshot`) are untouched: they still drive the TUI `child_activity_overlay`, the `/agents` and `/cancel` slash commands, and the `notify_parent_mailbox` walk on bg-agent exit — Phase 5b is a tool-surface retirement, not a runtime simplification. DESIGN.md updated: the layer-history of #996 marks Layers 2 and G retired with forward-pointers to the mailbox surface; the "considered and rejected: Codex collab v2" entry rewritten to "considered and selectively adopted" reflecting that #1325 Phases 1–5 actually shipped the mailbox half (Phases 1–2 vendored Codex's `mailbox.rs` substrate, Phase 3 added the peer tools, Phase 4 added per-agent paths and a registry, Phase 5a added `SpawnAgent` plus the completion bridge, Phase 5b is this PR). What's still rejected: `close_agent` / `resume_agent` and persistent ThreadId-addressed agents — koda agents stay session-scoped, no cross-session resume. Net adopted footprint is ~1,500 LOC, half the original 3,000-LOC estimate, because the mailbox machinery is shared between peer messaging and bg-completion delivery. Verified: 1387 `koda-core` lib tests pass (−25 from the deleted `bg_task_tools.rs` test mod), 634 `koda-cli` lib tests pass, all `koda-core` integration suites pass, `cargo clippy --workspace --lib --tests --all-features -- -D warnings` clean.

- **`InvokeAgent` is now spawn-only — the `background:bool` parameter is gone** (#1163, Lean A). Pre-#1163 the model picked between foreground (blocking, returns the sub-agent's final output as the tool result) and background (returns a task_id immediately, result auto-injects on a future iteration) by setting a required `background` boolean on every `InvokeAgent` call. The schema marked it required and the runtime parser rejected missing/wrong-type values, but model compliance with `required` is best-effort and the failure mode of "models silently default to `background:false` and serialize parallel fan-out into blocking calls" was the actual issue that opened #1232: a session showed 10/10 sub-agent calls blocking sequentially even when the model's plan had explicit parallel intent. Lean A collapses dispatch to a single shape that matches Codex's `spawn_agent` and Claude Code's `TaskCreate` — every `InvokeAgent` call spawns a `tokio::spawn`-ed sub-agent and returns its `task_id` synchronously; results auto-drain as user messages on a future parent iteration; `WaitTask([task_id, ...])` is reserved for the rare case where the parent has run out of useful concurrent work AND the next step strictly depends on the sub-agent output. Two semantic fixes fell out of the refactor for free: `SubAgentStart` events now fire on the parent's sink at dispatch time (pre-#1163 the bg path emitted only an `Info { "\u{1f680} ... launched in background" }` line and ACP / headless / e2e clients watching for `SubAgentStart` saw nothing on bg dispatches), and the sub-agent result cache check moved above the spawn block so cache hits short-circuit without spawning a `tokio` task or eating a registry slot. Internals: `execute_sub_agent` gained a private `inline_only:bool` recursion-guard parameter (used by `run_bg_agent` to drive the inference loop inside its own spawned task without re-entering the spawn path); the `parse_background_required` validator and its 7-test mod block were deleted. Test rework: 5 e2e tests in `koda-core/tests/e2e_agent_test.rs` migrated from fg-path-only event surfaces (raw `Info`, `ToolCallResult.output` containing sub-agent text, raw `ToolCallStart{is_sub_agent:true}`) to the post-#1163 surfaces (`AgentStatus::Completed.summary` for sub-agent output, `ChildAgentActivity::ToolStart` for forwarded sub-agent tool counts, `ChildAgentActivity::Info` for forwarded info lines). The `invoke_agent_and_take_calls` test helper now polls for terminal bg status before reading recorded provider calls (pre-#1163 the inline path completed inside `run_inference`, so reads were race-free "by accident"). DESIGN.md, the `child_agent.rs` / `session.rs` / `bg_task_tools.rs` module docs, the `ListBackgroundTasks` model-facing tool description, and the `/agents` TUI command doc all updated for the spawn-only mental model. Total: 1332 lib tests + 12 e2e tests + 634 koda-cli tests green; `cargo clippy --workspace -- -D warnings` clean.

## [0.3.2] - 2026-05-06

The **boring patch release** — every user-visible change is either a bug fix or purely additive. Two Tier-1 security hardenings (#1280 WebFetch SSRF redirect re-validation, #1281 file-mutation symlink/TOCTOU), three real bug fixes (#1264 `/undo` actually undoes, #1266 `gh auth status/list` no longer prompts, #1267 mouse escape sequences no longer leak into the input field), and one additive editor-keymap port from upstream codex (#1278). Internal: completed the 9-PR Tool trait migration (#1265 item 5 — zero user-visible behavior change, but the new ToolCatalog is now THE single source of truth for classification/undo paths/metadata) and a sweeping test-determinism cleanup (#1306, #1308, #1311 — 18 racy `sleep + assert` patterns replaced with deterministic readiness across 5 files). CI gained per-file coverage thresholds for security-boundary modules (#1309) and a fail-closed guard for security-boundary tests (#1307). Workspace tests grew from 2240 to **2594 passing**; `cargo clippy --workspace -- -D warnings` and `RUSTDOCFLAGS=-Dwarnings cargo doc --workspace --no-deps` are clean.

### Security

- **File mutation tools: symlink escape + TOCTOU hardening** (#1281, Tier 1 from #1265). Pre-#1281, `safe_resolve_path` was a purely *logical* check (no `canonicalize`) so it caught `../etc/passwd` style escapes but was blind to symlinks: a path like `<project>/sneaky.txt` could be a symlink to `/etc/passwd` (or `~/.aws/credentials`, or `/etc/hosts`), and `Write`/`Edit`/`Delete` would happily clobber the link target. The same bug applied to symlinked parent dirs (`<project>/escape/file.txt` where `<project>/escape -> /etc`). Added `koda_sandbox::fs::verify_mutation_safe` as a single seam: walks up to the deepest existing ancestor, canonicalizes it, and rejects any path that escapes every allowed mutation root. If the target itself exists and is a symlink, the link's canonical target is also re-checked. In-project symlinks (e.g. `examples/latest -> v3/`) still work; only escaping ones are rejected. `LocalFileSystem::write` and `::edit` now use atomic temp-file-then-rename instead of `fs::write`, which closes the residual TOCTOU window: even if a symlink is swapped in between the verifier check and the write, `rename` replaces the symlink itself rather than following it. The same checks apply with `--no-sandbox` (the debug escape hatch is for shell tracing, not for letting the LLM scribble outside the project). `allowed_mutation_roots(project_root)` is the single source of truth shared between `safe_resolve_path` and the verifier so future policy changes land in one place. Total new tests: **14** — 9 unit tests in `koda_sandbox::fs::policy` (escaping final component, escaping parent dir, in-project symlink, race-swap, empty-roots guard, missing-root tolerance) + 5 integration tests in `koda_core::tools::file_tools` (write/edit/delete refuse escaping symlinks via `/etc/hosts`, write allows in-project symlinks). Workspace: 2240 → **2594 tests pass.**

### Security

- **WebFetch SSRF: re-validate every redirect hop** (#1280, Tier 1 from #1265). Pre-#1280, `web_fetch` validated only the initial URL via `is_safe_url` + DNS check, then handed off to a shared `reqwest::Client` whose default redirect policy follows up to 10 hops with NO re-validation. A public-looking URL could redirect to `127.0.0.1`, `169.254.169.254` (cloud metadata), or any RFC1918 private host, and reqwest would silently follow. WebFetch now uses its own client with `redirect::Policy::none()` and a hand-rolled `safely_follow_redirects` loop that re-runs the full SSRF check (host blocklist + IP-range check + DNS pre-check) on every hop, including relative and scheme-relative `Location` headers. The 15s timeout now bounds the entire chain (initial + all redirects), not just the first request. The shared `build_http_client` is unchanged and still defaults to reqwest's max-10-hops policy — the new `build_http_client_with_redirect_policy` is opt-in. Six new redirect re-validation tests cover: redirect to loopback blocked, redirect to cloud-metadata blocked, max-hop limit enforced, relative `Location` resolves correctly, scheme-relative `Location` re-validated, and a happy-path two-hop chain. Total web_fetch test count: 14 → 20.

### Added

- **Modified Backspace/Delete defaults in vendored editor keymap** (#1278). Ported upstream codex commit `87d2235b54` (#21058) into `composer/keymap.rs` and `composer/textarea.rs`: the default `EditorKeymap` now binds `Shift+Backspace` and `Shift+Delete` to grapheme-delete (so Windows terminals that distinguish modified delete keys don't drop them on the floor), plus `Ctrl+Backspace`, `Ctrl+Shift+Backspace`, `Ctrl+Delete`, and `Ctrl+Shift+Delete` to word-delete (matching Windows text-input conventions). 4 new regression tests pin the new defaults so future refactors of `RuntimeKeymap::defaults()` can't silently drop them.
- **Vendor-sync skip annotations + workflow filter** (#1278). The vendor-sync workflow now reads `//! - skip <SHA>: <reason>` lines from each vendored file's `## Vendor-sync skips` doc-comment section and excludes those upstream commits from the drift report. Lets us record "reviewed and intentionally NOT porting" decisions per-commit without having the workflow nag about them every Monday. Skipped commits are surfaced in their own table in the issue body so we can periodically reconsider. The issue body's "How to act on this" section was rewritten to push reviewers toward fit evaluation ("does this commit fit koda's needs?") instead of blind syncing. As of this PR, 3 distinct upstream commits are skipped: `48402be6fa` (TUI keymap coverage — needs `/keymap` UI we don't have), `94800ecbbf` (keymap debug inspector — same), and `36912ce3de` (Windows paste burst interval — awaits Windows test target).

- **`create_provider` routing tests** (#1264 priority 9). The function `koda_core::providers::create_provider` is the central provider-construction switchboard — it's called from at least 8 sites (`session::update_provider`, `tui_commands` for `/model`, `tui_context::menus` for the provider picker, `headless`, `server`, `sub_agent_dispatch`, `tui_context` session bootstrap, `builtin_proxy` smoke check). Despite that fan-in, it had **zero direct routing tests** — a `match` arm regression here would silently misroute a whole provider family at runtime, surfacing as "my Anthropic key doesn't work" reports that are actually "the request went to OpenAI-compat with the wrong base URL." Added 4 tests pinning every current `ProviderType` variant explicitly: `Anthropic` → `"anthropic"`, `Gemini` → `"gemini"`, `Mock` → `"mock"`, and the OpenAI-compat fallthrough family (`OpenAI`, `Groq`, `DeepSeek`, `Fireworks`) → `"openai-compat"`. The fall-through arm `_ => Box::new(openai_compat::...)` is the specific footgun: any new `ProviderType` variant added to the enum without a matching arm gets silently routed to OpenAI-compat (Rust doesn't warn on `_` arms catching new variants — by design — so we backstop with a test that lists the family explicitly and tells future contributors how to extend it). Closes #1264 priority 9.

### Fixed

- **Internal `koda-core` dep version drift in `koda-cli/Cargo.toml`** (#1265 Tier 2). Runtime path-dep was pinned to `0.3.1` but the dev-dep (`features = ["test-support"]`) was still on `0.3.0`, which would fail to build the moment `koda-core` ever published as a real registry crate. Bumped both to `0.3.1`. Trivial, folded into the WebFetch SSRF PR for hygiene.

- **System prompt no longer lies about a non-existent git-checkpointing feature** (#1264 priority 2). The system prompt sent to every LLM call contained:

  > ### Git Checkpointing
  >
  > Auto-snapshots working tree before each turn. `/undo` to rollback.

  No such feature exists. `git.rs` is *read-only* — it runs `git rev-parse`, `git diff --stat`, and `git log` to format a context block for the system prompt; it never mutates state. The module's own doc comment even says so under "What this module does NOT do". The actual `/undo` is the in-memory stack in `undo.rs` (which itself was completely broken until #1271 yesterday) and dies with the process. Models receiving the false claim were reassuring users that destructive operations were safe to attempt because "the auto-snapshot will catch it" — they weren't, and it didn't. Replaced with a truthful Undo section that explicitly calls out the durability gap and tells the model to advise users to commit before quitting if they want durable rollback. Also fixed two stale references in `CLAUDE.md` (architecture overview line + module map line) that pointed at the same phantom feature. Added `prompt::tests::prompt_does_not_lie_about_git_checkpointing` regression guard so the marketing copy can't sneak back in via copy-paste from old git history. Closes #1264 priority 2 with a "drop the scaffolding" rationale; if a real git-backed checkpoint subsystem ever lands, delete the regression test and update the prompt with the truth.

### Added

- **Context-window management — 4 new e2e scenarios** (#1264 priority 4). The existing `inference_context_test.rs` covered display accuracy only (the `ContextUsage`/`Footer` event emission, see #874 / #946). New `koda-core/tests/context_management_e2e_test.rs` covers the *behaviour* gaps the issue called out: pre-flight compaction firing when the heuristic gauge crosses [`AUTO_COMPACT_THRESHOLD`] (85%); pre-flight compaction being skipped under the threshold; provider-rejected context overflow triggering `try_overflow_recovery` → compact → retry → success; and overflow recovery propagating the original error when the session is too short for compaction to help (`CompactSkip::TooShort`). Module doc explains the `MockResponse` ordering required for the compact summary call vs. the streamed chat call. Tests are serialized via a file-scoped `LazyLock<Mutex>` because `compact::CONSECUTIVE_FAILURES` is a process-global atomic — same hazard the existing `compact.rs` test module called out at line 723 when it deleted duplicate breaker tests.

- **ACP server protocol coverage — 8 new e2e scenarios** (#1264 priority 1). The ACP stdio server previously had a single `test_server_protocol_smoke` test covering `initialize` → `session/new` → `cancel` → `initialize`. Expanded `koda-cli/tests/server_test.rs` to a 10-scenario `test_server_protocol_e2e` test — still one subprocess (the original spawn-flake mitigation, see module docs), but now with named `step_*` helpers for each scenario so failure attribution stays readable. New scenarios: unknown-method returns `-32601`; `session/prompt` without an active session returns `-32000` with helpful message; `session/cancel` notification without an active session is a no-op; `authenticate` no-op responds successfully; second `session/new` returns a distinct id (documents the single-slot `state.active` contract); malformed JSON line returns `-32700` with `id: null` and the server stays alive; final post-recovery `initialize` confirms the server survived everything.

### Fixed

- **`/undo` now actually undoes** (#1264 priority 3). The undo stack's `commit_turn()` was never called from production code — only from `undo.rs`'s own unit tests. The tool dispatcher correctly pushed per-file snapshots into `pending` before each Write/Edit/Delete, but those snapshots never became an undoable entry, so `/undo` always reported "Nothing to undo" even after the agent had rewritten files. Fixed by wrapping `inference_loop` in a thin shim that always calls `tools.undo.commit_turn()` on return regardless of outcome (Complete / Cancelled / Error) — `commit_turn` is a no-op when `pending` is empty, so turns with zero mutations don't grow the stack. Added 8 E2E tests in `koda-core/tests/undo_e2e_test.rs` covering: Write-overwrite restore, Write-create rollback (file removed), Edit restore, Delete restore, multiple sequential mutations in one turn → 1 entry, parallel ToolCalls in one response → 1 entry, two turns → 2 independent entries with LIFO ordering, read-only tools (Glob/Grep/Read) → 0 entries. Also corrected the stale doc comment in `undo.rs` referencing a non-existent "git checkpointing" subsystem.

- **Mouse escape sequences (e.g. `[<65;107;38M`) no longer leak into the input field** (#1267). `init_terminal` was using `crossterm::event::EnableMouseCapture`, which enables five mouse-tracking modes including `?1003h` (any-event tracking — fires on every pixel of motion). Koda only consumes scroll wheel + left-click drag, so the extra event volume was pure overhead — and under heavy scroll/move flow the read buffer could fragment between the leading `\x1b` byte and the `[<…M` body, causing crossterm's parser to emit ESC alone and then each printable char individually. Replaced with a custom `EnableSelectiveMouseCapture` command that emits only `?1002h` (button-event tracking) + `?1006h` (SGR coordinates), matching the mode set used by gemini-cli. Pinned the exact byte sequences in three new unit tests (`mouse_capture_tests`).
- **`gh auth status` and `gh auth list` no longer trigger an approval prompt in `Auto` mode** (#1266). `bash_safety::DANGER_CHECKS` previously matched the entire `gh auth` family with a single `CmdSub("gh", "auth")` rule, so read-only auth queries were classified as `Destructive` alongside the credential-mutating subcommands. Split the rule into the specific destructive subcommands (`login`, `logout`, `refresh`, `setup-git`, `token`) and added the read-only forms (`gh auth status`, `gh auth list`) to `READ_ONLY_PREFIXES`. Same approach the file already uses for `gh issue` and `gh pr`.

## [0.3.1] - 2026-05-05

### Fixed

- **Persisted/resumed `Auto` sessions now obey the same sandbox gate as startup** (#1241 release audit). Fresh CLI/env/default startup already rejected Auto when the kernel sandbox was unavailable, but session restore paths trusted the DB mode directly. A session persisted as `auto` on a sandboxed machine could therefore be resumed on an unsandboxed host and bypass the headline invariant. TUI startup and `/sessions resume` now route persisted modes through the same top-level resolver: parse → Plan-to-Safe coercion → `require_sandbox_for_auto`. Invalid persisted Auto fails loudly with the same setup hint instead of silently entering Auto.

### Changed (BREAKING for first-run UX)

- **Default trust mode flipped from `Safe` → `Auto`** (#1241). Running `koda` with no `--mode` flag and no `KODA_MODE` env var now starts in Auto mode (auto-approve mutations within the kernel sandbox; destructive ops and outside-project writes still confirm). The previous Safe-by-default — which prompted on **every** mutation — was the dominant source of "why is this thing nagging me?" friction and effectively encouraged users to flip to Auto on first use, making the safety value of Safe-by-default mostly theatrical.
  - **Why this is safe to flip now**: the kernel sandbox (#1259), outside-project floor (`is_outside_project`), destructive backstop (#1251 — `Auto × Destructive` confirms, doesn't auto-approve), scratch-zone allowlist (#1236), and pre-flight context-budget check (#1237) are all in place. The trust badge is also legible (#1257) and accompanied by a sandbox indicator (#1259) so the active mode is unmissable.
  - **What happens on unsandboxed platforms (Linux without bwrap, Windows)**: Auto refuses to start with an actionable error that includes platform-specific install instructions (#1259 + #1260). Users either install the sandbox backend (one command) or pass `--mode safe` to opt into the previous behavior. We picked **loud-fail-fast** over silent coercion for the same reason #1259 did: silent coercion in headless (`koda --mode auto -p "..."` becoming Safe and aborting every mutation) is catastrophic.
  - **Migration for users who want the old behavior**: pass `--mode safe`, set `KODA_MODE=safe` in your shell, or per-session toggle with `Shift+Tab` in the TUI.
  - **Migration for CI users**: explicitly pass `--mode safe` in your CI command. CI shouldn't rely on default behavior anyway.
  - **No silent change for sub-agents**: per-agent `trust:` declarations in agent JSON are unaffected. Built-in agents continue to ship with their explicit `trust: "safe"` / `trust: "plan"` declarations. Only the **top-level session default** changes.

### Documentation

- **Trust-mode mental model documented end-to-end across all surfaces** (#1250 doc follow-up). Updated the user-facing book in `docs/src/`, the architecture overview in `DESIGN.md`, and the contributor primer in `CLAUDE.md` to reflect the post-#1251/#1252 state:
  - **`docs/src/approval.md` rewritten as the canonical mental-model doc**: opens with a one-paragraph north star ("trust is the single mechanism; sandbox is the always-on floor"), the three modes with badge previews, the **corrected** top-level matrix (`Auto × Destructive` now ⏸ confirm — was ✅ auto pre-#1251), the **new sub-agent context-sensitive matrix** with the safe-side-rule rationale (mutating ops auto-approve, destructive ops block, since sub-agents have no human channel), the always-on safety floors (kernel sandbox, outside-project floor, sandbox-unavailable downgrade #860, agent-file protection, credential scrub #1228), approval keys, the per-agent `trust` field, and headless-mode behavior.
  - **`docs/src/agents.md` learns the `trust` field**: added to the field table with one-line description, three example shapes (read-only investigator / write-capable worker / read-only-with-execution escape valve), full `write_access` migration table, complete built-ins table (`default`, `task`, `explore`, `plan`, `verify` — was just `default` + nonexistent `guide`).
  - **`docs/src/tools.md` matrix corrected**: "Destructive shell" row now `Auto: ⏸ Prompt` (was `✅ Auto`); leading paragraph mentions destructive ops still prompt in Auto; pointer to the sub-agent matrix added.
  - **`docs/src/sandbox.md` sub-agent section updated**: replaces the stale `"mode": "auto"` JSON example with `"trust": "auto"`, points to the new sub-agent matrix section in `approval.md`.
  - **`DESIGN.md §Security Model` rewritten**: adds the "TrustMode is the single mechanism" framing tying the design back to P1 ("customization over configuration"), documents the `Auto × Destructive` tightening, the sub-agent context-sensitive matrix, the per-agent `trust:` declaration, and the env scrub (#1228). Cross-links to `docs/src/approval.md` as the canonical user-facing reference.
  - **`CLAUDE.md §Approval` corrected**: line previously said "Auto: everything auto-approved; sandbox enforces the perimeter" — wrong post-#1251. New text: "Auto: local mutations auto-approved; destructive ops still confirm." Adds the single-mechanism framing, the sub-agent matrix bullet, the per-agent `trust:` field bullet, and the bug-fix reference to #1249.

- **CLAUDE.md teaches the `gh --body-file` heredoc pattern for multi-line content** (#1232 §7). The Bash tool runs commands through `sh -c "…"`; inlining content with newlines, backticks, `$(…)`, or quotes burns a turn on `sh: -c: line N: syntax error near unexpected token …`. The bug-review session that opened #1232 reproduced this exact failure when the model called `gh issue create --title "…" --body "…"` with a markdown body containing backticks. New "Bash tool: pass multi-line / backtick content via files, not inline" subsection in `CLAUDE.md §Conventions` shows the always-good heredoc-into-temp-file pattern (`<<'EOF'` is single-quoted so nothing inside expands) and lists the canonical sites: `gh pr create --body-file`, `gh issue create --body-file`, `git commit -F`. CLAUDE.md is loaded as project memory on every session, so the nudge reaches both the master agent and every sub-agent. No code changes — docs only.

### Behaviour change

- **Sub-agent trust matrix is now context-sensitive; `write_access` is deprecated in favor of `trust`** (#1250, #1251 PR A, this PR is PR B). Two changes that close the dead-channel bug from #1249 and consolidate the agent-scoping mechanism:

  **Trust matrix (#1251)**: `koda_core::trust::check_tool` gains two new sub-agent variants — `check_tool_for_sub_agent` and `check_tool_for_sub_agent_with_tracker`. They resolve `NeedsConfirmation` via the safe-side rule: mutating ops (Write/Edit/MemoryWrite) auto-approve, destructive ops (`rm -rf`, `git reset --hard`, `git push --force`, Delete) are blocked. This fixes the production bug where every Write from a Safe-trust sub-agent was auto-rejected with *"requires user confirmation but this sub-agent has no channel to the user"* — because sub-agents have no live human approval channel by design (#1022 B10). The same PR also tightens the top-level matrix: `Auto × Destructive` now requires confirmation (was: auto-approved within sandbox). The user said YOLO for normal work, not for `rm -rf`.

  **Agent JSON migration (this PR)**: built-in agents migrate from `write_access: bool` to `trust: "plan" | "safe" | "auto"`. The new field is the single mechanism — the trust matrix derives everything from it (kernel sandbox bounds, per-tool approval rules, sub-agent context-sensitive defaults). `write_access: true` in user JSONs still works but emits a deprecation warning at load. Built-ins shipped: `default → trust:safe`, `task → trust:safe`, `verify → trust:safe + disallowed:[Write,Edit,Delete]` (read-only-with-execution escape valve), `explore`/`plan` keep `trust:plan`. The `disallowed_tools` field is also pruned from built-ins where the trust matrix already gates the tool — what remains is the behavioral floor (`InvokeAgent`, `AskUser`, `TodoWrite`) for tools classified as `ReadOnly` that the matrix can't gate.

  **Migration**: drop `write_access` from your custom agent JSONs and add `trust: "safe"` (write-capable) or `trust: "plan"` (read-only). Pre-#1250 JSONs without `trust` continue to work via legacy default-deny (Write/Edit/Delete injected into `disallowed_tools` when `write_access` is false or absent). The `create-agent` skill is updated to teach the new mechanism. End-to-end pin in `koda-core/tests/e2e_sub_agent_trust_test.rs` proves a Safe-trust sub-agent now writes files successfully while still blocking destructive Bash.

### Security

- **Sandboxed shell tool calls now scrub the parent process env down to a fixed allowlist** (#1228). Before this change, every `bash -c '…'` style tool call dispatched by the LLM inherited the entire koda parent env, including `OPENAI_API_KEY`, `AWS_SECRET_ACCESS_KEY`, `GITHUB_TOKEN`, and any other secrets the user happened to have exported. A prompt-injected sub-agent that convinced the model to run `env` or `printenv` would exfiltrate them straight into the LLM transcript (and from there into the next provider request). The new `koda-sandbox::env::scrub` is called from all three sandbox runtimes (`seatbelt`, `bwrap`, `UnsandboxedRuntime`) and applies a two-layer allowlist: a fixed base set (locale, identity, `PATH`, tmpdir, proxy URLs) plus per-tool extras keyed on the resolved binary name (`cargo` gets `CARGO_HOME`, `git` gets `GIT_AUTHOR_*`, `aws` gets `AWS_PROFILE` but **never** `AWS_SECRET_ACCESS_KEY`, etc.). Allowlist is `pub const` for security audit. **Migration:** if a tool you rely on needs a custom env var (e.g. `MY_PROJECT_VAR=foo`), set it inline in the command (`MY_PROJECT_VAR=foo cargo build`), or **edit `koda-sandbox/src/env.rs`** — add to `SAFE_BASE_VARS` for unconditional, or to the appropriate `tool_extras_for` arm for tool-specific — and rebuild. Per DESIGN.md P1 ("customization over configuration"), there will be no runtime config knob to override the allowlist; every change to the security boundary lives in source so it gets PR-reviewed and ships in a release users can pin. The proxy/stage2 control vars set by koda's own infrastructure (`STAGE2_*`, `KODA_SANDBOX_PROXY_PORT_DEBUG`) are unaffected because they're written *after* the scrub.

### Behaviour change

- **Public engine enums are now `#[non_exhaustive]`** (#1224 — closes the v0.3.0 P3 bundle). `EngineEvent`, `BgChildActivityKind`, `TurnEndReason`, and `AgentStatus` all gain the marker, which means downstream `match` consumers must add a `_ =>` arm. This is a one-time breaking change — v0.3.0 already burned a minor bump for the `EngineEvent::BgChildActivity` addition (#1206), so we're cashing in on the same minor-version-window to install the marker before the next variant addition forces *another* breaking change. After this lands, future variant additions to these four enums will be additive (non-breaking) for any downstream that handles the wildcard arm. In-tree consumers (`koda-cli/src/{acp_adapter, bg_activity, headless, tui_render}.rs`) gain nine semantically-correct fallback arms (drop-silent for ACP, generic-render for headless/TUI) — audited individually rather than blanket `_ => ()`.

### Internal

- **Composer cursor wiring regression test** (#1224 item 2). Two `TestBackend`-backed contract tests in `tui_viewport::cursor_wiring_tests` assert that `TextArea::cursor_pos_with_state` produces caret coordinates AND that `Frame::set_cursor_position` actually moves the backend cursor. Catches a future regression where someone deletes the cursor-parking block from `draw_viewport` (#1220/#1221).
- **Stale Windows-only ignored test gated at compile-time** (#1224 item 3). `composer::textarea::tests::altgr_ctrl_alt_char_inserts_literal` was using `#[cfg_attr(not(windows), ignore)]`, which made the test perpetually appear in the `1 ignored` count for every macOS/Linux contributor. Switched to `#[cfg(windows)]` so the test only compiles where it can actually run; the `1 ignored` line is gone from `cargo test -p koda-cli --lib` output.

## [0.3.0] - 2026-05-03

**The bg-agent observability release.** v0.3.0 converges on “user always knows what's happening, and can always interrupt it.” Headlines: an always-on **bg-activity overlay** above the status bar (no slash command needed), a new **`BgChildActivity` engine event** that powers it (and surfaces in ACP / headless), an **Esc/Ctrl+C cancel cascade overhaul** so a single Esc reliably interrupts the master AND every bg sub-agent it spawned, and a **slash-command guard during inference** that stops `/cancel agent:1` from being silently re-routed to the model as a steer. The legacy modal `/agents` panel and the `/agents` slash command are gone—superseded by the always-on overlay. Behavioural changes are called out below.

### Behaviour change

- **`EngineEvent` enum gains a new `BgChildActivity` variant** (#1206). This is a **breaking change for downstream `match` consumers** (the enum is not `#[non_exhaustive]`)—the addition is the explicit justification for the `0.2.x → 0.3.0` minor bump per Cargo's pre-1.0 semver convention. Action for embedders: add the new arm or a `_ =>` wildcard. Future variant additions will be considered for `#[non_exhaustive]` adoption (deferred from this release per release-time audit—adding the marker now would force 9 internal `_` arms with subtle behavior implications, better as its own PR).
- **`/agents` slash command and the interactive `/agents` panel are removed** (#1210, supersedes #1191). Replaced by the always-on bg-activity overlay; `ListBackgroundTasks` (LLM-facing) and `/cancel <id>` (user-facing) cover the remaining surface. Net deletion: −1132 LoC. See `docs/src/commands.md` `/agents` section for migration notes.
- **Esc and Ctrl+C semantics formalised** (#1217). Both still cancel the current inference, but the cancel now **cascades through every bg sub-agent the master spawned** (was: only the master returned, bg agents kept running silently). Idle Esc clears the composer or interrupts bg work; idle Ctrl+C is a two-press exit (first arms, second within 1500ms exits). See `docs/src/keybindings.md` and `docs/src/tui.md`.

### Added

- **Always-on bg-activity overlay above the status bar** (#1213, supersedes #1191). Renders one row per running bg sub-agent or shell process with `🤖 name (age) · last activity`, capped at a configurable visible count with `+ N more` overflow, and a context footer line (`Esc cancel all  ·  /cancel <id>`). Updates live from `BgChildActivity` events without writing to scrollback. Decoupled from `koda-core` types—the widget takes pre-formatted rows (29 widget tests, zero engine setup).
- **`EngineEvent::BgChildActivity { task_id, spawner, kind }` event variant** (#1206). The variant carries one of three `BgChildActivityKind` values—`ToolStart { tool_name, summary }`, `ToolEnd { tool_name, success }`, `Info { message }`—emitted from inside child tool dispatch via the new `ForwardingBgSink`. Powers the overlay, surfaces in the ACP adapter, and renders sanely in headless mode. Includes 4 roundtrip tests in `engine/event.rs` and 6 fan-out tests in `engine/sink.rs`.
- **Paste-burst suppression wired into the idle event loop** (Phase A of #1186, #1189). Multi-character paste bursts now coalesce in the composer rather than firing per-keystroke handlers, eliminating the visible “type-streaming-into-the-input” effect on large pastes.

### Changed

- **Esc/Ctrl+C cancel cascade overhaul** (#1217, closes #1216). Introduces `SessionCancel`—an `Arc<RwLock<CancellationToken>>` cloneable handle—that decouples the cancel root from the `&mut session` borrow held by `run_turn`. The token cascades through `tokio_util::sync::CancellationToken::child_token()` to every bg sub-agent registered under the master, so a single Esc unwinds the whole tree. Pinned by `cancel_handle_tests` (cascade, swap, Send+Sync clone, unblock-within-ms) plus `execute_wait_unblocks_immediately_on_master_cancel` in `bg_task_tools`. The original symptom: pressing Esc during a `WaitTask` returned the master cleanly but left bg agents running until they hit their own deadlines—often minutes later, with no UI signal.
- **Banner + footer density restructure** (#1197, closes #1194 + #1195). The TUI banner is now a single line (was three) and the status bar / key-hint footer renders denser; reclaims ~3 lines of vertical real estate on standard terminals.
- **`WaitTask` tool description now discourages immediate-wait-after-spawn** (#1205, A1 of #1201). The tool docstring nudges the model toward fire-and-iterate (spawn bg, continue working, let the result auto-inject as a `Role::Tool` message on a future iteration—see #1159) rather than spawn-then-wait, which collapses the parallelism gain. Soft fix at the prompt layer; no behavioral change.
- **`ListBackgroundTasks` tool result renders as a per-task summary table** (#1215, closes #1209) instead of a JSON blob in transcripts and live TUI. Mirrors the #1162 `WaitTask` pretty-printer; raw JSON falls back through on any parse failure so we never lose content.
- **`/cancel <id>` flips the overlay icon red immediately** (#1210), before the registry observes the cancellation—was: a few hundred ms of silent staring while the inference loop noticed the cancel token. The same instant feedback applies to global Esc/Ctrl+C cancel-all (#1200/#1202).

### Removed

- **Interactive `/agents` panel and `/agents` slash command** (#1210, supersedes #1191). See **Behaviour change** above.
- **Per-event `BgChildActivity` scrollback render** (#1207, B2 of #1201). The earlier B-phase prototype (#1206) wrote each child activity event into the durable scrollback—50 dim lines per 50-tool agent. Now the always-on overlay (#1213) covers live signal, and only the post-completion `✅ … completed` Info line is committed to scrollback as the durable record.

### Fixed

- **Slash commands typed during inference no longer silently steer the model** (#1211, #1222). Inference Enter (`QueueNext`) and Ctrl+J (“later”) handlers in `tui_handlers_inference.rs` sent textarea contents straight to the engine without checking for a leading `/`. So `/cancel agent:1` typed during a `WaitTask` would arrive at the model as a raw user message—the bg agent kept running, the user got no feedback, and `📥 Next: /cancel agent:1` would render in scrollback as if it were a real steer. Both paths now consult `is_slash_command_attempt` (4 pinned classifier tests in `slash_guard_tests`) and push a visible warning instead of queueing.
- **Composer now shows a visible cursor at the current input position** (#1220, #1221). The textarea exposed a `cursor_pos(area)` API matching codex's `Renderable::cursor_pos`, but `tui_viewport::draw_viewport` never called `Frame::set_cursor_position`—ratatui's default cursor-hidden state stuck and users had no visual indicator. Worse: **CJK/IME preedit was broken** (composition rendered at screen origin, not caret) and **screen readers / magnifiers couldn't track input position** (WCAG 2.1.1 / 2.4.7). Fix mirrors codex: after rendering the textarea, call `frame.set_cursor_position((x, y))` with screen coords from `cursor_pos_with_state`. Cursor *style* (vim block vs. bar) is intentionally a follow-up.
- **`TodoWrite` no longer requires approval and is no longer blocked in Plan mode** (#1212, #1218). The tool was misclassified as `LocalMutation` alongside `Write`/`Edit`/`MemoryWrite`—`koda-core::trust` gated it as `NeedsConfirmation` in Safe and `Blocked` in Plan, breaking the very tool that's supposed to be the canonical planning surface. `TodoWrite` only mutates Koda-owned session state (the in-memory todo list), not the user's files, so it's now classified as `ReadOnly` and auto-approves in every trust mode. Tests in `trust.rs` + `tool_wiring_test.rs`, plus the `tools/mod.rs` doc table and `docs/src/tools.md`, were updated to match.
- **Per-turn `CancellationToken` now threads through `run_turn`** (#1208, #1214). The token used to be created at session-start and reused across turns, which meant a cancelled turn left a tripped token that immediately cancelled the next inference. Now each turn gets a fresh child token via `SessionCancel::child_for_turn()`, with the cascade still rooted at the session token from #1217. Pinned by `session_turn_cancel_token_stops_inference`.
- **Bg-agent completion is now persisted as `Role::Tool` keyed on the parent's `tool_call_id`** (#1159, #1193). Was: completion landed as a free-form assistant message disconnected from the originating `InvokeAgent { background: true }` call, so a follow-up “what was the result?” query couldn't find it. Now it's a proper `Role::Tool` message attached to the parent tool call, matching the foreground InvokeAgent path. +236 LoC of `db/tests.rs` coverage.
- **Ctrl+C cancel cascade for background sub-agents** (#1200, #1202). Pre-#1217 prep: ensures the master's Ctrl+C handler propagates to every bg sub-agent registered under it. Subsumed by the broader cascade overhaul in #1217 but worth its own line because it shipped first and was the reproducer for the larger fix.
- **Flaky tests in `koda_core::context`** (#1203, #1204). Two tests intermittently failed under `current_thread` runtime under macOS CI load. Switched to `multi_thread, worker_threads = 2` (matches production); 5 consecutive clean local runs documented in commit body.
- **`tui-context` / events module test merge-skew** (#1192). Restored `use super::*` in two `mod tests` blocks dropped during the parallel landings of #1189 and #1190. CI-only regression, fixed forward.

### Performance

- **Per-session context cache for `load_context`** (#1196, closes #1166 audit item A). The session-bound context assembly (sandbox config, project root, allowlist, mcp registry, etc.) used to be re-loaded from SQLite on every turn; now the per-session cache (new `db/context_cache.rs`, +203 LoC) memoizes it and invalidates surgically via `Database::clear_context_cache_for(session_id)` when the underlying rows change. **93–96% reduction** in `assemble_context` wall time per `assemble_context_bench.rs`.

### Internal

- **WaitTask + ListBackgroundTasks pretty-render wiring tests** (#1169, #1223). Closes the lone remaining cheap-to-action item from the v0.2.25 P3 audit bundle. Two ~30-line tests in `tui_render::tests` assert the live TUI dispatch actually invokes the `wait_task_format` pretty-printer for these tools—without them, a one-character typo in the dispatch (e.g. `"WaitTasks"` vs `"WaitTask"`) would silently fall through to raw-JSON dump. The other 6 P3 items in #1169 self-resolved during the carry period (5 by direct fix, 1 by deletion-via-refactor)—an excellent real-world signal that the koda-release skill's “bundle P3 + age out after 2 cycles” rule is working as intended.
- **Composer module extraction**: `slash_popup` + `history_nav` lifted from `tui_handlers_inference.rs` into `koda-cli/src/composer/` submodules (#1187, #1190). No behaviour change; pure file-hygiene split.
- **Stale doc-comment cleanups** (release-prep audit): updated references to `widgets/key_hints.rs` (deleted in #1183) and `widgets/slash_menu.rs` (deleted in #1190) inside `composer/key_hint.rs` and `widgets/shortcuts_overlay.rs`. One typo fix (`Plaiaction` → `Plain action`).

### Sub-agent audit (pre-release)

Per the koda-release skill's Phase 2, four sub-agents validated this release:

| Agent | Outcome |
|---|---|
| `code-reviewer` | 2 P1 (release-prep mechanics: version bump + CHANGELOG promote, both addressed in this PR), 2 P2 (`tui.md` slash-block doc patch — addressed; `#[non_exhaustive]` recommendation — deferred to follow-up to keep release surface minimal), 2 P3-bundle (typo + stale doc-comments — fixed inline). |
| `rust-programmer` | All 4 quality gates clean (`fmt`, `clippy --workspace --all-targets -- -D warnings`, `RUSTDOCFLAGS=-Dwarnings cargo doc`, lib tests 2098/2098). Integration `cargo test --workspace` deferred to CI per skill rule (already passed on all 20 source PRs). Tokio runtime-flavor audit clean. Cargo metadata publish-ready. |
| `security-auditor` | 🟢 Sandbox unchanged (`koda-sandbox/` diff is empty), zero new `unsafe`, zero new credentials, zero new FS/exec surface. One trust-policy reclassification (#1212) reviewed and confirmed correct. `cargo audit` deferred to CI's `Security Audit` job (passed on all source PRs). |
| `qa-expert` | 🟢 Coverage above target on every headline change (BgChildActivity 10 tests, overlay 27 tests, cancel cascade 5 tests including pre-fix repro, context cache 6 tests + bench, etc.). No flake debt, no wrongly-ignored tests. Manual smoke checklist included in release PR body. |

## [0.2.27] - 2026-04-29

**The composer-port release.** v0.2.27 lands the full 6-PR codex `bottom_pane::textarea` epic (#1116, #1175, #1178) — koda now owns its input composer end-to-end, the `ratatui-textarea` third-party dep is gone, and four user-visible features ride along: vim mode, the key-hint footer, atomic `@`-mention deletion, and masked rendering for API key entry. Two non-composer wins also ship: alt-screen mouse-mode cleanup is hardened against signal exits (#1177) and the CI bubblewrap install is no longer flaky on Azure-mirror outages (#1180).

### Added

- **`/vim` slash command** toggles vim-mode editing in the input composer (#1182, PR 3 of #1178). Insert ↔ Normal modes with `Esc`/`i`, full motion set (`h j k l`, `w b e`, `0 $`, `gg G`), edit primitives (`x dd yy p`, `dw db de`, `cc ci<delim> ca<delim>`), and undo/redo. Per-session toggle; documented in [docs/src/keybindings.md → Vim mode](https://github.com/lijunzh/koda/blob/main/docs/src/keybindings.md#vim-mode).
- **Key-hint footer** below the input composer (#1183, PR 4 of #1178). A single-line context-sensitive footer shows the relevant bindings (e.g. `Enter send · Alt+Enter newline · Tab complete`), updating based on whether the input is empty, has content, has an active dropdown, or is in vim mode.
- **Atomic `@`-mention named elements** in the composer (#1184, PR 5 of #1178). `@file.rs` now renders as a single cyan-styled element; `Backspace` deletes the whole `@mention` at once instead of character-by-character, matching codex's behavior.
- **Masked rendering for API key entry** (#1185, PR 6 of #1178). The `/key` flow now renders each character as `•` while you type, so a peer glancing at your terminal during a screen-share won't see the key. Backspace and paste behave normally; the real characters are tracked under the hood.

### Changed

- **Input composer migrated from `ratatui-textarea` to the in-tree codex port.** `koda-cli/src/composer::TextArea` now backs the chat composer, the modal wizards (login, settings, sessions, etc.), and every other input surface. The `ratatui-textarea` v0.9 dependency is dropped from `koda-cli/Cargo.toml` and `Cargo.lock` (#1181, PR 2 of #1178). User-facing behavior is preserved; the swap unlocks the four features above.
- **Alt-screen mouse-mode cleanup hardened against signal exits** (#1177). A `libc::atexit` hook now restores terminal mouse mode on `SIGTERM`, `SIGHUP`, and unexpected `std::process::exit()` paths, so the terminal no longer stays in mouse-capture mode after a non-graceful koda exit. Native click-and-drag text selection is also no longer broken during a healthy koda session (we now use scoped capture, not `EnableMouseCapture`). Resolves #1176.

### Fixed

- **CI bubblewrap install flakes against the Azure Ubuntu mirror are now retried** (#1180). The sandbox-test job no longer fails the entire build when `apt-get install bubblewrap` hits a transient mirror timeout.

### Internal — codex textarea port foundation (#1116, #1175, #1178)

Foundation work for swapping `ratatui-textarea` (third-party, MIT) for a
port of codex's `bottom_pane::textarea` module. PR 1 of 6 in the staged
epic; the user-visible swap and feature wins above are PRs 2-6.

- New `koda-cli/src/composer/` module tree at codex SHA
  `d55479488e125ef7a0a8584505d839a22eaf6204` (verified at parity with
  codex HEAD `35aaa5d9fc` — zero diff across all six ported files):
  - `key_hint.rs` (verbatim vendor, 285 LoC, 9 tests)
  - `paste_burst.rs` (verbatim vendor, ~430 LoC, 5 tests)
  - `text_element.rs` (reduced port, ~155 LoC, 4 tests)
  - `wrapping.rs` (reduced port, 145 LoC)
  - `keymap.rs` (koda-OWNED policy layer, ~510 LoC, 4 tests)
  - `textarea.rs` (verbatim vendor with adaptations, 3,503 LoC, 53 tests)
- Test gain: +75 tests in the composer suite (cumulative across stages),
  including +18 vim-mode coverage from the HEAD-aligned re-port.
- Quality gate: full koda-cli lib suite at **572/572 passing**, full
  workspace at **2,349/2,349 passing**, zero regressions.
- Provenance: see file headers for SHA anchor + adaptation lists.
  Future codex syncs are 3-way merges with `d55479488` as the upstream
  base. Two follow-ups remain (filed as #1186 image paste wiring, #1187
  composer module extraction).

### Internal — release-time polish (#1174)

- Knocked off 3 of 7 P3 items from the v0.2.25 audit bundle (#1169):
  no user-visible change, just opportunistic cleanups landing in the
  release-prep window per the koda-release skill's audit-dust rule.

## [0.2.26] - 2026-04-29

The RFC #1167 release. `/export` is gone; `/debug-bundle` takes its
place with a richer self-contained `.zip` artifact (conversation,
raw messages, metadata, allowlist-filtered env, and per-process
tracing logs). Panic-hook breadcrumbs make the bundled logs
self-correlating. Net workspace deletion across the three landing
PRs: **−677 LoC** — the new feature is smaller than the code it
replaces.

### Behaviour change — `/export` removed, `/debug-bundle` is the export path

- **`/export` and the `transcript.rs` module are gone.** Any user
  workflow that relied on `/export <file.md>` to dump a session
  transcript must switch to `/debug-bundle`. The new artifact is a
  `.zip` (not a `.md`) and contains the conversation rendered via the
  same `history_render` pipeline as the live TUI — byte-for-byte
  identical to what was on screen. See
  [`commands.md#debug-bundle`](./docs/src/commands.md#debug-bundle)
  for the full bundle layout, env-var redaction policy, and usage
  examples. (RFC #1167 — PR δ — #1172)
- **`KODA_TRANSCRIPT_HYPERLINKS` and `KODA_EXPORT_VERBOSE` env vars
  are gone.** Both controlled `/export` formatting; setting them is
  now a silent no-op. Remove them from your shell rc files.
  Documented under `### Removed` below.

### Added

- **`/debug-bundle` slash command** — writes a self-contained `.zip`
  to `~/.config/koda/debug-bundles/` capturing everything a debugger
  (human or LLM) needs to reason about a session: `conversation.md`
  (rendered via `history_render` — same as the live TUI),
  `messages.json` (raw DB rows), `metadata.json` (session/runtime
  context), `env.txt` (allowlist-filtered env vars, credentials
  length-redacted), and `logs/` (full per-process tracing log + panic
  log if any). Format chosen for random-access reads (LLM debugging
  poke-one-file workflows are O(file) instead of O(bundle)) and broad
  cross-platform UX. Replaces the legacy `/export` command (see
  Removed below) per RFC #1167. (#1167 — PR α)

### Changed

- **Panic hook now emits a `tracing::error!` breadcrumb** before
  writing `panic.log`. The breadcrumb — a single-line
  `thread '<name>' panicked at <location>: <message>` mirroring the
  rustc default format — lands in the per-process tracing log
  (`koda-{PID}.log`). When both files end up in a `/debug-bundle`,
  the panic is now correlatable with the surrounding tracing context
  via wall-clock timestamp, instead of sitting in `panic.log`
  isolated from the events leading up to it. (RFC #1167 — PR β)

### Removed

- **`/export` slash command and the entire `transcript.rs` module**
  (RFC #1167 — PR δ). `/debug-bundle` is now the only path for
  exporting session content. `conversation.md` inside the bundle is
  rendered via `history_render` — the same pipeline the live TUI
  uses — eliminating the divergence that motivated the v0.2.21–
  v0.2.24 audit cycle (#1162, #1164, #1165). Net deletion: ~1700 LoC
  (`transcript.rs` 1712 lines + handler + helpers + tests − small
  follow-on additions). The `/debug-bundle` success message now also
  surfaces `~/.config/koda/logs/latest` for raw-log discoverability
  (replacing the originally-planned dedicated `/logs` slash command;
  YAGNI).
- **Env vars `KODA_TRANSCRIPT_HYPERLINKS` and `KODA_EXPORT_VERBOSE`**
  removed alongside `/export`. Both controlled formatting of the
  removed transcript exporter. Setting either is now a silent no-op.
  Migration: remove from shell rc files; `/debug-bundle` has no
  equivalent flags because its output is structured (zip + JSON +
  Markdown) rather than a single concatenated stream.

## [0.2.25] - 2026-04-30

Background-tasks UX release. 5 PRs since v0.2.24 reshape `WaitTask` into
an atomic multi-task gather (#1161), polish the multi-sub-agent UX with
a status-bar pill and verbose-export escape hatch (#1160), and fix
three user-reported rendering regressions where multi-task `WaitTask`
results dumped raw JSON instead of pretty-printed per-task summaries
(#1162, #1164, #1165). The shared formatter primitives now live in a
single `wait_task_format` module so the live TUI, resumed history, and
`/export` transcript all render identically.

### Behaviour change — `WaitTask` schema is now multi-task

- **`WaitTask` request shape changed** from `{"task_id": "agent:1"}`
  to `{"task_ids": ["agent:1", "agent:2", ...]}` (#1157, PR #1161).
  The response shape changed correspondingly to a `{tasks: [...],
  summary: {...}}` envelope with per-task `status` and error
  isolation — a failure in one task no longer fails the whole call.
  This is **breaking for any system prompt, skill, or external
  agent that hardcoded the v0.2.24 single-task shape**. Single-task
  waits still work; the array just has length 1. Full schema and
  migration notes in [tools.md](./docs/src/tools.md#waittask).

### Behaviour change — sub-agent "started" message format

- **Sub-agent started messages now use `agent:N` instead of `task N`**
  (#1158, PR #1160). The model uses these IDs as-is when constructing
  `WaitTask({task_ids: ["agent:1"]})` calls, so the prefix matches
  what `WaitTask` consumes. This is observable in the transcript and
  in the LLM-facing dispatch result string.

### Added

- **Atomic multi-task `WaitTask`** (#1157, PR #1161). One tool call
  can now gather results for any number of background tasks in
  parallel, with per-task timeout, per-task error isolation, and a
  summary tally (success / failed / timeout / cancelled / forbidden
  / not_found). Replaces the previous one-task-at-a-time wait pattern
  that forced the model to round-trip per task.
- **Multi-sub-agent UX polish** (#1158, PR #1160). New status-bar pill
  shows live counts of running/waiting background agents at a glance.
  Per-iteration heartbeat lines (`Running (Nx)`) are now suppressed
  in `/export` output by default, focusing transcripts on terminal
  task outcomes. Set `KODA_EXPORT_VERBOSE=1` to restore the old
  verbose behaviour when debugging heartbeat aggregation — see
  [configuration.md](./docs/src/configuration.md#display).
- **`### WaitTask` reference subsection in `tools.md`** documenting
  the new request/response schema, per-task status values, error
  isolation semantics, and v0.2.24 → v0.2.25 migration. Promotes
  what was previously only in the model-facing tool description into
  the user-facing reference.
- **Shared `wait_task_format` module** (#1163 follow-up, PR #1165).
  Three render surfaces (live TUI, resumed history, transcript export)
  now share a single source of truth for status icons, preview-line
  extraction, and per-task summary formatting. Future status values
  added to one place light up everywhere automatically.

### Fixed

- **`WaitTask` multi-task results no longer render as raw JSON**
  (#1157 follow-up, PR #1162). The transcript exporter previously
  dumped the entire `{tasks: [...], summary: {...}}` envelope
  verbatim instead of pretty-printing per-task summaries. Now
  renders as a structured per-task list with status icons, agent
  names, and preview lines.
- **`tool_id_to_name` mapping survives Gemini's per-turn tool ID
  reuse** (#1164). Gemini reuses the same tool_call_id across
  multiple turns within a session, which collided with the
  exporter's id→name map and caused later turns to mis-render the
  tool name. The map is now built incrementally per-turn rather
  than session-wide.
- **Live TUI and resumed history render `WaitTask` identically to
  `/export`** (#1163 follow-up-2, PR #1165). Two more rendering
  surfaces had been dumping raw JSON; both now route through the
  shared `wait_task_format::try_render_wait_task_lines` primitive
  introduced in this release. The same id-collision fix from
  #1164 was applied to `history_render` so resumed sessions also
  benefit.

## [0.2.24] - 2026-04-29

Reliability + observability release. 10 commits since v0.2.23 covering:
a safety reintroduction for sub-agents (a 30-turn ceiling with a
gemini-pattern grace turn brings back bounded execution after v0.2.23
removed the hard cap), a new forensic panic-log feature for crash
diagnosis, two TUI hot-loop perf improvements (frame coalescing and
bounded event draining), a startup memory-load fix, security
hardening on the new panic-log file mode, and continued pre-1.0 API
hardening on `koda-core/bg_agent` types.

### Behaviour change — sub-agent execution is bounded again

- **Sub-agents now cap at 30 turns with a grace turn** (#1135, PR
  #1153). v0.2.23 removed `MAX_SUB_AGENT_ITERATIONS` based on the
  reasoning that modern models terminate cleanly. Real usage showed
  read-only explorer agents could spin for 100+ seconds on broad
  prompts before the model decided to stop, with no user feedback in
  the TUI. The fix matches gemini-cli's pattern: a soft 30-turn cap,
  then one **grace turn** where the model is told "you've hit the
  limit, summarize and stop" before the loop is forcibly terminated.
  Tool calls dropped during the grace turn are reported back to the
  parent agent (and surfaced in the transcript) via a
  `[max_turns reached: ...]` marker so the parent can decide whether
  to retry with a narrower scope. **If you customised sub-agent
  prompts based on v0.2.23's no-cap messaging, your agents will now
  be bounded again** — the mechanism differs (soft cap + grace turn
  vs. hard ceiling), the practical effect is similar.

### Added

- **Forensic panic log** (#1122, PR #1152). Panics now write a
  structured backtrace record to `~/.config/koda/logs/panic.log`,
  including ISO-8601 timestamp, koda version, panic message, file
  and line, and the captured backtrace (when `RUST_BACKTRACE=1` or
  `=full`). The hook is panic-in-panic safe (in-memory buffering
  before write, all I/O failures swallowed) and rotates at 5 MiB
  with 3 generations kept. Bounded disk growth even under
  deterministic crash loops. New `troubleshooting.md` mdBook page
  documents the location and usage.
- **`#[non_exhaustive]` on `BgTaskSnapshot` and `BgAgentResult`**
  (#1130, PR #1155). Future fields (e.g. token usage, parent task
  id, daemon-side metadata) can be added without it being a
  breaking change. Both structs are constructed only inside
  `koda-core`, so the attribute imposes zero friction on consumers
  — they only read fields. Pre-1.0 hardening ahead of the daemon
  epic (#1150).
- **`#[must_use]` on snapshot, result, and outcome types** —
  `BgTaskSnapshot`, `BgAgentResult`, `CancelOutcome`, `WaitOutcome`
  (#1130, PR #1155). Each carries dispatch-layer-relevant
  information; silently dropping any of them is almost always a
  bug. Free safety lint with no behavioural change.
- **`koda-sandbox` crates.io category `concurrency`** (#1130, PR
  #1155). The sandbox supervises concurrent tool execution and
  sub-agent spawn, so the category is a genuine fit. Improves
  discoverability without category-stuffing.

### Fixed

- **`CLAUDE.md` no longer loads twice on startup** (#1136, PR #1151).
  Previously the agent loaded `CLAUDE.md` once during `KodaAgent::new()`
  and then again when `rebuild_system_prompt()` ran on first turn,
  producing duplicate `"Loaded N tokens from CLAUDE.md"` log lines
  and unnecessary disk I/O. Loaded memory is now cached on the
  agent and reused.

### Performance

- **Coalesced TUI draws via frame scheduler** (#1138, PR #1143).
  The inference loop previously called `terminal.draw()` on every
  ui-event arm, leading to redundant renders when events arrived
  in bursts. A new `FrameRequester` schedules a single draw per
  frame interval (60Hz default), measurably reducing CPU on
  streaming turns without sacrificing responsiveness. Eight
  `start_paused = true` tokio tests verify the scheduling logic
  deterministically.
- **Bounded drain + round-robin select fairness in TUI loop**
  (#1137 / #1139, PR #1142). Previously the inference loop drained
  every available event with an unbounded `while let Ok(_) =
  try_recv()`, which under sustained sub-agent fan-out could
  starve crossterm input (mouse-escape mis-framing per #540). The
  drain is now capped at 64 per turn and the `tokio::select!` arm
  priority rotates each iteration so no producer can monopolise
  the loop.

### Security

- **`~/.config/koda/logs/` and `panic.log` written with 0o600 / 0o700
  on Unix** (release-time defense-in-depth from the security
  audit). Backtraces can transitively contain formatted secrets
  (e.g. `panic!("auth: {key}")`); the new panic-log feature is now
  unreadable to other local users on a shared host. Windows
  inherits ACLs from the parent directory (the desired behaviour).
  Best-effort — silently no-op on systems that don't support the
  permission bits.

### Tests / CI

- **`PersistingSink` integration coverage** (#1129, PR #1154). 10
  multi-thread integration tests covering the full sink-routing
  contract: tool-call persistence, sub-agent trace folding, error
  propagation, drop semantics. Closes the test gap from #1112's
  rapid v0.2.23 landing.
- **Regression test for `read_timeout` auto-retry on silent SSE**
  (#1134). Confirms the v0.2.23 timeout fix (#1119) actually
  retries through `try_with_rate_limit` rather than hard-failing
  the turn, using a fake server that goes silent and resumes.
- **Regression test for panic-hook TTY restore + chaining** (#1133).
  Verifies the v0.2.23 panic hook (#1124) restores terminal state
  AND chains to the previously-installed hook exactly once,
  preventing both TTY corruption and double-handling. Refactors
  `install_panic_hook` to take the restore callback as a parameter
  for testability.
- **Coverage workflow treats checkout / runner failures as infra
  flakes** (#1132). The post-merge coverage job now distinguishes
  "infrastructure broke" from "coverage actually regressed" — no
  more bogus issue-filing on transient runner failures.

### Notes

- **`#[non_exhaustive]` deliberately NOT applied to `AgentStatus`,
  `CancelOutcome`, `WaitOutcome`** (#1130, PR #1155). The audit's
  blanket recommendation didn't account for `koda-cli` exhaustively
  matching these enums in three rendering / dispatch paths — a
  missed-variant compile error there is a *feature*, not a wart.
  Attaching `#[non_exhaustive]` would have downgraded those checks
  to wildcards and silently hidden bugs the next time we add a
  status variant.
- **`KodaAgent` deliberately NOT marked `#[non_exhaustive]`** even
  though a new `pub semantic_memory` field was added in #1136. The
  release-time code review flagged this as a P2 consistency item;
  the cost-benefit analysis was: 3 integration test fixtures
  construct `KodaAgent` via struct literal (lightweight, no
  `KodaConfig` plumbing), and `koda-core` is documented as
  internal-pre-1.0 in `koda-core/README.md`, so the protection
  has no real consumers today. Revisit when `koda-core` stabilises
  for external use.

## [0.2.23] - 2026-04-29

Feature + reliability release. 12 commits since v0.2.22 covering: a
behavioural shift for sub-agents (the 20-iteration safety cap is gone
— see DESIGN.md P3), two TUI quality-of-life features (persistent cwd
in the status bar, terminal-restoring panic hook), richer transcript
exports (sub-agent traces now persist and fold under their parent
`InvokeAgent` call), an inference reliability fix (longer SSE
read-timeout plus auto-retry on transient network errors), and a
dependency cleanup that removes 16 transitive crates and bumps MSRV
to Rust 1.88.

### Breaking (koda-core internals)

> `koda-core` is an internal crate published to support the `koda-cli`
> binary; its public API is not stable pre-1.0. See
> `koda-core/README.md` for the stability statement. The CLI itself
> (`koda` binary, `/commands`, TUI keybindings, config schema) has no
> breaking changes in this release.

- **Removed `pub const MAX_SUB_AGENT_ITERATIONS`** from `koda-core`
  (#1127, closes #1110). The 20-iteration ceiling on sub-agent loops
  is gone. Termination is now driven by the model (clean stop, no
  tool calls), `LoopDetector` (consecutive identical calls → feedback
  → hard stop), parent cancellation, or context exhaustion — the same
  set of mechanisms Codex and Zed rely on. Per `DESIGN.md` P3 ("Build
  for the world six months from now"), the cap was redundant
  scaffolding for a model weakness P3 explicitly says not to
  compensate for.
- **`AgentStatus::Running.iter` widened `u8` → `u32`** in
  `koda-core/src/bg_agent.rs` (#1127). With the cap gone, a
  meandering weak model could plausibly exceed `u8::MAX` before
  context exhaustion; silent wraparound would mislead the TUI status
  bar.
- **`WAIT_TASK_DEFAULT_TIMEOUT_SECS` bumped 30 → 60** seconds (#1127,
  closes #1106). Sub-agent inference rounds take real time; the
  default should mean "I'm willing to wait this long," not "check
  back quickly."
- **MSRV bumped Rust 1.87 → 1.88** (#1118). Required by the dependency
  cleanup; also unblocks `time 0.3.47` (RUSTSEC-2026-0009).

### Added

- **Persistent cwd in the TUI status bar** (#1117, #1105). The status
  bar now shows the current working directory, with `$HOME`
  substituted as `~` and the path right-truncated at segment
  boundaries to fit the available space. Live-updates on terminal
  resize. New `format_cwd_compact` helper covered by 9 unit tests.
- **Sub-agent traces persist and fold in transcript exports** (#1112,
  partial #1108). Engine `SessionEvent`s and sub-agent traces are
  now persisted to the session DB via the new `PersistingSink`. On
  `/export`, sub-agent invocations render nested under the parent
  `InvokeAgent` tool result, so multi-turn delegation is auditable
  in the exported markdown. Re-exporting an old session also
  reflects the hierarchy.

### Changed

- **Sub-agents now trust the model** (#1127, closes #1110, #1106).
  See the Breaking section for the mechanics. The TUI iteration
  display drops the `/20` denominator. The `LoopDetector` hard-stop
  message gains a "consider switching to a stronger model" hint —
  the one place we have a smoking-gun signal that the model (not
  the task) is the problem. The `InvokeAgent` tool description gains
  one line steering read-only work to `explore` (faster, cheaper,
  no isolated workspace) and writes to `task`.
- **`WaitTask` description nudge** (#1127, closes #1106): prefer
  120–300 s for sub-agent waits, call sparingly.

### Fixed

- **Inference: longer SSE read-timeout + auto-retry on transient
  network errors** (#1121). Bumped `reqwest::read_timeout` 180s →
  300s to accommodate slow reasoning models (Gemini 3.x Pro,
  MiniMax, etc.) that can silently buffer on a single SSE chunk for
  minutes. Wrapped the inference call in `try_with_rate_limit` so
  transient timeouts and connection resets retry up to 5 times with
  exponential backoff (`is_network_transient_error` predicate covers
  "operation timed out", "connection reset", "broken pipe", and
  related substrings). Mutually exclusive with the existing
  rate-limit / context-overflow / image-rejection retry paths.
- **TUI restores terminal on panic** (#1120). Installed a custom
  panic hook (modeled on `codex-rs/tui/src/tui.rs`) that disables
  raw mode, releases mouse capture, and exits the alternate screen
  before chaining to the original hook. Crashes no longer leave the
  shell in an unusable state requiring `reset`.
- **Transcript export surfaces tool name + args + call\_id** (#1111,
  partial #1108). Pre-fix, `/export` markdown showed only the
  tool's text result without identifying which tool was called or
  with what arguments. Now each tool block is properly headered.

### Internal

- **Refactor `tool_header`**: unify `detail_spans` and `detail_text`
  via a single `ToolCallSummary` source of truth (#1107). Eliminates
  the per-tool drift that contributed to #1099. Pure refactor, no
  behaviour change.
- **Test infrastructure hardening** (#1109, #1114). 37 files updated
  to: (a) replace `unsafe { std::env::set_var }` in tests with
  dependency-injection helpers (`stage2_binary_from`,
  `set_worker_binary_for_tests`); (b) add `#[tokio::test(flavor =
  "multi_thread")]` to every test that exercises code containing
  `tokio::spawn` (the default `current_thread` flavor can deadlock
  spawned tasks under macOS CI load); (c) eliminate the last
  polling-sleep in the sandbox tests. Net `unsafe` count in repo
  went down. New CI lint `scripts/check_tokio_test_flavor.py`
  prevents regressions.
- **Bundle v0.2.22 P3 release-polish items** (#1115, closes #1104).
  Worktree/submodule-aware `.git/config` skip in bwrap (covers a
  ClonefileProvider edge case); plus four small doc/test polish
  items.
- **chore(deps)**: remove 5 dead direct deps (−16 transitive crates)
  + bump MSRV to 1.88 (#1118). Smaller supply-chain surface.
- **ci(deps)**: bump `taiki-e/install-action` 2.75.19 → 2.75.25
  (#1126).

## [0.2.22] - 2026-04-28

Patch release. 8 bug-fix commits since v0.2.21, no new features, no public
API changes. Highlights: a sub-agent loop-spin bug that was burning ~20×
the LLM calls per multi-turn invocation, the matching TUI rendering bug
that hid it, a Linux sandbox TOCTOU window on `.git/config`, and four
smaller correctness fixes (Gemini schema, prompt-builder discovery,
`List` tool header, ClonefileProvider `$TMPDIR` fallback).

### Security

- **SEC-002 — sandbox now pre-creates `.git/config` to close TOCTOU
  window** (#1092). On Linux (bwrap backend), `apply_git_config_deny`
  previously skipped the `--ro-bind` of `.git/config` if the file did
  not exist at sandbox-build time. A child process inside the sandbox
  could then race to create the file before the deny took effect, and
  inject `core.fsmonitor = <cmd>` for later host-side execution. Fix
  unconditionally pre-creates `.git/hooks/` and `.git/config` (empty
  file, mtime-preserving on existing repos) before binding them
  read-only, so the deny applies regardless of repo state. Brings the
  bwrap backend to parity with Seatbelt's SBPL deny rules (which
  already covered non-existent paths). Regression test
  `git_config_deny_pre_creates_for_non_git_dir_to_close_toctou` pins
  the contract.

### Fixed

- **Sub-agents no longer spin on the same tool call until the
  iteration cap** (#1102, closes #1101). `sub_agent_dispatch` inserted
  assistant tool-call rows into the session DB but never called
  `mark_message_complete`. `load_context` filters
  `(role = 'assistant' AND completed_at IS NULL)` rows, so every loop
  iteration the sub-agent's effective context collapsed back to
  `[system, user]`; `prune_mismatched_tool_calls` then dropped the
  orphaned tool-result rows. The model re-issued the same tool call
  every iteration until hitting `MAX_SUB_AGENT_ITERATIONS = 20`,
  burning ~20× the intended LLM calls. Affected every multi-turn
  sub-agent (`explore`, `plan`, `verify`, `task`, all user-defined
  sub-agents, all background `Task` agents). One-line fix mirrors
  the parent inference loop's pattern at
  `inference.rs::mark_message_complete`. Regression test
  `sub_agent_marks_assistant_messages_complete_so_loop_progresses`.
- **TUI tool headers now show the actual file path, not always `.`**
  (#1099). The renderer in `koda-cli/src/tool_header.rs` looked up
  the wrong key in the tool-call args JSON, so `Read`, `List`,
  `Grep`, `Glob`, and friends always displayed `● List .` regardless
  of what path the model passed. Made debugging agent behavior
  effectively impossible — the loop-spin bug fixed in #1102 was
  invisible behind this for 8 days because every iteration's `List
  /Users/lijun/repo` rendered identically as `● List .`. Fix maps
  each tool's actual dispatch key to the header. Regression test
  `path_bearing_tools_render_actual_dispatch_key`.
- **Built-in sub-agents now appear in the system prompt** (#1098).
  The prompt builder called the wrong discovery function, listing
  user-installed agents but omitting `explore`, `plan`, `verify`,
  `task`. Result: the model could see them in `/agents` output but
  refused to call them with "No sub-agents are configured." Fix
  routes both surfaces through `discover_all_agents`, which also
  filters reserved names (`koda`, `default`) to prevent
  self-delegation. Regression tests
  `built_in_agents_appear_in_prompt_with_no_installed_agents` and
  `task_is_general_purpose_subagent_and_main_agent_is_hidden`.
- **Gemini provider sends tool parameters under
  `parametersJsonSchema`, not `parameters`** (#1097). Gemini's
  function-declaration schema rejects `additionalProperties` under
  the `parameters` key but accepts the full JSON Schema vocabulary
  under `parametersJsonSchema`. Pre-fix: every Gemini tool call
  returned HTTP 400 `Unknown name "additionalProperties"`. Affected
  all Gemini-family models. Regression test
  `function_declaration_serializes_under_parameters_json_schema`.
- **`List` tool output starts with a `Listing: <path>` header**
  (#1096, closes #1094). Empty-directory listings previously
  produced a bare `(empty directory)` string with no path context,
  and capped listings dropped the header too. Now every `List`
  result begins with the resolved directory path, matching
  `Read`/`Grep` behavior. Four regression tests in `file_tools.rs`.
- **`ClonefileProvider` falls back to `$TMPDIR` when
  `project_root == $HOME`** (#1095, closes #1093). `clonefile(2)`
  returns `EPERM` when the destination is a descendant of the
  source. The default `clones_root` lives at
  `$HOME/.koda/clones/<hash>/`, so running `koda` from `$HOME`
  meant every `provision()` failed and sub-agents with write tools
  could not be dispatched at all. Fix detects the recursion via a
  new `choose_clones_root` helper and falls back to
  `$TMPDIR/koda-clones/<hash>/`; if both candidates would land
  inside `project_root`, returns `Err` so `pick_write_provider`
  falls back to `GitWorktreeProvider`. Five boundary-class
  regression tests.
- **`bg_agent_iter_counter_advances_via_status_channel` test pinned
  to `multi_thread` runtime** (#1091, closes #1090). The default
  `current_thread` tokio flavor only progresses spawned tasks when
  the test task explicitly yields; on macOS CI runners under load
  this caused the test to time out at 5s polling deadline despite
  the dispatch path being fully synchronous. Production runs on
  `multi_thread`; tests now match. Diagnostic panic was added that
  dumps the events vector + final snapshot on failure, so any
  future regression in this area is actionable instantly.

## [0.2.21] - 2026-04-27

### Security

- **SEC-001 — git-deny rules now actually win SBPL resolution** (#1086).
  PR #1073 emitted `deny file-write*` rules for `.git/config` and
  `.git/hooks/` BEFORE the policy overlay's `allow file-write* (subpath ROOT)`.
  Because SBPL is last-match-wins, the cascade `allow → deny → allow`
  silently re-permitted writes — the protection in #1073 was dead code.
  Fix seeds `policy.fs.deny_write_within_allow` so the denies are emitted
  AFTER `allow_write` in both backends (Seatbelt and bwrap), making the
  protection enforce as documented. Caught during release audit.
- **Sandbox: closed git-config + git-hooks escape vectors** (#1073, #1086).
  When `allow_git_config = false` (the default), writes to `.git/config`
  (blocks `git config core.fsmonitor <cmd>`) and `.git/hooks/*` (blocks
  direct hook placement) are now denied across both Seatbelt (macOS) and
  bwrap (Linux) backends.

### Added

- **`EngineEvent::TodoUpdate { items, diff }`** (#1080). The engine now
  emits a structured event whenever the session task list changes,
  carrying both the full list and the per-task diff. Replaces the
  previous system-prompt injection mechanism.
- **`EngineEvent::BgTaskUpdate { task_id, spawner, status }`** (#1078).
  Background sub-agent status changes now flow through the engine's
  event stream instead of a separate side channel.
- **`koda_core::provider_catalog` module** (#1084). Static lookup tables
  for `ProviderType` and `ProviderMeta` extracted from `config.rs` for
  better cohesion.
- **`koda_core::bg_agent::BgStatusEmitter`** (#1078). Public type for
  routing background task status updates through the engine.
- **`koda_core::tools::todo::{TodoChange, TodoDiff, TodoWriteOutcome}`**
  (#1080). New public types describing structured `TodoWrite` results.
- **Max-1-in-progress validation for TodoWrite** (#1080). The tool now
  rejects task lists with more than one in-progress item, enforcing the
  single-focus invariant promised by the user-facing prompt.

### Changed

- **`koda_core::tools::todo::todo_write` return type**
  `Result<String>` → `Result<TodoWriteOutcome>` (#1080). Direct callers
  of `koda-core` need to update their call sites; the CLI consumes via
  the engine and is unaffected.
- **Progress tracking is now event-driven, not prompt-injected** (#1080,
  #1081). `TodoWrite` is the canonical mechanism for task tracking;
  the engine emits `TodoUpdate` events to interested observers (the
  TUI, sub-agent callers). System prompt no longer carries progress
  text, which made compaction smarter and removed a class of subtle
  drift bugs.

### Removed

- **`koda_core::progress` module** (#1081). The pre-#1077 architecture
  injected progress summaries directly into the system prompt; this is
  now handled via `EngineEvent::TodoUpdate`. The module and its
  `track_progress` / `get_progress_summary` helpers are gone.
- **`koda_core::tools::todo::get_todo_section`** (#1080). No longer
  needed; consumers receive todo state via `TodoUpdate` events.
- **`insta` dev-dependency** (#1071). Snapshot tests rewritten as
  `assert_eq!` to drop a heavyweight dev dep; the `similar` crate is
  unified at 3.x across the workspace.

### Fixed

- **`List` tool results were never being microcompacted** (#1085). The
  `COMPACTABLE_TOOLS` constant carried both PascalCase and snake_case
  spellings, but lookups happened against canonicalized names that had
  already been normalized to PascalCase — so the snake_case entries
  were dead and the PascalCase `List` happened to be missing. Fix
  canonicalizes at lookup and drops the dual-case anti-pattern; adds a
  drift guard test to prevent recurrence.
- **P3 polish bundle for #1045** (#1070). Doc-test comments,
  `bg_agent.subscribe` correctness, QA-001 iteration test.

### CI / Internal

- **Fail-fast release test matrix** (#1069). macOS test job is
  cancelled when the Ubuntu job fails first, cutting feedback latency
  on broken PRs from ~25min to ~10min.
- **Architecture audit reflected in DESIGN.md** (#1075, #1079).
  Documentation rewritten to match the actual implementation post-#1077;
  no behavioral change.

## [0.2.20] - 2026-04-26

### Added

- **Live iteration counter in background agent status** (#1058) — `/agents`
  and the status-bar pill now show `▶ Running (iter N/20)` as background
  sub-agents progress through inference iterations, instead of always showing
  a flat `▶ Running`.

### Removed

- **`TodoRead` tool removed** — the session task list is write-only;
  `TodoWrite` is the only task-tracking tool. The model sees `TodoWrite`
  only, removing a redundant read path.
- **`session_id` parameter removed from `InvokeAgent` tool schema** (#1056).
  Sub-agent sessions are always freshly created; the parameter was never
  honoured and caused model hallucination.
- **`koda_core::approval` re-export shim deleted**. Downstream code should
  use `koda_core::trust` directly (`TrustMode`, `check_tool`, etc.).
- **Speculative dead wire-protocol types removed** from `EngineCommand`:
  variants `UserPrompt`, `SlashCommand(SlashCommand)`, `Quit`; structs
  `ImageAttachment` and `SlashCommand`. All were `#[allow(dead_code)]` with
  zero consumers.

### Fixed

- **B19 child-trust regression** (#1022) — child trust mode is now clamped
  to the parent's *runtime* mode (e.g. after `/safe`), not the startup
  config mode. Switching to `/safe` mid-session now correctly prevents
  sub-agents from inheriting the original, wider trust level.
- **RUSTSEC-2026-0097 release-gate expanded** (#1050) — the CI grep that
  verifies the `rand` unsoundness suppression now covers all workspace
  `src/` directories (`koda-cli`, `koda-core`, `koda-sandbox`), not just
  `koda-cli/src/`.

### Internal

- `once_cell` dep removed from `koda-cli`; replaced with
  `std::sync::LazyLock` (stable since Rust 1.80).
- `repl.rs` deleted (−965 LOC); slash-command parse+dispatch folded into a
  single `match` in `tui_commands.rs`. Adding a slash command now requires
  one edit instead of four.
- `koda-sandbox/Cargo.toml` now inherits `homepage`, `authors`, `readme`,
  and gains `keywords`/`categories` for crates.io discoverability.
- RUSTSEC-2026-0097 suppression carries a tracking issue (#1050), an
  exposure rationale, and an exit condition (tungstenite ≥ 0.30).

## [0.2.19] - 2026-04-26

Infrastructure release. Fixes the crates.io publish pipeline that was
broke in v0.2.18, and supersedes that release. No API or behaviour changes.

> **v0.2.18 note:** the GitHub Release binaries for v0.2.18 are correct and
> usable, but `koda-core` and `koda-cli` were never published to crates.io
> (`cargo publish` died because `koda-sandbox` lacked a `version` field).
> v0.2.18 has been marked pre-release on GitHub to avoid confusion.
> `cargo install koda-cli` will install v0.2.19.

### Fixed

- **`koda-sandbox` missing `version` in `koda-core` dependency caused
  `cargo publish` to fail** (#1052). `koda-core/Cargo.toml` declared
  `koda-sandbox = { path = "../koda-sandbox" }` with no `version`. When
  cargo publishes and strips `path`, it has no constraint to substitute and
  rejects the manifest outright. Fixed by:
  1. Removing `publish = false` from `koda-sandbox/Cargo.toml` — the crate
     is now a first-class published workspace member.
  2. Bumping `koda-sandbox` from `0.1.0` to match the workspace version
     (`0.2.19`) so all three crates are versioned in lockstep.
  3. Adding `version = "0.2.19"` to the `koda-sandbox` dep in
     `koda-core/Cargo.toml`.
  4. Expanding `release.yml` `verify-version` to check `koda-sandbox`
     alongside `koda-core` and `koda-cli`.
  5. Prepending a `Publish koda-sandbox` + sparse-index-wait step to the
     `publish` job so the dep is in the registry before `koda-core` resolves
     it.

## [0.2.18] - 2026-04-26

Large architectural release with two main threads: a full kernel-sandbox
overhual (`koda-sandbox` crate) and a comprehensive background sub-agent
hardening pass (22 lifecycle fixes). Also ships the background-task management
UI and three new LLM meta-tools.

### Added

- **Background task system — Layer 0: `AgentStatus` + watch channel + per-task
  cancel** (#996, #1041). `BgAgentRegistry` now tracks running sub-agents
  with a typed `AgentStatus` enum (`Running`, `Completed`, `Failed`,
  `Cancelled`, `TimedOut`) broadcast over a `tokio::sync::watch` channel.
  Every agent gets an individual cancel token so the parent can terminate a
  specific task without killing siblings.

- **Background task system — Layer 1: `/agents` and `/cancel` slash
  commands** (#996, #1042). `/agents` renders a live table of all background
  tasks in the TUI. `/cancel <id>` accepts both `agent:N` and `process:N`
  prefixed forms and routes to the right registry. Bare numeric
  (`/cancel 7`) aliases to `agent:7` for back-compat. Process status spans
  use their own palette (`Running` / `Killed` / `Exited (code)`).

- **Background task system — Layer 2: `ListBackgroundTasks`, `CancelTask`,
  `WaitTask` LLM tools** (#996, #1043). Three new model-callable meta-tools
  giving the LLM first-class access to the task registry. `WaitTask` polls
  up to 300 s and returns a typed payload (`status`, `output_preview`).
  Caller-scoping is enforced: a sub-agent cannot see or cancel a sibling's
  tasks; the TUI (human operator) is unscoped and sees everything.

- **Background task system — unified TUI surface + meta-tool wiring** (#996,
  #1044, Phase F+G). `/agents` and `/cancel` now cover *all* background
  tasks (sub-agents + shell processes) in one unified table. `ListBackgroundTasks`,
  `CancelTask`, and `WaitTask` are promoted to `skill_scope::META_TOOLS`
  alongside `ActivateSkill` / `InvokeAgent` / `AskUser` — skill-scoped
  agents can manage their own background work without re-listing the tools.

- **`koda-sandbox` crate extracted** (#934, #984). All kernel-sandbox
  machinery lifted from `koda-core` into an independent `koda-sandbox` crate
  with `publish = false`. Clean dependency boundary: `koda-core` depends on
  `koda-sandbox`; the sandbox has no back-reference.

- **Sandbox violation reporting + two-layer policy overlay** (#934, #985).
  Structured `PolicyViolation` events with source attribution; child sandbox
  policy always narrows from the parent (union of deny sets, intersection of
  allow sets, minimum of limits). Compose invariant: `SandboxPolicy::compose`
  can only restrict, never widen.

- **Sandboxed filesystem over IPC** (#934, #986–#989). Full
  `FileSystem` trait with `LocalFileSystem` and `SandboxedFileSystem`
  implementations. All five file tools (`Read`, `Write`, `Edit`, `Glob`,
  `Grep`) thread the `FileSystem` trait so they can run against a
  sandbox-isolated worker via Unix socket transport.

- **`GitWorktreeProvider`; `WorkspaceProvider` trait** (#934, #990). Sub-agent
  dispatch uses `WorkspaceProvider` — swap between local CWD, git worktree
  clone, or APFS reflink slot without touching dispatch logic.

- **Path defense primitives + worker policy gate** (#934, #991). Symlink
  escape detection (full chain walk + cycle detection), FIFO/socket/device
  blocking, `is_dangerous_system_path` guard, and `mandatory_deny_search_depth`
  floor to prevent shallow symlink walks in Plan mode.

- **Built-in HTTP CONNECT egress proxy with hostname allowlisting** (#934,
  #994). Outbound HTTP/HTTPS traffic from sandboxed processes routes through
  koda's built-in proxy. The allowlist uses RFC 6125 single-label wildcard
  matching — `*.example.com` matches `api.example.com` but not
  `a.b.example.com`; bare `*`, `*foo.com`, and `foo.*` are rejected at
  construction time.

- **Kernel-enforced egress proxy** on macOS (seatbelt, #934, #997) and
  Linux (bwrap network namespace, #934, #998).

- **SOCKS5 proxy + corporate `HTTPS_PROXY` chaining** (#934, #999).
  Multi-hop proxy stack: built-in CONNECT proxy → upstream SOCKS5 →
  corp `HTTPS_PROXY`.

- **`SandboxPool` + `SandboxSlot` lifecycle** (#934, #1004). Pool of
  pre-warmed sandbox slots; `reserve()` → `attach()` two-phase handoff
  ensures oneshot sender is in hand before the task handle is captured.
  Distinct policy buckets never share a slot.

- **APFS reflinks via `ClonefileProvider`** (#934, #1005). On macOS,
  workspace slots are provisioned with `clonefile(2)` (copy-on-write)
  for near-zero-cost snapshot isolation. Falls back gracefully on
  non-APFS volumes (`ENOTSUP`).

- **Phase 5 telemetry hooks** (#934, #1010). Structured event callbacks
  for sandbox slot acquire/release, policy decisions, and egress decisions.

- **`SandboxPolicy` constructor + sub-agent threading** (#934, #1014–#1017).
  `SandboxPolicy::compose` wired through all sub-agent dispatch paths.
  Trust-derived `mandatoryDenySearchDepth` (min 8, non-bypassable) wired
  into `paths_for_write_check`. IPC-only deserialize guard prevents
  `SandboxedFileSystem` from being constructed outside the IPC transport.

- **CPU / RSS / FD resource limits via `setrlimit(2)`** (#934, #1020).
  Per-trust wall-time defaults. Unsatisfiable limits fail closed at spawn
  time rather than silently continuing uncapped.

- **`max_output_bytes` limit threaded through to sandbox** (#934, #1021).
  Sandbox worker respects the same output-size cap as the in-process tools.

### Changed

- **`koda-sandbox` README with threat model + escape hatches** (#934, #1018).
  Documents accepted risks (credential exfiltration via network), the
  `koda/db` full-block rationale (API keys in plaintext), and the
  sandbox escape hatches.

- **`InvokeAgent` tool description expanded** (#1003, #1037). Model now
  receives explicit guidance on the four execution modes and when to use
  each, reducing misrouted dispatch in practice.

- **Architectural patterns documented** (#1022, #1036). `DESIGN.md` covers
  the three patterns hardened during the multi-agent execution review:
  B18 (iteration cap), B20 (fork-history atomicity), B21
  (workspace-provision short-circuit).

- **Pre-push hook trimmed to fmt-only** (#1040). CI now handles the full
  lint/test gate; the local hook only runs `cargo fmt --check` for fast
  feedback. `scripts/preflight.sh` removed entirely.

- **CI split into parallel lint jobs** (#979). `fmt`, `clippy`, `check`,
  `test`, `doc`, and `audit` run in parallel where possible, cutting
  median wall-clock time on PRs.

- **docs: unified bg-task surface** (#1044). `docs/src/commands.md` and
  `DESIGN.md` document the prefixed-id model, spawner-scoping rule,
  and the four-layer rollout.

### Security

- **`derive_child_trust` uses runtime mode, not stale `parent_config.trust`**
  (#1022, B19, #1033). Sub-agents previously clamped their trust against the
  startup `parent_config.trust` value. If the user changed the trust mode
  mid-session (e.g., `/safe` after starting in Auto), child agents could
  still inherit the original elevated trust. Now `derive_child_trust` reads
  the runtime mode from the session state. **This was a real privilege
  escalation vector — the fix is a release-day security priority.**

- **Auto mode now hard-fails when kernel sandbox is unavailable** (#934,
  #1013). Previously, if `bwrap` (Linux) or seatbelt (macOS) was absent,
  Auto mode silently fell back to running without a sandbox. Now it
  `bail!`s with a clear error. The sandbox is the primary security boundary
  in Auto; silent fallback was a sharp footgun.

### Fixed

- **Sub-agent lifecycle hardening — 22 fixes (B1–B22)** (#1022, #1025–#1035).
  Comprehensive pass over the background agent dispatch path. Key fixes:
  - **B1–B4**: parent trust enforced, cancel token cascade, sandbox policy
    inheritance, lifecycle state machine.
  - **B5**: switched `tokio::task::spawn_blocking` → `tokio::spawn` for
    async sub-agents (eliminates thread-pool starvation).
  - **B6–B8, B14**: unified dispatch path — cache, nested invoke, `AskUser`,
    and validation all go through a single path, eliminating drift bugs.
  - **B9, B15**: background agent visibility in TUI; headless reject signaling.
  - **B10–B12**: background agent lifecycle state transitions.
  - **B13**: `can_parallelize` uses tracker-aware classification.
  - **B16–B17, B22**: P2 robustness cluster (iteration guard, workspace
    cleanup, parallel dispatch edge cases).
  - **B18**: sub-agent iteration cap returns a structural `Failure` marker
    and caches it, preventing runaway retries.
  - **B20**: `fork` copies parent history in a single database transaction
    (was row-by-row, causing torn forks under concurrent writes).
  - **B21**: workspace-provision failure now short-circuits write sub-agents
    instead of silently dropping them from the parent tool-call tree.

- **Long `AskUser` questions now word-wrap instead of truncating** (#1024,
  #1039). Questions wider than the terminal width wrap correctly at word
  boundaries.

- **OSC 8 hyperlink width contained to one cell** (#995, #1038). Ratatui's
  diff renderer was inflating the cell width of path rows that contained
  OSC 8 escape sequences, causing trailing characters to be dropped on
  re-render.

- **`Write` / `Edit` / `Delete` tools now allowed in tempdirs** (#947,
  #978). The sandbox path-check was blocking writes to `/tmp` and `$TMPDIR`
  even when the operation was safe. Tempdirs are now explicitly allowed.

- **Context meter no longer exceeds 100%** (#946, #977). Multi-tool-call
  turns were accumulating token counts across all tool calls in the turn,
  causing the context percentage display to overflow.

- **`--mode` flag honoured at session creation** (#982, #983). The
  `--mode` CLI flag was being ignored during session initialisation;
  the session always started in the default trust mode regardless.

- **Sandbox tests shielded from ambient `HTTPS_PROXY`** (#1008, #1009).
  Tests that exercised the built-in proxy were failing in corporate
  environments where `HTTPS_PROXY` is set globally. Tests now
  explicitly unset proxy env vars before running.

- **`ClonefileProvider` wired on macOS + divergence documented** (#1007).
  macOS builds now select `ClonefileProvider` over `GitWorktreeProvider`
  for slot workspaces; the different cost profiles (COW vs. worktree
  clone) are documented in `koda-sandbox/src/workspace.rs`.

## [0.2.17] - 2026-04-19

Safety release. Closes five active classifier-bypass bugs in the bash command
classifier — four of which were silently auto-approving destructive operations
in Safe mode. The classifier now correctly handles bare pipeline tails,
command-runners (xargs, env), find with destructive flags, subshells, and
process substitution. No `koda-core` API changes — patch-compatible with
v0.2.16.

### Fixed

- **Bare pipeline tails now auto-approve** (#944). Pipelines ending in a bare
  read-only command like `grep foo *.rs | sort`, `find . | wc`,
  `cat file | uniq` were misclassified as `LocalMutation` and prompted for
  approval in Safe mode, even though every segment is in the read-only
  allowlist. Root cause was the `READ_ONLY_PREFIXES` matcher's two-branch
  design where the trailing-space convention (e.g. `"sort "`) only matched
  commands followed by space — not bare commands at end of pipeline.
  Unified into single-branch matcher; substring false-positives still rejected.

- **`xargs <cmd>` no longer auto-approves in Safe mode** (#968). `xargs` was
  in `READ_ONLY_PREFIXES`, so `ls | xargs rm`, `find . | xargs mv`, etc.
  would auto-approve without confirmation. `xargs` is fundamentally a
  command-runner, not a read-only filter. Removed from allowlist; any
  `xargs <cmd>` now requires approval. **Real Safe-mode escape hatch
  closed** — `rm -rf` in raw text was caught by Phase 1 patterns, but
  `xargs rm` evaded it because `rm` wasn't directly in the command line.

- **`env <cmd>` no longer auto-approves in Safe mode** (#970). Same bug
  class as xargs. `env cargo build`, `env FOO=bar rm file`,
  `env make install` all auto-approved because `env` was in
  `READ_ONLY_PREFIXES`. Removed from allowlist; bare `env` now requires
  approval too — use `printenv` for read-only environment variable inspection.

- **`find` with destructive flags now classified as Destructive** (#970
  sweep). Eight flags that turn `find` into a deletion / command-runner /
  file-writer: `-delete`, `-exec`, `-execdir`, `-ok`, `-okdir`, `-fprint`,
  `-fprintf`, `-fls`. Previously all auto-approved because `find ` is in
  the read-only prefix list. Now each flag forces approval via dedicated
  `DangerCheck::CmdFlag` entries. Plain `find . -name '*.rs'` etc. stays
  read-only.

- **Subshells `(rm -rf /)` and command groups `{ rm; }` correctly classified
  as Destructive** (#972). Previously `(rm -rf /tmp/x)` was `LocalMutation`
  (still asks in Safe mode but auto-approves in Auto/YOLO mode) because the
  leading `(` made the `rm` not appear at token index 0. Now strips
  outermost subshell/group brackets in `classify_segment` so the inner
  command is classified correctly. Read-only inner commands like `(ls -la)`
  stay read-only.

- **Process substitution `<(cmd)` / `>(cmd)` no longer hides destructive
  commands** (#973 — **CRITICAL**). `cat <(rm /tmp/x)` was classified as
  `ReadOnly` because shlex tokenises `<(rm` as a single literal token,
  hiding the `rm` from danger checks. **Real Safe-mode escape hatch
  closed** — a model could compose `cat <(rm tracked-file)` and koda would
  auto-approve it. Added `<(` and `>(` to `RAW_DANGER_PATTERNS` to match
  existing handling of `$(`. Quoted occurrences (`echo '<(...)'`) stay safe
  via existing quote-stripping.

### Internal

- **Bash classifier hardened against entire bug class.** Added 20+ new test
  cases across the `bash_safety` module covering: bare pipeline tails,
  command-runner allowlist gaps, find destructive flags, subshells, brace
  groups, process substitution, mixed pipelines containing destructive
  segments, and quoting boundaries. Total `bash_safety` tests went from
  11 → 35.

- **Five-PR investigation cascade.** Started from one user bug report
  (#944), each PR's tests surfaced the next bug:
  - #944 → PR #969 → surfaced #968 (xargs)
  - #968 → PR #971 → surfaced #970 (env)
  - #970 → PR #974 (env + find sweep) → surfaced #972 + #973
  - #972 + #973 → PR #975 (this release's cap)

  The cascade ended naturally — PR #975's broader test coverage didn't
  surface new gaps. Each linked GitHub issue documents the discovery,
  severity, repro, suggested fix, and test plan.

## [0.2.16] - 2026-04-19

UX-focused release. The TUI now renders syntax highlighting for ~250
languages (TOML, TypeScript, Kotlin, Swift, Lua, …) instead of falling
back to flat white, file paths in tool-call output and transcript
exports are clickable hyperlinks, and the rendering layer is split into
a dedicated `theme` module so future appearance changes ripple through
in one place. No `koda-core` API changes — patch-compatible with v0.2.15.

### Added
- **Clickable file paths in the live TUI.** Every file path styled with
  `theme::PATH` (cyan + underlined) — tool-call headers, `Grep`/`Glob`/
  `List` output, `WebFetch` URLs, markdown links — is now an OSC 8
  hyperlink. ⌘/Ctrl-click to open in iTerm2, Kitty, Wezterm, Ghostty,
  Alacritty, VSCode terminal, Windows Terminal, and any other modern
  emulator. Non-supporting terminals silently swallow the escape
  sequence (per the OSC 8 spec) and just see the underlined text — no
  capability probe needed. New module: `koda-cli/src/hyperlink.rs`.
- **Clickable file paths & URLs in transcript exports.** `/copy` and
  `/export` now emit `Read`/`Write`/`Edit`/`Delete` paths and `WebFetch`
  URLs as markdown links (`[src/main.rs](file:///abs/src/main.rs)`).
  Renders as a clickable link in GitHub, Slack, Notion, VS Code preview,
  iTerm2/Kitty/Wezterm pasted markdown, and any markdown viewer that
  understands the standard. Falls back to readable plain text everywhere
  else. Set `KODA_TRANSCRIPT_HYPERLINKS=off` to disable.
- `tool_header::detail_text(name, args, bash_chars)` — plain-text mirror
  of the existing `detail_spans`. Single source of truth for tool-call
  argument summaries across TUI, history replay, and transcript export.

### Changed
- `transcript::tool_detail_summary` is gone; transcript now delegates the
  per-tool dispatch to the shared `tool_header::detail_text` and only
  layers markdown-link wrapping on top. Closes the third copy of the
  `(name, args) → string` logic deferred from #952.
- Transcript Grep detail now matches the live TUI by quoting the pattern
  (`"TODO" in src` instead of `TODO in src`).

### Removed
- **`koda-ast` and `koda-email` crates deleted entirely.** Both were ghost
  crates: zero `use koda_ast` / `use koda_email` consumers anywhere in the
  workspace, both marked `publish = false` (so the documented
  `cargo install koda-{ast,email}` paths in their READMEs never actually
  worked), neither bundled into any Homebrew bottle or release artifact.
  The original tools that wired them in were removed long ago — `AstAnalysis`
  in #611 and the `EmailRead`/`Send`/`Search` direct-library calls per
  CHANGELOG L466. The standalone MCP binaries had no documented external
  consumers and no real `~/.config/koda/mcp.json` configurations on record.

  Survey of three peer agents (Codex, Claude Code, Gemini CLI) found that
  *none* of them use tree-sitter for syntax highlighting in their TUIs;
  all three buffer-then-highlight code blocks via syntect or highlight.js.
  This invalidated the architectural bet behind the Phase 1 koda-ast
  refactor (#945 / #948) — the eventual tree-sitter Phase 2 was the only
  thing that would have made keeping the crate worthwhile, and the prior
  art said don't build it.

  Net effect: workspace shrinks from 5 → 3 crates (~2500 LoC removed,
  9 tree-sitter grammars + IMAP/SMTP deps gone, two flaky MCP integration
  tests deleted). Per DESIGN.md L71 ("Features built but not used should
  be deleted — git preserves..."). Highlighting work returns to
  `koda-cli/src/highlight.rs` where the existing stateful syntect setup
  already handles streaming correctly. See discussion in #949.

### Changed
- **`koda-ast` refactored into a pure library, MCP server binary removed**
  (#945). The `AstAnalysis` MCP tool was removed from the registry in #611
  and nothing in the workspace consumes the standalone server, so the
  binary, integration test, and `rmcp`/`schemars`/`tracing-subscriber`/
  `tokio` dependencies are gone. Crate now contains only the library:
  - `analysis::*` — file structure summaries, call graphs, post-edit
    `syntax_check` (unchanged behavior).
  - `highlight::*` — **new** language-agnostic semantic-token highlighting
    API (`highlight_spans` returning `Vec<HighlightSpan>` with
    `SemanticToken` classification). Tree-sitter primary backend is
    stubbed for Phase 2; syntect fallback wired now so the public
    surface is stable.
  - `grammar::*` — **new** single-source-of-truth language registry
    (`get_language`, `language_for_extension`, `language_name`)
    extracted from the old `ast.rs`.
  - `tokens::*` — **new** `SemanticToken` enum (Keyword, FunctionCall,
    FunctionDef, Type, String, Comment, …) shared by all renderers.

  This is the foundation for koda-cli consuming AST-grounded syntax
  highlighting (also #945, follow-up PRs). Standalone MCP usage of the
  AST tool was never documented as stable and had no known consumers;
  removing it dropped the workspace dep tree by 4 crates and removed a
  flaky macOS integration test that needed retry logic to stay green.

## [0.2.15] - 2026-04-18

Hotfix release. CI/infra changes only — no runtime, library, or user-facing
behavior changes since v0.2.14. Safe to skip if you don't care about CI noise
levels.

### Changed
- **Coverage workflow distinguishes infra flakes from real regressions**
  (#930, #931). When `taiki-e/install-action` fails to install
  `cargo-llvm-cov` (a known intermittent infra issue), the coverage report
  job no longer treats it as a real coverage drop — it skips opening a
  regression issue and skips updating the badge. Real coverage drops still
  fail loudly. Reduces false-positive regression alerts.
- **Workspace dependency versions synced** so all four crates pin their
  internal `koda-core` dependency to the matching workspace version (#932).
  Bookkeeping for crates.io publishing; no behavior change.

### Coming next
- **v0.3.0 will introduce capability-aware sandboxing** (tracking: #934,
  design discussion: #933). Per-sub-agent filesystem and network policies,
  pre-warmed sandbox slot pool for fast parallel dispatch, and stronger
  isolation than the current `Bash`-only sandbox. Read the design and try
  the alphas if you'd like to influence the implementation.

## [0.2.14] - 2026-04-18

### Fixed
- **MCP server instructions are now injected into the system prompt** (#922,
  #927, #929). Each MCP server can return a free-form `instructions` string
  in its `initialize` response telling the model how to use it best ("prefer
  locator-based queries over CSS selectors", "always use parameterized
  queries", etc). Koda was silently dropping this guidance, leading to
  suboptimal MCP tool usage. The block is composed per-turn (so
  late-connecting servers and `/mcp add` hot-reloads surface in the next
  turn automatically) and wrapped in explicit provenance markers
  (`---[start of server instructions from <name>]---` / `---[end ...]---`)
  so a malicious or compromised server cannot masquerade its output as
  Koda's own behavioral mandates. Zero token cost for users without MCP
  servers configured. Users with MCP servers will see the model start
  following per-server hints automatically with no config changes.
- **`clean_snippet` no longer panics on UTF-8 boundary truncation** in
  email rendering (#917). Previously, snippets that needed to be truncated
  could panic if the cut point fell mid-codepoint (multibyte char).

### Added
- **HTTP client connect + read timeouts** for `build_http_client` (#918).
  Prevents indefinite hangs against slow or hung remote endpoints (web
  fetch, MCP HTTP transport, provider APIs).
- **Two new bundled skills**: `create-agent` and `create-skill` (#919,
  Phase 1 of #850). Walks users through scaffolding a new sub-agent or
  skill with the right metadata, layout, and tone. Try `/skills` to see
  them.

### Changed
- **System prompt is leaner and clearer** as a result of an end-to-end
  audit against Claude Code's prompt structure (#920):
  - Added 5 high-impact behavioral mandates (CC-aligned MUST/NEVER
    instructions around safety, scope creep, and tone) (#924, +231
    tokens). These match the rules already covered prose-style — making
    them mandates makes them harder for the model to soften under load.
  - Removed redundant `### Available Tools` listing (#925, #926, -313
    tokens). All providers (Anthropic, OpenAI-compatible, Gemini)
    already send the full tool schema in the API request body —
    duplicating it in the prompt was strictly redundant content the
    model already had.
  - **Net effect: prompt is 82 tokens *smaller* than v0.2.13 despite
    gaining stronger behavioral coverage.**
- **Built-in `koda_docs` skill renamed to `koda-docs`** for consistency with
  the kebab-case naming used by all on-disk skills (`code-review`, `debug`,
  `simplify`, `remember`, `security-audit`). The skill behavior is unchanged;
  only the identifier passed to `ActivateSkill` differs. Update any custom
  scripts or aliases that reference `koda_docs` by name.

### Security
- **`is_fully_denied` no longer fails open when `HOME` is unset** (#898).
  The in-process check that mirrors the subprocess sandbox previously
  returned `false` for every path when the `HOME` environment variable
  was missing, exposing `~/.config/koda/db` (plaintext API keys) to the
  in-process `Read` tool inside containers, CI environments, or after a
  sandboxed Bash command ran `unset HOME`. Now uses a `HOME` →
  `USERPROFILE` lookup with a path-component fallback that denies any
  path containing `.config/koda/db` consecutively, so the check fails
  *closed* even with no home directory at all. Mitigated by the OS-level
  subprocess sandbox (bwrap / Seatbelt) which independently blocks this,
  but the in-process guardrail is now correct as well.

### Internal
- **`measure_system_prompt` test added** (#921) for prompt-size regression
  tracking. Run with `cargo test -p koda-core --lib measure_system_prompt
  -- --ignored --nocapture` to see a per-section breakdown.
- **Pre-push hook scaled back ~40×** (90s → ~2s) by dropping full
  workspace test runs in favor of `fmt + clippy` (#923). CI still runs
  the full matrix on every PR.
- HTTP-layer test coverage for OpenAI, Anthropic, Gemini providers via a
  new `FakeLlmServer` test fixture (#911, #912, #915, part of #858).
- Lifecycle and projection coverage for `McpManager` (#908) and
  `later_queue` helpers (#910).
- Integration coverage for `/export` file path + verbose vs summary
  modes (#909).
- CI: `lcov` v0-mangling errors bypassed in coverage merge step (#913,
  #916). macOS subprocess pipe race fixed in CI to clear flake-induced
  security advisories.

## [0.2.13] - 2026-04-14

### Added
- **Queue lanes for typing during inference** — users can now type while the
  model is thinking. `Enter` sends mid-turn input (`QueueNext` — steers the
  current turn); `Ctrl+J` defers to a `later_queue` that fires as one
  combined turn after inference completes (#851, #892).
- **Queue preview widget** — a `📋`-prefixed panel above the status bar shows
  up to 3 pending later-queue items with index numbers, an overflow count,
  and keybinding hints (`↑ pop · Ctrl+U clear`). Hidden when the queue is
  empty (#851, #893).
- **Up Arrow pops from later queue** — during inference, pressing `↑` pops
  the last deferred item back into the editor for re-editing (#893).
- **`/export` defaults to verbose** — transcripts now include full tool-call
  output, timestamps, and token counts by default. The new `--summary` flag
  restores the old concise format (#878, #887).
- **Sandbox credential hardening** — 8 new credential directories protected
  from subprocess writes: `.claude`, `.android`, `netlify`, `vercel`, `fly`,
  `doppler`, `stripe`, `heroku`. Linux bwrap integration tests added (#868,
  #879).
- **10 missing docs pages added to `koda_docs` skill index** (#871, #873).

### Changed
- **Context window % shows actual tokens** — the status-bar percentage now
  uses `prompt_tokens` from the provider response instead of the `chars/3.5`
  heuristic, giving accurate readings across all models (#874, #881).
- **Unrestricted file reads** — Read/List/Grep/Glob now work on any path.
  Write/Edit/Delete remain scoped to the project root. The koda database
  (`~/.config/koda/db`) is fully denied for both reads and writes (#876,
  #882).
- **`/help` card improvements** — removed Approval section, added drag & drop
  hint (#870).
- **Reverted supervisor/worker IPC foundation** — the Phase 1 IPC code from
  #884 was reverted cleanly in #890; no residual code remains.

### Fixed
- **Ctrl+C resume broken across all providers** — typing `continue` after an
  interrupted turn sent two consecutive user-side messages to the API, causing
  a 400/422 rejection on every provider. `assemble_messages` now injects a
  synthetic assistant sentinel between any consecutive user-side messages
  at assembly time (never written to DB, disappears after the next real
  reply). Covers both the streaming-interrupted case (`user → user`) and the
  tool-result-interrupted case (`tool → user`) (#875, #886).
- **Incomplete assistant messages poisoning context** — `load_context` now
  filters out assistant messages without `completed_at`, preventing garbled
  DB state from corrupting future turns (#855, #885).
- **Scrolling up during inference snaps back to bottom** — viewport now holds
  position when new tokens arrive while the user is scrolled up (#872).
- **Queue preview hint row clipped** — `height_for` now always includes a
  row for keybinding hints, so `↑ pop · Ctrl+U clear` is visible even with
  1–3 queued items.
- **Newlines in long queue previews** — text is now flattened to spaces
  before truncation, preventing embedded newlines from breaking the widget
  layout.
- **`resolve_path_unrestricted` narrowed to `pub(crate)`** — no external
  callers; reduces public API surface.

### Dependencies
- `rand` 0.9.2 → 0.9.3 (#891).

## [0.2.12] - 2026-04-12

### Added
- **MCP client support** — Koda can now connect to external MCP servers as a
  client, exposing their tools inside the Koda tool registry under the
  `<server>__<tool>` naming convention. Supports both stdio (child-process)
  and Streamable HTTP (MCP 2025-03-26 spec) transports (#855).
- **`/mcp` slash commands** — five new TUI commands: `list`, `add`, `add-http`,
  `reconnect`, `remove`. Hot-reload: servers connect immediately on `add` without
  restarting the session.
- **Tool filtering** — per-server `enabled_tools` allowlist and `disabled_tools`
  denylist; allowlist takes priority when both are set.
- **MCP docs** — new `docs/src/mcp.md` covering all commands, transport options,
  tool naming, filtering, timeouts, and troubleshooting. `/mcp` added to
  `commands.md` and the docs nav (`SUMMARY.md`).

### Fixed
- **SSRF on HTTP MCP transport** — `connect_http()` now validates the target URL
  with `is_safe_url()` before opening any TCP connection, blocking private,
  loopback, and link-local addresses (including `169.254.169.254`).
- **Bearer token log exposure** — `McpTransport` now implements `Debug` manually,
  replacing `bearer_token` values with `[redacted]` so tokens never appear in
  logs or crash dumps.
- **Server name routing collision** — `validate_server_name()` rejects names
  containing `__` (the internal `<server>__<tool>` separator), empty names, and
  names with non-ASCII-alphanumeric characters.
- **Plaintext bearer warning** — `tracing::warn!` emitted when a bearer token is
  sent over `http://` (not `https://`).
- **Sandbox credential reads for CLI tools** — the sandbox now allows read access
  to credential directories needed by common developer CLI tools (`~/.ssh`,
  `~/.aws`, `~/.config/gcloud`, `~/.kube`, `~/.npmrc`, etc.) while still blocking
  writes. Also updated `docs/src/sandbox.md` and `docs/src/approval.md` to
  document the read-allow / write-deny security model (#866).

### Changed
- `rmcp` dependency aligned to `1.4` in `koda-ast` and `koda-email` (was `1.3`,
  resolved to `1.4` via Cargo.lock — now explicit).
- Stale "Phase 3" comment removed from `koda-core/src/mcp/mod.rs`.
- **CI matrix expanded to macOS** — `ci.yml` and `coverage.yml` now run tests on
  both `ubuntu-latest` and `macos-latest`, covering platform-specific code paths
  (seatbelt sandbox, macOS credential rules). Lint (fmt/clippy) stays Linux-only
  to avoid duplicate noise. Coverage merges per-platform lcov traces (#867).

## [0.2.11] - 2026-04-12

### Changed
- **TrustMode replaces ApprovalMode × SandboxMode** — the two-layer
  permission system (Auto/Confirm × None/Project/Strict) is replaced by a
  single `TrustMode` enum with three modes (#855):
  - **Plan** — sandbox on, all writes denied (investigation agents)
  - **Safe** — sandbox on, confirm every side effect (user default)
  - **Auto** — sandbox on, auto-approve all (autonomous coding)
- **Sandbox always active** — kernel sandbox (macOS seatbelt / Linux bwrap)
  with credential protection is always enforced. No more opt-in `--sandbox`
  flag; the sandbox is the safety boundary, not the approval prompt.
- **CLI flag change** — `--sandbox none|project|strict` removed; replaced
  by `--mode safe|auto` (env: `KODA_MODE`). Default is `safe`.
- **Status bar** — shows 📋 Plan, 🔒 Safe, or ⚡ Auto instead of
  approval mode + sandbox mode.
- **Sub-agent trust clamping** — child agents inherit parent's trust mode
  via `TrustMode::clamp()` (never weaker than parent).
- **Auto mode behavior** — destructive operations (Delete, `rm -rf`) are
  now auto-approved in Auto mode. The kernel sandbox enforces the
  perimeter; only writes outside the project root still require
  confirmation.
- **Graceful sandbox fallback** — `sandbox::build()` falls back to
  unsandboxed execution with `tracing::warn!` when the platform backend
  is unavailable (e.g. no `bwrap` on Linux), instead of hard-erroring.
  `bwrap_available()` now probes with a real sandboxed command.
- **Sandbox fallback safety net** — when the sandbox is unavailable and
  trust mode is Auto, mutation/destructive ops downgrade to
  `NeedsConfirmation` so the user still gets a prompt. `From<u8>` for
  TrustMode now fail-safes to Safe instead of Auto (#860).

### Fixed
- **CI sandbox support** — all Linux CI jobs now install bubblewrap and
  enable unprivileged user namespaces via `sysctl` (same approach as
  OpenAI Codex CI). Previously bwrap was installed but couldn't create
  sandboxes due to disabled user namespaces on GH Actions runners.

> **Lineage:** This project continues from [`koda-agent`](https://github.com/lijunzh/koda-agent) (archived at v0.1.5).
> Versions v0.1.0–v0.1.5 of `koda-agent` are documented in that repository's CHANGELOG.

## [0.2.10] - 2026-04-12

### Added
- **Sandbox for Bash tool** — opt-in process sandboxing via `--sandbox project`
  or `--sandbox strict` (env var: `KODA_SANDBOX`).  macOS uses `sandbox-exec`
  (seatbelt profiles, inline via `-p`); Linux uses `bwrap` (bubblewrap).
  Fail-closed: if the backend is unavailable when sandboxing is requested, the
  command fails rather than falling back to unsandboxed (#840, #843).
- **Credential protection (strict mode)** — blocks reads and writes to
  sensitive directories: `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`, `~/.azure`,
  `~/.password-store`, `~/.terraform.d`, `~/.config/gcloud`, `~/.config/gh`,
  `~/.config/op`, `~/.config/helm`, `~/.config/koda/db`; and files:
  `~/.netrc`, `~/.git-credentials`, `~/.npmrc`, `~/.pypirc`,
  `~/.docker/config.json`, `~/.vault-token`, `~/.env` (#847, #848).
- **Agent-file write protection** — `.koda/agents/` and `.koda/skills/`
  are write-protected in all sandbox modes to prevent prompt injection
  via sandboxed commands (#849).
- **Sub-agent sandbox inheritance** — child agents inherit the parent's
  sandbox mode via a "never weaken" rule: `parent.stricter(&child)`.  A
  sub-agent can never run with less protection than its caller (#845, #852).
- **Seatbelt profile injection guard** — project root and home paths are
  validated for special characters before interpolation into macOS seatbelt
  profiles, preventing S-expression injection attacks.

### Changed
- **`settings.rs` → `last_provider.rs`** — renamed to accurately reflect the
  module's purpose (last-used provider recall via SQLite KV). No logic
  change (#846).
- **`koda-email` README** — corrected credential storage reference to match
  current architecture (SQLite KV store, not encrypted keystore).

## [0.2.9] - 2026-04-11

### Added
- **Bash safety: token-level classification (shlex + `DangerCheck` enum)** —
  Replaces substring matching with POSIX shell tokenisation via the `shlex`
  crate. `grep "cargo publish" .` and `grep $'cargo publish' .` are now
  correctly `ReadOnly` instead of falsely `Destructive`. Private items
  (`rm`, `sudo`, `git push -f`, `gh pr merge`, …) are expressed as a typed
  `DangerCheck` enum instead of a flat `&[&str]` list, eliminating the whole
  class of quoted-argument false positives (#807, #823, #841).
- **Edit staleness guard** — `edit_file` now computes a SHA-256 of the
  file content on every full read and rejects a subsequent edit if the file
  has changed on disk since the model last read it (external bash tool, the
  user, another agent). Implements the Gemini CLI strategy (#814, #839).
- **Edit multi-match line numbers** — when `old_str` matches more than once,
  the error now lists the exact line numbers so the model can tighten its
  snippet in one shot instead of guessing (#814, #839).
- **Clipboard: OSC 52 fallback for SSH and tmux** — `/copy` and Ctrl+Y now
  work over SSH and inside tmux sessions via OSC 52 terminal escape sequences
  and `tmux load-buffer -w`. Detects SSH via `SSH_CONNECTION` (not `SSH_TTY`,
  which persists in tmux panes after local reattach) (#837).
- **Type-during-inference queue UX** — keystrokes typed while the model is
  streaming are queued and replayed immediately when the response completes;
  the status bar shows pending queue depth (#828).

### Changed
- **Loop detection: Gemini CLI model (feedback injection)** — replaces the
  old windowed-fingerprint hard stop with a two-phase approach: first
  detection injects a "take a step back" system message to nudge the model;
  second detection (model ignored the feedback) hard-stops. Threshold raised
  to 5 consecutive identical calls (matches Gemini CLI's
  `TOOL_CALL_LOOP_THRESHOLD`) (#826, #829, #831, #832).
- **Per-turn tool call deduplication and cap removed** — frontier models
  legitimately emit 30+ parallel tool calls in a single response. Dedup and
  the 20-call cap suppressed valid parallel work. Repeated patterns across
  turns are now the loop guard's responsibility (#831, #832).
- **SSE parser: accept `data:` without trailing space** — the SSE spec
  (RFC) makes the space optional; Gemma 4 and some self-hosted models omit
  it. Fixes frozen inference on affected endpoints (#823, #824).
- **UTC date formatting centralised** — three copies of manual Gregorian
  calendar math replaced with a single `util::utc_now()` backed by the
  `time` v0.3 crate already in the dependency tree (#818, #833).

### Fixed
- **Ctrl+C aborts background HTTP reader** — `SseCollector` now exposes a
  `JoinHandle`; on cancellation the handle is `abort()`ed immediately so the
  TCP connection closes and single-slot servers (LM Studio, vLLM) can accept
  the next request without waiting for the timeout (#825, #827).
- **Duplicate comment removed** — copy-paste artifact in `inference.rs`
  ("Network drop: warning already emitted" appeared twice on consecutive
  lines).

### Internal / CI
- Lint + check merged into the test job — one container, one compile; no
  duplicate build time (#838).
- Test coverage expanded: thinking block persistence, `fmt_age`, tokenizer
  edge cases (CJK paths, trailing backslash, consecutive spaces), image
  rejection heuristics, loop guard repeat count and tool name (#834, #835).
- Behavioral bash-safety tests moved to `koda-core/tests/bash_safety_test.rs`
  (external contract); 20 behavioral + 11 internal = 31 tests (#841).

## [0.2.8] - 2026-04-11

### Added
- **Thinking block persistence** — Claude's `💭 Thinking…` blocks are now
  persisted to the database and rendered on session resume / in transcripts.
  Previously only streamed live and lost on exit (#812).
- **Tool-type-aware output styling** — read-only tool outputs (Read, Grep,
  Glob) render in dim text; mutating tools (Write, Edit, Bash) render in
  bold. Makes scan-reading conversation history much easier (#809).
- **Image rejection warning** — when a model/endpoint doesn't support vision
  input, Koda surfaces an actionable warning ("switch to a vision-capable
  model") instead of silently failing or showing a cryptic API error (#813).
- **Edit staleness last-writer context** — when a stale-file edit fails,
  the error now names the tool that last modified the file and how long ago,
  so the model can self-correct (#815).

### Changed
- **`/copy` repurposed — copies last assistant response to clipboard** — `/copy`
  now copies the Nth-most-recent assistant text response to the system clipboard
  (default `n=1`; `/copy 2` = second-to-last). Reads from the full session DB
  so compacted history is included.
- **`/export [file.md]` — full transcript export** — renamed from the old `/copy`.
  Without an argument, auto-generates a timestamped filename from the first user
  prompt (`koda-YYYYMMDD-HHMMSS-<slug>.md`) and writes to the current directory.
  Explicit path still supported: `/export notes/session.md`. Only relative paths
  accepted (absolute paths and `..` traversal are rejected).
- **Loop detection message** — reworded from misleading "identical arguments —
  rephrase the task" to actionable "called 3× with similar arguments — send a
  follow-up message to continue" (#816).

### Fixed
- **Image paths with spaces** — macOS drag-and-drop paths with backslash-escaped
  spaces (e.g. `Screenshot\ 2026-04-09\ at\ 4.37.01\ PM.png`) are now correctly
  tokenized instead of splitting on spaces (#805).
- **TodoWrite loop detection** — content-aware dedup prevents the model from
  re-emitting identical todo lists that trigger false loop detection. Checkbox
  display upgraded from Unicode circles to `[ ]`/`[→]`/`[x]` (#806).
- **Quoted strings in bash safety check** — patterns like `grep "rm -rf" logs/`
  no longer false-positive as destructive. `strip_quoted_strings()` now also
  handles backslash-escaped quotes inside double-quoted strings (#803, #817).
- **UTF-8 panics in transcript/export** — byte-index slicing (`&s[..77]`) that
  panicked on multi-byte characters (CJK, emoji) replaced with char-safe
  truncation (#817).
- **`is_image_rejection_error` false positives** — bare "vision" substring
  match tightened to require conjunction with support-denial words, preventing
  auth errors from being misclassified (#817).
- **`/export` path traversal** — user-supplied paths are now validated; absolute
  paths and `..` traversal are rejected (#817).

### Removed
- **`Ctrl+Y` (copy last code block) and `Ctrl+U` (copy last response)** — both
  keybindings are removed. Use `/copy` to copy the last response via command.

## [0.2.7] - 2026-04-10

CI-only release. No functional changes to koda-core or koda-cli.

### Fixed
- **crates.io publish pipeline** — `cargo publish -p koda-cli` was failing
  on slow crates.io index days because a fixed `sleep` wasn't enough for
  koda-core to appear in the sparse index before koda-cli tried to resolve
  it as a dependency. Replaced the sleep with a poll loop that queries
  `https://index.crates.io/ko/da/koda-core` directly — the same mechanism
  used internally by cargo-workspaces and cargo-release — and exits as soon
  as the version appears (up to 5 min, matching crates.io's propagation SLO).
  koda-cli has not been successfully published to crates.io since v0.2.2;
  this release establishes a clean, verified baseline.

## [0.2.6] - 2026-04-09

Patch release to fix the v0.2.5 `koda-cli` crates.io publish failure.

### Fixed
- **`koda-cli` build.rs panics during `cargo publish`** — the build script
  read `../docs/src/SUMMARY.md` to embed the user manual at compile time.
  `cargo publish` runs in an isolated sandbox where parent-directory paths
  don't exist, causing a hard panic. This was the root cause behind every
  failed crates.io publish since v0.2.3.

### Changed
- **Self-documentation: embedded manual → URL reference** — the `koda_docs`
  built-in skill no longer bundles the full user manual into the binary
  via `build.rs`. Instead, it provides a URL index pointing to the published
  manual at https://lijunzh.github.io/koda/, and the agent uses `WebFetch`
  to retrieve docs on demand. Benefits:
  - Eliminates `build.rs` entirely (reduced from 87 lines → deleted)
  - Unix platform gate moved to `compile_error!` in `lib.rs` (zero build overhead)
  - Docs are always up-to-date (served from GitHub Pages, not frozen at compile time)
  - No binary bloat (~20 KB of markdown removed from every build)
  - Matches Claude Code's approach (links to `code.claude.com/docs`)
- **koda-ast marked `publish = false`** — koda-ast is a standalone MCP server
  with zero dependents in the workspace. Removed from crates.io publish pipeline,
  GitHub Release binaries, and Homebrew formula. Still built and usable locally.
- **Email tools removed from koda-core** — `EmailRead`, `EmailSend`, and
  `EmailSearch` were hardcoded in koda-core as direct calls to the `koda-email`
  library. This was a DRY violation: the exact same tools exist as a standalone
  MCP server in `koda-email/src/main.rs`. Users who want email can configure
  koda-email as an MCP server instead. This removes the `koda-email` dependency
  from koda-core entirely.
- **koda-email marked `publish = false`** — no longer a crates.io dependency.
  Still builds as a standalone MCP server binary for optional use.
- **Release workflow simplified** — publish chain reduced from 4 crates
  (koda-ast → koda-email → koda-core → koda-cli) to 2
  (koda-core → koda-cli). One fewer 120-second crates.io index wait.

### Architecture note
`koda_docs` remains a **skill** (passive context injection), not an agent
(active sub-process). Skills are zero-cost prompt injection — the right
primitive for "here's where to find information." It stays in **koda-cli**
(product-specific) rather than koda-core (generic engine), using the
existing `inject_builtin_skills()` seam. `build.rs` is fully deleted —
the Unix platform gate uses `#[cfg(not(unix))] compile_error!()` instead.

## [0.2.5] - 2026-04-09

Patch release to fix the v0.2.4 crates.io publish failure for `koda-cli`.

### Fixed
- **`koda-cli` readme path** — `readme = "../README.md"` pointed outside the
  package boundary, causing `cargo publish` to warn/fail. Changed to
  `readme = "README.md"` (the crate's own README) (#797).
- **`koda-core` missing crate metadata** — added `homepage`, `readme`,
  `keywords`, and `categories` fields that were present on `koda-ast` and
  `koda-email` but missing from `koda-core`, risking crates.io rejection (#797).
- **crates.io index propagation** — doubled the inter-publish sleep from 60 s
  to 120 s to give the sparse index enough time to reflect newly published
  dependencies before downstream crates attempt to resolve them (#797).

## [0.2.4] - 2026-04-09

Patch release to correct a broken v0.2.3 crates.io publish.

### Fixed
- **crates.io publish** — v0.2.3 was only partially published: `koda-ast` and
  `koda-email` reached the registry but `koda-core` and `koda-cli` did not,
  leaving the release in an inconsistent state. Root causes:
  - Stale intra-workspace version pin: `koda-core` declared
    `koda-email = { version = "0.2.0" }` while the crate was at `0.2.3`.
    `cargo publish` strips `path` deps and ships only the version constraint,
    causing an ambiguous resolution against the freshly-indexed crate (#794).
  - Missing crate metadata (`repository`, `homepage`, `readme`, `keywords`,
    `categories`, `authors`) on `koda-ast` and `koda-email` (#794).
  - crates.io index propagation window too short (`sleep 30` → `sleep 60`) (#794).
- **Release CI hardening** (#795, #796):
  - `continue-on-error: true` removed from the publish job — a failed publish
    now correctly fails the release workflow instead of going silently green.
  - New `verify-version` gate checks that every intra-workspace `version` pin
    matches the actual crate version, catching stale pins before any build or
    publish step runs.


Skills, tracing, testing, and security hardening release. 42 PRs merged since v0.2.2.

### Removed
- **Windows support dropped** (#788, closes #791) — koda's `Bash` tool
  uses `sh`, which is not a Windows primitive. Supporting Windows properly
  requires a separate PowerShell tool, Windows-native process-group kill
  semantics, and platform-specific path handling throughout — a different
  product. Attempting to build koda on Windows now produces a clear
  compile-time error with a pointer to WSL2.
  **Supported platforms: macOS (x86_64 + arm64) and Linux (x86_64 + arm64).
  Windows users: use WSL2.**

### Added
- **Built-in skills** (#736, #757) — `simplify`, `debug`, `remember` bundled
  skills; offline docs embedded as a skill (guide agent deleted).
- **Skill metadata** (#742, #747) — `when_to_use`, `allowed_tools`,
  `user_invocable`, `argument_hint` fields on `SkillMeta`; surfaced in
  `ListSkills` output.
- **Dynamic system prompt injection** (#744) — skill + agent listings
  injected into the system prompt at inference time (not config load).
- **`allowed_tools` enforcement** (#751) — tool allow-lists enforced at
  the execution layer, not just prompt level.
- **Per-process log files** (#767) — each koda process writes to
  `~/.koda/logs/<pid>.log` with a `latest` symlink.
- **`#[tracing::instrument]`** (#763, #768) — structured spans on
  `inference_loop`, `execute_one_tool`, and `execute_sub_agent`.
- **Golden-file replay** (#776) — `RecordingProvider` / `ReplayProvider`
  in `koda-test-utils` for deterministic conversation replay.
- **`koda-test-utils` crate** (#772, #774) — dedicated test utility crate
  with `Env`, `EnvBuilder`, `insta` snapshot support, and golden-file
  harness.
- **MockProvider call recording** (#770) — `recorded_calls()` and
  `take_env_calls()` for inspecting sub-agent provider traffic.
- **mdBook user manual** (#730) — full user manual at docs site, with
  chapter size gate in CI (#761).
- **Edit placeholder detection** (#708) — rejects `// ... rest of code`
  omission placeholders in `Edit` tool `new_str`.

### Fixed
- **Tracing zero-bytes bug** (#763) — replaced dead `tracing_subscriber`
  filter with `EnvFilter` + `FmtSpan::CLOSE`.
- **Fork bomb classification** (#775) — `:(){ :|:& };:` and variants now
  classified as `Destructive`.
- **Shell output caps** (#710) — enforce collection caps and bump DB
  storage to 2 MB.
- **Agent parity** (#754) — deeper sub-agent prompts, `skip_memory`,
  `allowed_tools` propagation.

### Changed
- **CI coverage gate** raised from 70% → 80% for koda-core + koda-ast (#722).
- **CI consolidation** (#726) — optimized lint/test job dependencies.
- **`pub(crate)` visibility** (#729) — all koda-cli modules scoped to
  crate-internal.
- **Dependency updates** — tokio 1.51.1, fastrand 2.4.1,
  ratatui-textarea 0.9.0, similar 2→3, plus ~30 transitive bumps.

### Testing
- **350+ new tests** across 7 PRs (#709, #711, #712, #714, #718, #720,
  #722, #725, #727) — approval flow, inference loop, DB methods, file
  tools, E2E safety, email module.
- **`insta` snapshot testing** (#774) — snapshot assertions for event
  sequences and config serialization.
- **`EnvBuilder` pattern** (#774) — fluent test setup replacing
  imperative boilerplate.

## [0.2.2] - 2026-04-05

Documentation, safety, and architecture release. 17 PRs merged since v0.2.1.

### Added
- **CLI reference in docs.rs** (#703) — full flag table with env vars
  (`KODA_MODEL`, `KODA_PROVIDER`, `KODA_BASE_URL`) and subcommand docs.
- **Privacy statement** (#703) — explicit zero-telemetry guarantee in
  crate-level docs.
- **Guide agent** (#691) — built-in `/agent guide` for answering questions
  about Koda's features.
- **Registry-driven `/help`** (#684) — `/help` output generated from the
  slash command registry (single source of truth).
- **Tool descriptions with behavioral guidance** (#686) — enriched tool
  descriptions tell the model *when* and *how* to use each tool.
- **Capabilities generated from code** (#685) — tool capability list
  auto-generated from `ToolDef` structs, replacing static markdown.
- **Doc examples on public APIs** (#689) — `cargo test` now exercises
  doc examples for key types.

### Changed
- **All 29 koda-cli modules now `pub`** (#702) — docs.rs renders the full
  user manual. docs.rs is the single source of truth for documentation.
- **Config consolidated into SQLite** (#698) — API keys, settings, and
  last-used provider moved from dotfiles to `~/.config/koda/db/koda.db`.
  Eliminates 3 config files.
- **Parameter name alignment** (#688) — `Grep` and `Glob` tools renamed
  `path` parameter to `file_path` for consistency with Read/Write/Edit.
- **CONTRIBUTING.md merged into CLAUDE.md** (#687) — single contributor
  reference file.
- **README trimmed** (#690, #699) — removed duplicated content, fixed
  outdated claims, kept it scannable.
- **Module docs enriched** (#694, #696) — every module has `//!` docs;
  thin pages expanded with usage examples and cross-references.

### Fixed
- **Destructive commands rejected in headless mode** (#701) — `rm -rf`,
  `sudo`, `git push --force` etc. are now rejected outright when no human
  is present to approve. Previously auto-approved in headless.
- **`ToolEffect` propagated through approval flow** (#701) — approval
  sinks receive the classified effect so they can make policy decisions
  without re-classifying.
- **`blocking_send` panic in tokio runtime** (#701) — replaced with
  `try_send` to avoid panic when called from async context.

## [0.2.1] - 2026-04-04

Bug-fix release. All fixes discovered during real-world usage after v0.2.0.

### Fixed
- **Provider menu label** (#653) — renamed misleading `is_current` marker to
  `key_set`, removed stale provider marker.
- **Context window from local provider API** (#655) — `query_and_apply_capabilities`
  now reads the actual context window from locally-hosted providers (Ollama,
  LM Studio) instead of falling back to the hardcoded lookup table.
- **Graceful degradation for weak models** (#657) — models that can’t
  tool-call no longer crash the inference loop. Falls back to text-only mode
  with a user-visible warning.
- **`full_content` in `load_messages_before`** (#659) — the recall context
  query now includes untruncated tool output, fixing empty results when
  searching older Bash output.
- **Time-based microcompact** (#660) — microcompact no longer clears tool
  results every turn. Now uses message age (5+ minutes) instead of
  per-turn eviction, preserving recent tool output the model needs.

### Changed
- **Auto-compact threshold** (#667) — removed dead `auto_compact_threshold`
  config field (was never read by the inference loop). Hard-coded to 85%
  matching Claude Code’s behavior. The previous hard-coded constant was 90%.

### Testing
- All 288 tests pass across 4 crates
- Clean clippy (zero warnings), clean fmt
- CI: Ubuntu, macOS, Windows

## [0.2.0] - 2026-04-04

Major release closing all P0/P1 architecture gaps vs Claude Code v2.1.88.
50 PRs merged since v0.1.20, touching every layer of the engine.

### Added

#### Streaming Tool Executor (#648)
- **Eager dispatch during streaming** — read-only auto-approved tools execute
  while subsequent tool call arguments are still being streamed from the LLM.
  Overlaps tool execution with generation time (Claude Code's
  `StreamingToolExecutor` pattern).
- `ToolCallReady` variant in `StreamChunk` — emitted by Anthropic parser on
  `content_block_stop`, enabling per-tool completion events during streaming.

#### Tool System Overhaul (#611–#620)
- **AskUser tool** (#615) — model can explicitly request user clarification
  instead of guessing. Read-only, auto-approved.
- **Background Bash** (#616) — `run_in_background: true` parameter spawns
  long-lived processes (dev servers, watchers) without blocking inference.
  Returns PID immediately.
- **WebSearch tool** (#620) — DuckDuckGo search, no API key required.
  Returns title + snippet + URL for top results.
- **Write `overwrite` parameter** (#613) — must be `true` to replace existing
  files. Prevents accidental overwrites.
- **Edit `replace_all` parameter** (#614) — replace all occurrences of
  `old_str` in a single call.
- **Fuzzy `old_str` matching** (#617) — Edit tool suggests closest match when
  exact `old_str` not found (whitespace normalization + similarity scoring).
- **Stale file detection** (#618) — Edit checks file mtime before applying;
  warns if the file changed since the model last read it.
- **Pre-flight input validation** (#612) — tool arguments validated before
  the approval prompt, not after. No more approving a tool call only to get
  a validation error.
- **Parameter rename** (#619) — `path` → `file_path` across all tool schemas
  for consistency. Both names accepted for backward compatibility.

#### Sub-agent System (#631–#635)
- **Built-in sub-agents** (#631) — `task`, `explore`, `plan` agents available
  out of the box.
- **Fork sub-agent** (#632) — sub-agents forked from the parent session
  context, inheriting conversation history.
- **Background sub-agent execution** (#633) — sub-agents run in background
  with progress tracking.
- **Git worktree isolation** (#634) — each sub-agent gets its own git worktree,
  preventing concurrent file conflicts.
- **Verify agent overhaul** (#635) — default-deny write access for verification
  agents. Read-only by default, explicit opt-in for mutations.

#### Context & Compaction (#638–#642)
- **Context analysis struct** (#638) — per-tool token breakdown with duplicate
  file read detection. Enriched context warnings show top token consumers.
- **Microcompact** (#639) — lightweight tool result aging between full
  compactions. Old Read/Bash/Grep results replaced with stubs, no API call.
- **Partial compaction** (#640) — compacts oldest half of context, preserving
  recent messages and original task intent.
- **Streaming Bash output** (#641) — `EngineEvent::ToolProgress` streams
  Bash stdout/stderr line-by-line to the TUI during execution.
- **Bash smart summary** (#642) — large command output stored in full but
  summarized in context (head + tail + line count).

#### Session & Recovery (#622–#626)
- **Network-drop detection** (#622) — `NetworkError` variant distinguishes
  connection drops from clean stream ends. Partial responses discarded.
- **Interrupted turn recovery** (#623) — banner on session resume when the
  previous turn was interrupted.
- **Session titles & mode persistence** (#624) — sessions get auto-generated
  titles; approval mode persisted across resumes.
- **Ctrl+R reverse history search** (#625) — interactive overlay for searching
  command history.
- **Away-summary banner** (#626) — on session resume, shows what happened
  since the user left.

#### Other Features
- **TodoWrite tool + context warning** (#621) — persistent task tracking;
  warning at 80% context usage.
- **Model aliases & /key command** (#630) — `/model` redesigned with alias
  support; `/key` manages API keys interactively.
- **Unified diff preview** (#607) — syntax-highlighted unified diff with
  context lines for Edit/Write previews.

### Changed
- **System prompt** (#602) — aligned with Claude Code conventions for tool
  usage instructions, project context, and behavioral guidelines.
- **Compaction prompt** (#604) — 9-section summarization with `<analysis>`
  scratchpad for higher-quality summaries.
- **Compaction circuit breaker** (#603) — stops retrying after 3 consecutive
  compaction failures.
- **Progressive head-truncation** (#605) — on context overflow, truncates
  oldest messages before falling back to full compaction.
- **Provider descriptions** (#650) — removed inaccurate "Fast inference" and
  "Meta-provider" labels. "Local, no API key" now derived from
  `ProviderType::requires_api_key()`.

### Removed
- **AstAnalysis tool** (#611) — tree-sitter analysis removed from tool
  registry. Post-edit syntax verification was removed in v0.1.18; this
  cleans up the remaining dead tool definition.

### Refactored
- **`tool_dispatch.rs` split** (#643, #646) — 600-line monolith decomposed
  into `tool_dispatch.rs`, `sub_agent_dispatch.rs`, and `approval_flow.rs`.
- **`TurnState` struct** (#645, #647) — 15+ parameters bundled into a single
  struct, threaded through the inference loop.

### Testing
- All 286 tests pass across 4 crates
- Clean clippy (zero warnings), clean fmt
- CI: Ubuntu, macOS, Windows

## [0.1.20] - 2026-03-28

### Added
- **Allow `/tmp`, `$TMPDIR`, and `/dev/*` without confirmation** (#560) —
  temporary directories and device files are now auto-approved in Auto mode,
  removing unnecessary confirmation prompts for common scratch-space operations.

### Fixed
- **Skip paths inside quoted strings in bash path lint** (#562) —
  `lint_bash_paths()` now ignores paths embedded within single- or double-quoted
  strings, eliminating false-positive "outside project" warnings for commands
  like `grep "pattern" /some/path`.

## [0.1.19] - 2026-03-24

### Fixed
- **Filter `<|begin_of_box|>` / `<|end_of_box|>` tokens from streamed output**
  (#550) — these special tokens were leaking into user-visible assistant
  responses. Added to the `SPECIAL_TOKENS` list in `stream_tag_filter.rs` and
  bumped `MAX_TAG_LEN` from 16 to 17. Includes regression tests for
  single-chunk, cross-chunk, and multi-token scenarios.
- **Default `List` tool to non-recursive listing** (#551) — a bare `ls` was
  producing a full recursive project dump. Flipped the `recursive` parameter
  default from `true` to `false` so omitting the parameter gives a shell-style
  top-level listing. Models can still explicitly set `recursive=true`.
- **Normalize tool names from model output to canonical PascalCase** (#548) —
  models sometimes emit tool names in varying cases (e.g. `read`, `READ`,
  `read_file`). Tool dispatch now normalizes to canonical names before lookup.

## [0.1.18] - 2026-03-23

### Fixed
- **Remove post-edit AST syntax verification** (#544) — `verify_syntax_post_edit()`
  no longer runs after Write/Edit. Tree-sitter false positives (for example,
  valid Rust 2024 `&raw[...]`) were worse than no check at all because they
  derailed the model into trying to "fix" correct code. Compiler/runtime checks
  remain the authoritative validation path.
- **Relax insert_message perf threshold on Windows CI** (#543) — avoids flaky
  perf-test failures caused by slower Windows CI timing variance.

## [0.1.17] - 2026-03-22

### Fixed
- **Mouse scroll escape sequences leaking into prompt** (#540) — during
  inference streaming, `tokio::select!` used random fairness, letting engine
  events starve terminal input processing. Mouse escape sequences piled up
  and leaked into the prompt as raw text. Fixed with biased select (terminal
  input first) and batch-draining engine events to reduce redraws.

### Changed
- **Remove hardcoded planning instructions from system prompt** (#530, P3) —
  the Planning section was scaffolding from the Claude 3 Opus era. Modern models
  (Claude 4.x, GPT-4.1, Gemini 2.5) plan natively. Users who need planning
  instructions for weaker local models can add them to `CLAUDE.md`.
- **Context usage via EngineEvent protocol** (#532, P2) — context window
  tracking now flows through `EngineEvent::ContextUsage` instead of global
  `AtomicUsize` statics. The `context` module is now `pub(crate)`. CLI reads
  context percentage from local state updated by events, not from engine globals.
- **DRY: extract `record_tool_result` helper** (#533, P2) — the 5-step
  post-execution sequence (emit result, truncate, persist, track progress,
  track file lifecycle) was duplicated across three execution strategies.
  Now lives in a single function.
- **Clarify "zero IO" in design.md** (#534, P2) — replaced misleading "zero IO"
  with precise statement: zero stdio, direct filesystem access, assumes POSIX.

### Removed
- **Dead code: `ask_continue_or_stop`** (#531, P1) — replaced by async
  `EngineEvent::LoopCapReached` / `EngineCommand::LoopDecision` flow. Zero callers.

## [0.1.16] - 2026-03-20

### Security
- **EmailSend reclassified to LocalMutation** (#525) — previously classified as
  RemoteAction (auto-approved in all modes), EmailSend now requires confirmation
  in Confirm mode to prevent prompt-injection data exfiltration.
- **Bash classifier hardening** (#525) — added interpreter commands (`python -c`,
  `perl -e`, `ruby -e`, `node -e`), nested shells (`sh -c`, `bash -c`),
  `gh api`, `gh auth`, `gh release delete`, and `git clean -f` to
  DANGEROUS_PATTERNS. These bypass vectors now require user confirmation.
- **Bash timeout capped at 300s** (#525) — prevents LLM-controlled DoS via
  arbitrarily large timeout values.
- **DNS rebinding SSRF protection** (#526) — after URL validation passes,
  the hostname is now resolved and all resulting IPs are checked against
  private/internal ranges before the HTTP request is made. Prevents TOCTOU
  attacks where DNS re-resolves to 169.254.169.254 etc.
- **Symlink read bypass** (#526) — `read_file` now canonicalizes the resolved
  path and verifies it still falls within the project root, preventing symlink
  traversal attacks (e.g. `project/link → /etc/passwd`).
- **IMAP search injection** (#529) — user-supplied search queries are now
  sanitized (backslashes and double-quotes escaped) before interpolation
  into IMAP SEARCH commands.

### Fixed
- **Scroll buffer eviction drift** (#528) — `enforce_capacity()` now subtracts
  the visual height (wrapped line count) of each evicted line instead of a flat
  1, preventing scroll position drift with long wrapped lines.
- **`paragraph_scroll()` u16 overflow** (#528) — visual line offset is now
  clamped to `u16::MAX` to prevent silent truncation at narrow terminal widths
  with large buffers.
- **Missing `gh` CLI classifications** (#525) — added `gh repo clone`,
  `gh run watch` (read-only), `gh pr review/comment/close/reopen`,
  `gh issue close/reopen`, `gh release create`, `gh workflow run` (mutation).

### Changed
- **DRY: shared word-wrap algorithm** (#527) — extracted duplicate word-boundary
  wrapping logic from `scroll_buffer` and `wrap_input` into a single
  `wrap_util::visual_line_count()` function.
- **Deduplicate `config_dir`** (#529) — `keystore.rs` now delegates to
  `db::config_dir()` instead of maintaining its own platform-detection code.

## [0.1.15] - 2026-03-18

### Fixed
- **Startup warnings invisible in fullscreen TUI** (#510, #512) — the home-directory
  warning was printed via `eprintln!` before the TUI took over the screen, so users
  never saw it. Warnings are now rendered as styled lines in the TUI scroll buffer,
  consistent with all other startup messages.
- **Empty tool arguments cause JSON parse error** (#513, #514) — when the LLM
  (observed with Anthropic) returned empty or whitespace-only `arguments` for a
  tool call, koda surfaced a raw "Invalid JSON arguments: EOF" error and wasted
  a retry round-trip. Empty args now default to `{}` so tools fall through to
  their own defaults.

## [0.1.14] - 2026-03-18

### Added
- **Post-edit AST syntax verification** (#467, #504) — after Write/Edit, koda-ast
  automatically parses the file with tree-sitter and appends syntax errors to the
  tool result. The LLM gets immediate feedback to self-correct without user
  intervention. Supports Rust, Python, TypeScript, JavaScript, Go, and more.
- **`--resume` CLI flag** (#505, #507) — `--resume <id>` is now the primary flag
  for session resumption (`--session` remains as an alias, `-s` as the short form).
- **Keyboard shortcuts documentation** — user guide now includes a full key binding
  reference table.
- **E2E test suite expansion** (#508) — 13 new end-to-end tests covering Grep,
  Edit, Delete, AST verification, multi-tool execution, and CLI flag regressions.
  Split the 943-line `e2e_test.rs` into 5 focused files (all under 600 lines).

### Fixed
- **`tool_use.input` must be a JSON object** (#501, #502) — Anthropic API returned
  400 errors when the LLM produced empty/null/non-object `arguments`. The provider
  now coerces non-object values to `{}` before sending.
- **Shift+Enter removed, Alt+Enter standardized** (#503, #506) — Shift+Enter was
  unreliable across terminals. Alt+Enter is now the sole newline-insertion key,
  consistently handled in idle, inference, and wizard-input contexts.

### Changed
- **Dependencies** — bumped clap 4.5→4.6, tokio-tungstenite 0.28→0.29,
  unicode-width 0.2.0→0.2.2, tracing-subscriber 0.3.22→0.3.23,
  once_cell 1.21.3→1.21.4, softprops/action-gh-release 2.5→2.6.

## [0.1.13] - 2026-03-17

### Fixed
- **Model output truncated after tool calls** — `CliSink` used `try_send()`
  on a bounded 256-slot channel. When the TUI couldn't drain fast enough
  (e.g., slow terminal redraw during large tool output), `TextDelta` events
  were silently dropped, causing responses to appear cut off (sometimes to a
  single character). Switched to an unbounded channel — the engine produces
  events sequentially and is I/O-bound on LLM streaming, so backlog is
  naturally small.
- **Mouse copy unstable during inference** — the `to_buffer_row` closure
  recalculated scroll position on every Drag event. During inference (sticky
  mode), buffer growth shifted coordinates between MouseDown and MouseUp,
  causing wrong or empty text to be copied. Scroll position is now captured
  once at MouseDown and stored in the `Selection` struct.
- **Scroll position miscalculated** — `scroll_up()` used the full terminal
  height instead of the history area height, both in the idle and inference
  event loops. This caused `max_offset` to be too small.
- **`last_response()` matched markdown HRs** — the separator check accepted
  any line of `─` chars (≥3), including 60-char markdown HRs. Now matches
  exactly 3 `─` characters (the ResponseStart separator).
- **Ctrl+Shift+Y broken on macOS** — most macOS terminals don't distinguish
  Ctrl+Shift+Y from Ctrl+Y. Added **Ctrl+U** as a reliable alternative for
  "copy last response".
- **Drag-selection couldn't cross page boundary** — the `in_history` guard
  on Drag events silently dropped them when the cursor left the viewport.
  Removed the guard; added auto-scroll (1 row/event) at viewport edges.

### Changed
- **Code quality: `tui_context.rs` split** — the 1,355-line god-struct was
  split into `tui_context/{mod.rs, events.rs, menus.rs}` (all under 600
  lines). The `db.rs` monolith was split into `db/{mod.rs, queries.rs,
  tests.rs}`.
- **History navigation refactored** — extracted pure `history_up_index()` /
  `history_down_index()` functions for testability.

### Added
- 10 new unit tests for `tui_context::events` (history persistence,
  truncation, index navigation).
- 8 new unit tests for mouse selection and scroll buffer (cross-page
  selection, rendered content detection, markdown HR regression).
- `cargo audit` verified clean (0 vulnerabilities, 1 allowed warning for
  unmaintained `bincode` via `syntect`).

## [0.1.12] - 2026-03-16

### Fixed
- **Input frozen on launch** — the #458 refactor accidentally dropped the
  `self.draw()` call before the idle `tokio::select!` in the event loop.
  Without it, the viewport never redraws after keystrokes, making the
  textarea appear completely unresponsive. Hotfix release — v0.1.11 is
  unusable.

## [0.1.11] - 2026-03-14

### Fixed
- **Security: drop `sqlx-mysql` transitive dependency** — sqlx default features
  pulled in `sqlx-mysql`, which transitively brought in the `rsa` crate
  (RUSTSEC-2023-0071, timing side-channel). Koda only uses SQLite — set
  `default-features = false` on sqlx, removing `rsa`, `sqlx-mysql`, and ~460
  lines from Cargo.lock. `cargo audit` now shows 0 vulnerabilities (#459)

### Changed
- **Refactor: decompose `inference_loop()`** — extracted token estimation,
  message assembly, overflow detection, and rate-limit helpers into focused
  functions in `inference_helpers.rs` (#455)
- **Refactor: extract `ChunkParser` trait** — unified SSE stream collection
  across all three providers (Anthropic, Gemini, OpenAI-compat) into a shared
  `stream_collector.rs` with per-provider `ChunkParser` implementations (#457)
- **Refactor: extract TUI event loop handlers** — decomposed the 1,200-line
  `tui_context.rs` into `tui_handlers_inference.rs` for inference event
  processing (#458)

### Added
- **Doc-tests** — 7 doc-tests on key pure public APIs: `classify_bash_command`,
  `split_command_segments`, `strip_env_vars`, `mask_key`, `rate_limit_backoff`,
  `truncate_for_display`, `lint_bash_paths` (#461)
- **Dependabot** — enabled vulnerability alerts; created missing `ci`,
  `dependencies`, and `rust` labels for dependabot PRs

### Documentation
- **CLAUDE.md** — rebuilt architecture tree from filesystem (removed 5 stale
  files, added ~15 missing files from v0.1.9–v0.1.10 refactors) (#459)
- **Windows keystore ACL** — documented that `keys.toml` on Windows inherits
  parent directory ACLs (low risk for single-user machines) (#460)

## [0.1.10] - 2026-03-14

### Removed
- **MCP client** — removed the entire MCP client module (`koda-core/src/mcp/`),
  `/mcp` slash command, auto-provisioning, and all integration points.
  First-party tools (koda-ast, koda-email) were already migrated to direct
  library calls in v0.1.9. Standalone MCP server binaries remain for external
  consumers. Net -1,719 lines across 34 files (#443, #444)
- **Capability registry** — removed auto-provisioning of third-party MCP servers.
  Closed #274 (Playwright MCP) as dependent on removed infrastructure
- **`rmcp` dependency** — removed from koda-core (still used by koda-ast and
  koda-email standalone binaries)

### Fixed
- **Stale documentation** — updated CLAUDE.md, DESIGN.md, README.md,
  capabilities.md, and user-guide.md to remove all MCP client references

## [0.1.9] - 2026-03-12

### Added
- **Context Management docs** — new user guide section explaining context loading,
  compaction lifecycle, auto-compaction, purge, and design philosophy
- **`/purge` command** — permanently delete archived (compacted) messages with
  preview stats and y/N confirmation. Supports age filter: `/purge 90d` (#429)
- **Startup nudge** — one-line hint when archived history exceeds 500MB:
  `💡 523MB of archived history — run /purge to clean up`
- **`last_accessed_at` tracking** — sessions table tracks actual activity
  timestamps, enabling age-based purge filtering by real usage
- **`CompactSkip::HistoryTooLarge`** — compaction refuses when history exceeds
  model context window, with clear user-facing warning

### Changed
- **Non-destructive compaction** — `compact_session()` now archives messages
  with `compacted_at` timestamp instead of permanently deleting them.
  Original history preserved in DB for recovery (#428)
- **No sliding window** — `load_context()` loads ALL active (non-compacted)
  messages chronologically. Removed token budgeting, priority-based truncation,
  and `LIMIT 200`. Full model context utilized (#428)
- **Orphan pruning** — `prune_mismatched_tool_calls()` uses symmetric-difference
  of tool_call IDs to drop mismatched tool_use/tool_result pairs. Fixes
  Anthropic API 400 errors from interrupted sessions (#428)
- **No conversation text cap** — removed 20K char cap on compaction
  summarization input. Scales to model capacity instead of hardcoded limit

### Removed
- **Dollar cost estimation** — stripped `cost.rs` (219 lines) and `/cost`
  command. Token counts shown in status bar are sufficient; dollar estimates
  were unreliable across providers (#427)
- **Sliding window** — removed token budgeting, `estimate_tokens()`, and
  priority-based truncation from `load_context()`. Replaced by loading all
  active messages (#428)

### Fixed
- **Orphaned tool_result blocks** — API 400 errors from Anthropic caused by
  mismatched tool_use/tool_result pairs after session interruption or
  compaction boundaries (#428)
- **GitHub Actions Node.js deprecation** — bumped CI/release workflows to
  actions v6 (Node.js 24) (#426)
- **Logs directory** — moved from `.koda_logs/` in project root to
  `~/.config/koda/logs/` (#425)

## [0.1.8] - 2026-03-12

### Added
- **Horizontal overflow indicators** — textarea input shows dim `→` / `←` arrows
  at the edges when content extends beyond the visible width (#416)
- **Paste as collapsible block** — pasted content is inserted as a collapsible
  `<details>` block reference, keeping the input area clean (#244)

### Changed
- **`#![warn(missing_docs)]` on koda-core** — all public items in the engine
  crate now require documentation; ~235 doc comments added (#300)

### Fixed
- **Terminal resize stability** — cursor-aware viewport erase prevents ghost
  prompts and scrollback corruption on resize (#415, #417)
- **Ctrl+L screen refresh** — standard Unix convention cleans up visual
  artifacts from resize reflow; resize warning guides users (#418, #420)
- **Logs moved to `~/.config/koda/logs/`** — no longer creates `.koda_logs/`
  in the project directory

## [0.1.7] - 2026-03-12

### Added
- **Skills system polish** — `/skills` REPL command, `ActivateSkill` tool, E2E tests
  for built-in `code-review` and `security-audit` skills, skills documented in
  system prompt and README (#367)

### Changed
- **Design principles rewritten** — DESIGN.md now states three clear principles:
  Software for One, Clear Boundaries, Make It Work. Removed the old numbered
  decision log in favour of focused architectural guidance (#404)
- **Tool infrastructure simplified** — merged `bash_safety.rs` into `approval.rs`,
  removed `normalize_tool_name()` indirection (tools are always PascalCase),
  collapsed three approval-mode enums into two (Auto/Confirm) (#406, #407)

### Removed
- **Dead code cleanup** — removed `DiscoverTools` tool and trait, `DelegationScope`
  enum, `CreateAgent` placeholder, `model_probe.rs` capability probing, and dead
  git checkpoint/rollback + `FileWatcher` code. ~1,200 lines removed across the
  workspace (#366, #272, #399, #401, #402, #403, #405, #408, #409)

### Fixed
- **Test reliability** — SSE parser tests, dispatch test fixes, session lifecycle
  test with proper shell timeout handling (#384, #385, #386, #398)
- **Parallel tool output** — each tool's banner now appears immediately before its
  own result; previously all banners printed upfront under the first tool's header
  (#410, #411)

## [0.1.6] - 2026-03-11

### Security
- **Keystore TOCTOU fix** — `keys.toml` now created with 0600 permissions atomically
  via `OpenOptions::mode()`, eliminating the window where the file was world-readable
  between `write()` and `set_permissions()` (#387)
- **Gemini API key centralised** — all URL construction goes through `api_url()` helpers,
  removing inline `format!` calls that could leak the key if logged (#389)
- **Proxy credential redaction** — `redact_url_credentials()` strips `user:pass@` from
  all proxy URL log messages (#390)
- **EmailConfig Debug redacted** — custom `Debug` impl shows `[REDACTED]` for password
  field instead of the plaintext value (#391)
- **`.env` in `.gitignore`** — prevents accidental commit of environment files (#392)

### Fixed
- **Removed `unsafe` transmute** in `highlight.rs` — stores `&'static SyntaxReference`
  and creates `HighlightLines` on demand instead of transmuting lifetimes (#388)

## [0.1.5] - 2026-03-11

### Changed
- **Simplified inference loop** — removed phase system, tier system, and OPAR remnants.
  The model now drives execution directly: stream LLM response → execute tool calls → repeat.
  (#354, #355, #357)
- **TUI polish** — removed vestigial tier label from status bar, fixed approval mode
  colors (auto=green, strict=cyan, safe=yellow), model name truncation at 32 chars,
  prompt width uses char count (not byte length), narrow terminal guard (#380)
- **ratatui 0.30** — upgraded from 0.29, migrated tui-textarea 0.7 → ratatui-textarea 0.8,
  crossterm 0.28 → 0.29 (#362)

### Added
- **User guide** — `docs/user-guide.md` covering approval modes, slash commands, file
  references, memory, agents, MCP servers, git checkpointing, headless mode, and
  security model (#299)
- **Capabilities.md refresh** — added `/undo`, `/expand`, `/verbose` commands; approval
  section with mode hotkeys; git checkpointing section; removed stale `/help` (#378)
- **Doc freshness CI gates** — `capabilities_test.rs` verifies slash commands, feature
  keywords, and user guide sections match the codebase (#378)

### Fixed
- **/provider re-prompts for saved API keys** — no longer asks for keys that are
  already stored (#356)
- **Parallel tool display** — concurrent tool executions render correctly (#353, #358)

### Security
- **quinn-proto bumped** 0.11.13 → 0.11.14 — resolves RUSTSEC-2026-0037 (High DoS).
  Not compiled in koda builds (transitive optional dep via reqwest) but flagged by
  cargo audit (#393)

### Documentation
- **DESIGN.md cleanup** — trimmed verbose tables from §14 (viewport), §17 (bash safety),
  §18 (approval) — operational details moved to user guide (#301)
- **Stale docs purge** — removed all phase/tier/agent references from docs, README,
  and code comments (#364, #379)

### Dependencies
- ratatui 0.29 → 0.30 (#362)
- tui-textarea 0.7 → ratatui-textarea 0.8 (#362)
- crossterm 0.28 → 0.29 (#362)
- tree-sitter-go 0.23.4 → 0.25.0 (#359)
- which 7.0.3 → 8.0.2 (#360)
- mail-parser 0.9.4 → 0.11.2 (#361)
- tempfile 3.26.0 → 3.27.0 (#363)
- quinn-proto 0.11.13 → 0.11.14 (#393)

### Testing
- 671 tests across 4 crates (up from 432 in v0.1.4)
- New: doc freshness gates (capabilities commands, feature keywords, user guide sections)

## [0.1.4] - 2026-03-09

### Added
- **Adaptive phase-gated agent loop** (#242) — six-phase state machine:
  Understanding → Planning → Reviewing → Executing → Verifying → Reporting.
  Structural detection via `(current_phase, has_tool_calls, tool_types)` decision tree.
  - `PhaseTracker` with high-water mark, plan approval tracking, review results
  - `TaskIntent`-based initial expectations (file-specificity heuristic)
  - Tier-aware `prompt_hint()` — different guidance per phase per model tier
  - Phase transitions: escalation (Executing → Understanding on tool failure),
    封驳/rejection (Reviewing → Planning on review failure)
- **Phase-aware tool approval** (#242 step 2) — `check_tool()` now consults
  the current phase:
  - Understanding/Planning: writes require confirmation even in Auto mode
  - Executing with approved plan: writes auto-approved
  - Destructive operations: hardcoded floor of NeedsConfirmation regardless of phase
  - `ToolApproval::Notify` variant for de-escalation
- **Phase flow log** (#242 step 3) — `Role::Phase` messages stored in the
  existing messages table. Dual-consumer format: human-readable summary for
  LLM self-awareness + JSON metadata for the InterventionObserver.
  `PhaseTransition` struct with trigger labels (text_only_after_reads,
  simple_task_shortcut, plan_complete, review_passed, 封驳, escalation, etc.)
- **InterventionObserver** (#242 step 4) — per-phase override frequency tracker
  that learns from user behavior. Records auto/override data points at phase
  gates. Autonomy score (0.0–1.0) with configurable threshold. Persists to
  `~/.config/koda/intervention_priors.json`. Cold start defaults to cautious.
- **Folder-scoped permissions** (#218) — three safety layers:
  - Startup warning when `project_root` equals `$HOME`
  - `is_outside_project()`: file tool path args checked against project root
    (hardcoded NeedsConfirmation floor)
  - `lint_bash_paths()`: pre-execution heuristic analysis of bash commands for
    `cd` escapes, absolute paths, and `../` traversals outside project root

### Changed
- **Observe-and-adapt tier system** — all models start at Standard; `TierObserver`
  promotes to Strong after 3 successful tool-use turns, demotes to Lite after
  2+ hallucinated names or malformed args. Name-based tier guessing removed.
- **Context window from API** — `query_and_apply_capabilities()` queries the
  provider API for actual context window and max output tokens. Falls back to
  hardcoded lookup.
- **Decoupled resource limits** — iteration cap (200), parallel tools (always on),
  and auto-compact threshold (85%) are now the same for all tiers.
- **Cloud CLI safe list narrowed** — `gcloud`, `bq`, `aws`, `az` restricted to
  read-only subcommands. Destructive cloud ops now require approval.
- **`sed -i` / `sed --in-place`** added to DANGEROUS_PATTERNS — in-place editing
  via sed is now flagged as destructive.

### Fixed
- **Path scoping key mismatch** — `is_outside_project()` now checks `"path"` key
  (matching actual tool schema) instead of `"file_path"` which never matched.
- **`InterventionObserver::save()`** — logs errors via `tracing::warn` instead
  of silently swallowing write failures.
- **`inference_recovery_test.rs`** — added `required-features = ["test-support"]`
  to Cargo.toml (was breaking bare `cargo test`).

### Refactored
- **`tui_app.rs` god function** (#209) — 1,456-line `run()` split into
  `InputRouter`, `CommandDispatcher`, `ModelSwitcher`, `InferenceRunner`,
  `SessionManager`, and `CompactionManager`. Main function reduced to 66 lines.

### Testing
- 432 tests across 4 crates (up from 489 in v0.1.3 — test consolidation)
- New: 32 phase tracker tests, 10 intervention observer tests, 18 approval
  path-scoping tests, 12 bash path lint tests, 3 integration tests

## [0.1.3] - 2026-03-06

### Added
- **Model-adaptive architecture** — `ModelTier` enum (Strong/Standard/Lite) auto-detected from model name + provider
  - Strong: minimal prompts, lazy tool loading, parallel execution, 90% auto-compact
  - Standard: full prompts, all tools, 80% auto-compact (backward compatible)
  - Lite: verbose prompts, sequential execution, 70% auto-compact, 50 iteration cap
  - CLI override: `--model-tier strong|standard|lite`
  - Agent config: `"model_tier": "strong"` in JSON
  - Displayed in status bar: `claude-sonnet-4-6 [Strong]`
- **Context window auto-detection** — maps model name to actual context size
  - Opus: 32K → 200K, Gemini 2.5: 32K → 1M, GPT-4o: 32K → 128K
  - Eliminates premature compaction (Opus was using 16% of available context)
- **Rate limit retry** — exponential backoff (2/4/8/16/32s) for 429 errors, up to 5 retries
- **DiscoverTools** tool — on-demand tool schema injection by category (agents, skills, web, memory, ast, email)
  - Strong tier loads 9 core tools + DiscoverTools (~850 tokens vs ~2000)
  - 57% reduction in per-turn tool overhead for Strong tier
- **RecallContext** tool — search or recall older conversation turns that scrolled out of the sliding window
- **Task phase state machine** — auto-detects Understanding → Planning → Executing → Verifying → Reporting
- **Intent classifier** — rule-based task classification with agent/skill suggestions (zero LLM cost)
  - "write tests" → testgen, "find all uses" → scout, "review" → review skill
- **Built-in scout agent** — read-only codebase explorer (Read, List, Grep, Glob), max 10 iterations
- **Built-in planner agent** — strategic task decomposition (read-only), max 5 iterations
- **Built-in verifier agent** — quality verification (Bash, Read, Grep), max 8 iterations
- **Sub-agent model routing** — sub-agents respect their own provider/model when explicitly set
- **Plan-before-execute** — system prompt instructs planning for >3-step tasks
- **Self-review instruction** — verify feasibility before executing multi-step plans
- **koda-email MCP server** — email read/send/search via IMAP/SMTP (any provider)

### Fixed
- **Thinking tokens in cost** — `estimate_turn_cost()` now includes thinking tokens at output rate. Opus with extended thinking budget no longer underreports cost by 2-3x.
- **Token estimation calibration** — chars/3.5 heuristic (was chars/4) for better accuracy with code
- **`__INVOKE_AGENT__` sentinel removed** — InvokeAgent handled at dispatch level, no more magic strings
- **Email tool normalizer mappings** — EmailRead/Send/Search properly normalized from lowercase

### Testing
- 489 tests across 4 crates (up from 284 in v0.1.2)
- New: model tier tests, context window tests, rate limit tests, DiscoverTools tests, RecallContext tests, task phase tests, intent classifier tests, email MCP integration tests

## [0.1.2] - 2026-03-06

### Added
- **Inline TUI** — ratatui `Viewport::Inline` with persistent input + status bar ([#70](https://github.com/lijunzh/koda/issues/70))
  - Type-ahead during inference (input queued while model runs)
  - Inline approval widget (arrow-key approve/reject/feedback)
  - Status bar: model name, approval mode, context meter (`████░░ 5%`), elapsed time
  - Dynamic viewport expansion: input area grows with multi-line text (2–10 rows)
  - Paste detection: multi-line paste enters text mode instead of submitting
- **Streaming markdown renderer** — headers, **bold**, *italic*, `code`, fenced blocks with syntax highlighting, lists, blockquotes, horizontal rules
- **Tab completion** — three modes:
  - Slash commands: `/d` + Tab → dropdown select (`/diff`, `/diff commit`, `/diff review`)
  - `@file` paths: `@src/m` + Tab → dropdown with filesystem walking (case-insensitive)
  - `/model` names: `/model gpt` + Tab → dropdown with substring matching
- **Compaction module** — `koda-core::compact` with pure logic, zero UI deps. Shared by TUI and headless modes
- **Alt+Enter** for multi-line input

### Fixed
- **TUI auto-compaction** — was calling `println!` inside raw mode, corrupting the viewport
- **API key echoing** — onboarding now uses `rpassword` for silent input
- **Path traversal in @file** — `@../../etc/passwd` now blocked by `safe_resolve_path()`
- **Select menu cleanup** — leftover menu items no longer linger after `/provider`, `/model`
- **Rendering path consistency** — all slash commands use crossterm; approval widget fixed
- **Event clone in hot path** — `TextDelta` events no longer cloned during streaming
- **Lock poisoning** — `runtime_env` recovers gracefully instead of panicking
- **Raw mode RAII guard** — `select_menu` restores terminal on panic

### Changed
- **Legacy cleanup** — deleted ~550 lines of dead code (`commands.rs`, old `handle_compact`, ANSI helpers)
- **DRY style helpers** — `ok_msg`/`err_msg`/`dim_msg`/`warn_msg` shared from `tui_output.rs`
- **Dropped rustyline** — replaced by `tui-textarea` widget

### Removed
- `app.rs` (864 lines) — legacy rustyline event loop
- `display.rs` (922 lines) — legacy terminal output formatting
- `markdown.rs` (564 lines) — legacy ANSI markdown renderer (replaced by `md_render.rs`)
- `confirm.rs` (104 lines) — legacy confirmation prompts

### Testing
- 284 tests across `koda-core` and `koda-cli`
- New: 12 compaction tests (7 unit + 2 E2E + skip/boundary), 12 markdown tests, 19 completer tests, 2 path traversal tests

## [0.1.1] - 2026-03-05

### Added
- **Async REPL event loop** — readline runs on a dedicated OS thread; inference, UI rendering, and approval prompts run concurrently via `tokio::select!`
- **Tool output expand/collapse** — `/expand N` reprints full output; `/verbose` toggles persistent expansion
- **TodoRead tool** — read and display task lists from the database
- **Todo list display** — active tasks shown after each turn with highlighting
- **Dev workflow guidance** — system prompt teaches best practices for development workflows
- **Pre-confirmation diff previews** — see exactly what Edit/Write/Delete will change before approving
- **Redundant diff skip** — suppress post-execution diff when preview was already shown
- **Persist provider/model** — last-used provider and model restored on startup
- **Diff background colors** — colored diff output with smarter shell error display
- **Interactive session resume** — `/sessions` shows an arrow-key picker to switch sessions mid-REPL
- **Session recovery** — orphaned tool calls from interrupted sessions are cleaned up on resume

### Fixed
- **Panic on multi-byte chars** — think_tag_filter no longer panics on emoji/CJK in thinking blocks
- **AstAnalysis approval** — now correctly classified as read-only (was requiring confirmation in Normal mode)
- **REPL survives inference errors** — API failures print an error and return to prompt instead of exiting
- **Improved TodoWrite prompts** — more reliable tool usage by small models

### Changed
- **rmcp** upgraded from 0.16 to 1.1

### Removed
- **Bottom bar / ANSI scroll regions** — reverted due to fundamental incompatibility with terminal scrollback. See [#57](https://github.com/lijunzh/koda/issues/57) for the TUI migration plan.

### Known Limitations
- **No type-ahead during inference** — input is not accepted while the model is running. Planned for v0.1.2 via a TUI framework migration ([#57](https://github.com/lijunzh/koda/issues/57)).

### Testing
- 372 tests across `koda-core` and `koda-cli`

## [0.1.0] - 2026-03-04

First release of `koda-core` and `koda-cli` as separate crates.

### Architecture
- **Workspace split**: `koda-agent` (single crate) → `koda-core` (library) + `koda-cli` (binary)
  - `koda-core`: pure engine with zero terminal dependencies
  - `koda-cli`: CLI frontend, produces the `koda` binary
  - `cargo install koda-cli` replaces `cargo install koda-agent`
- **Channel-based approval**: Async `EngineEvent::ApprovalRequest` / `EngineCommand::ApprovalResponse` over `tokio::mpsc` channels — transport-agnostic
- **CancellationToken**: Replaces global `AtomicBool` interrupt flag
- **KodaAgent**: Shared, immutable agent resources (tools, prompt, MCP registry). `Arc`-shareable
- **KodaSession**: Per-conversation state (DB, provider, settings, cancel token). `run_turn()` replaces 15-parameter `inference_loop()` call

### Added
- **ACP server** (`koda server --stdio`): JSON-RPC server over stdio implementing the Agent Client Protocol for editor integration (Zed, VS Code, etc.)
  - Full ACP lifecycle: Initialize → Authenticate → NewSession → Prompt (streaming) → Cancel
  - All 19 EngineEvent variants mapped to ACP protocol messages
  - Bidirectional approval flow over JSON-RPC

### Testing
- 360 tests across `koda-core` and `koda-cli`
- All CI checks passing: `cargo fmt`, `clippy -D warnings`, `test`, `doc`
