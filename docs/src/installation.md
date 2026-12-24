# Installation

Koda runs on macOS and Linux.

**Homebrew** (Apple Silicon Macs and Linux):

```bash
brew tap lijunzh/koda
brew install koda
```

**Cargo** (any Mac or Linux with the current stable Rust and a C compiler; the way to install
on an Intel Mac, which has no prebuilt binary):

```bash
cargo install koda-cli --locked
```

**A release binary:** each [GitHub release](https://github.com/lijunzh/koda/releases) has
archives for Apple Silicon Macs (`aarch64-apple-darwin`) and Linux on x86_64 and ARM64.
Unpack one and put `koda` and `koda-logs` on your `PATH`.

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

```bash
brew upgrade koda                   # Homebrew
cargo install koda-cli --locked     # Cargo
```

Koda tells you when a newer version is out. An open desktop app offers to restart into it
([Updates and the server](./desktop-app.md#updates-and-the-server)). The
[changelog](https://github.com/lijunzh/koda/blob/main/CHANGELOG.md) says what changed.

## Uninstalling

```bash
koda serve --uninstall              # if you had it start at login
koda serve --stop
brew uninstall koda                 # or: cargo uninstall koda-cli
rm -rf ~/.config/koda               # Koda's settings, keys, sessions, logs and worktrees
rm -rf ~/Applications/Koda.app      # the desktop app, if you opened it
rm -rf ~/Library/"Application Support"/Koda   # and what its Browser kept
```

A worktree that Koda made can hold work you haven't committed: look in
`~/.config/koda/worktrees` first.
