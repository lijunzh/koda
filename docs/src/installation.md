# Installation

Koda runs on macOS and Linux.

**Homebrew** (Apple Silicon Macs and Linux):

```bash
brew tap lijunzh/koda
brew install koda
```

**Cargo** (any Mac or Linux with the current stable Rust and a C and C++ compiler; the way to
install on an Intel Mac, which has no prebuilt binary):

```bash
cargo install koda-cli --locked
```

**A release binary:** each [GitHub release](https://github.com/lijunzh/koda/releases) has
archives for Apple Silicon Macs (`aarch64-apple-darwin`) and Linux on x86_64 and ARM64.
Unpack one and put `koda`, `koda-logs` and, on a Mac, `koda-dictation` in one folder on
your `PATH`. On Linux these, and Homebrew's,
need glibc 2.39 or newer, as in Ubuntu 24.04, Debian 13, Fedora 40 and RHEL 10
(`ldd --version` says yours). On an older system, install with Cargo.

**The desktop app** comes with the Homebrew install on an Apple Silicon Mac. `koda app`
puts it in `~/Applications` and opens it ([The desktop app](./desktop-app.md)).

**From source:** `cargo build --release -p koda-cli` in a clone of the
[repository](https://github.com/lijunzh/koda) makes `target/release/koda`.

## What Koda needs from the system

- **Linux: bubblewrap,** for the [sandbox](./sandbox.md) every command runs in: `apt install
  bubblewrap`, `dnf install bubblewrap` or `pacman -S bubblewrap`. Without it nothing
  contains a command, so Koda asks before every command and edit, and Plan refuses
  commands. macOS has its sandbox built in.
- **Poppler, to read [PDFs](./attachments.md#pdfs)** (optional): `brew install poppler`, or
  `apt install poppler-utils`.

## First run

Run `koda` in a project. The first time, it asks for a [provider](./providers.md) and its API
key; `/provider` changes them later. The [Quickstart](./quickstart.md) goes on from there.

**No API key?** On a Mac, this downloads a model once and runs it for you
([Local models](./local-models.md)):

```bash
brew install llama.cpp
koda --oss
```

## Updating

With Homebrew:

```bash
brew upgrade koda
```

With Cargo:

```bash
cargo install koda-cli --locked
```

Koda tells you when a newer version is out, in the terminal with the command that fits your
installation. An open desktop app offers to restart into it
([Updates and the server](./desktop-app.md#updates-and-the-server)). The
[changelog](https://github.com/lijunzh/koda/blob/main/CHANGELOG.md) says what changed.

## Uninstalling

Close the desktop app and every Koda window first, or they start the server again. If you had the
server start at login, run `koda serve --uninstall`.

```bash
koda serve --stop
brew uninstall koda
```

With Cargo it is `cargo uninstall koda-cli`. What Koda kept is still there: its settings, keys,
threads and logs, but also the `AGENTS.md`, agents and skills you wrote, and worktrees that may hold
work you haven't committed. Copy what you want to keep, then delete it with the app:

```bash
rm -rf ~/.config/koda ~/Applications/Koda.app ~/Library/"Application Support"/Koda
```
