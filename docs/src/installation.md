# Installation

Koda runs on macOS and Linux, as one binary.

## Install

**Homebrew** (Apple Silicon Macs and Linux):

```bash
brew tap lijunzh/koda
brew install koda
```

**Cargo** (any Mac or Linux with the current stable Rust; this is the way to
install on an Intel Mac, which has no prebuilt binary):

```bash
cargo install koda-cli --locked
```

**The desktop app** comes with the Homebrew install on an Apple Silicon Mac.
There's nothing to download or drag into Applications:

```bash
koda app
```

The first run puts Koda.app in `~/Applications` (your own Applications
folder, not the system's `/Applications`) and opens it. From then on, open it
from Launchpad, Spotlight or the Dock like any app. See [The desktop
app](./desktop-app.md).

**A release binary:** each [GitHub
release](https://github.com/lijunzh/koda/releases) has archives for Apple
Silicon Macs (`aarch64-apple-darwin`) and Linux on x86_64 and ARM64. Unpack
one and put `koda` on your `PATH`.

**From source:**

```bash
git clone https://github.com/lijunzh/koda.git
cd koda && cargo build --release -p koda-cli
# the binary is target/release/koda
```

## What Koda needs from the system

- **Linux: bubblewrap,** for the [sandbox](./sandbox.md) every command runs
  in: `apt install bubblewrap`, `dnf install bubblewrap` or `pacman -S
  bubblewrap`. Without it nothing contains a command, so Koda asks before
  every command and edit, even in Auto, its default [trust
  mode](./approval.md#what-asks-in-auto), and Plan refuses commands. macOS
  has its sandbox built in.
- **Poppler, to read PDFs** (optional): `brew install poppler` on macOS,
  `apt install poppler-utils` on Debian and Ubuntu. Without it a short PDF
  still reaches a Claude model whole; see [PDFs](./attachments.md#pdfs).

## First run

```bash
koda
```

The first time, Koda opens its provider picker: choose a provider and enter
its API key, which Koda keeps in its local database, or give the address of a
local server (LM Studio, Ollama, llama.cpp, vLLM). A first run that already
names one skips the picker: `--provider`, `--base-url` (Koda takes the
provider from the address) or a model alias such as `--model claude-opus`.
See [Providers & model aliases](./providers.md).

To set Koda up by hand instead, export your provider's key (such as
`ANTHROPIC_API_KEY`; [Environment variables](./environment.md) lists them),
and copy what you need from the [sample config.toml](./config-sample.md)
into `~/.config/koda/config.toml`.

Then type a request, or follow the [Quickstart](./quickstart.md) through a
first session. `/help` lists the commands and keys.

## Try it free on your Mac

No API key? Run Koda on a local model:

```bash
brew install llama.cpp
koda --oss
```

Koda starts the model, runs your session on it, and stops it when you quit:
Qwen3.8-Flash-Next on a 128 GB Mac (a 105 GB download, once), or a 1 GB
quick try anywhere else. See [Local models](./local-models.md).

## Updating

```bash
brew upgrade koda                   # Homebrew
cargo install koda-cli --locked     # Cargo: installs the newest version over the old
```

After `brew upgrade koda`, an open desktop app offers to restart into the new
version; otherwise `koda app` installs and opens it. Either way the app and
`koda` stay one version ([Updates and the server](./desktop-app.md#updates-and-the-server)).

The TUI tells you when a newer version is out (it asks crates.io). The
[changelog](https://github.com/lijunzh/koda/blob/main/CHANGELOG.md) says what
each version changed.

## Uninstalling

```bash
brew uninstall koda                 # or: cargo uninstall koda-cli
rm -rf ~/.config/koda               # Koda's settings, keys, sessions and logs
rm -rf ~/Applications/Koda.app      # the desktop app, if you opened it with `koda app`
```
