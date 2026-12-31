# Local AI Studio

[![CI](https://github.com/MattFor/local-ai-studio/actions/workflows/ci.yml/badge.svg)](https://github.com/MattFor/local-ai-studio/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/MattFor/local-ai-studio)](https://github.com/MattFor/local-ai-studio/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![|](https://img.shields.io/badge/-6e7681?style=flat)
[![Discord](https://img.shields.io/badge/Discord-5865F2?logo=discord&logoColor=white)](https://discord.gg/T2yNra8A9x)
[![Ko-fi](https://img.shields.io/badge/Ko--fi-FF5E5B?logo=kofi&logoColor=white)](https://ko-fi.com/mattfor)

A popup chat for local Ollama models, plus a terminal hub for AI services and coding-agent usage.

![The hub shows a month of token use for five coding agents, then one agent by project, then how much of each plan is left. A local model then answers a bash question in the chat](docs/images/showcase.gif)

Super+R opens a chat with a model that runs on the same computer. The hub beside it answers the other question: which
coding agent used how many tokens, on which project, and how much of the plan is left.

## Features

- Chat with a local Ollama model from any window. Each reply shows its total time, the time to the first token and the speed.
- The model can act: read the previous window or the selection, find and edit files, run commands, fetch pages.
- Four approval modes. Manual asks before each change, Auto before a risky one, Free for all never, and Sandbox locks commands in.
- One usage view for Claude Code, Codex, Antigravity, Cursor and Vibe, on every machine: by model, project, session or hour.
- Plan limits at a glance: how much is left, how fast it goes and when it runs out.
- Agents that sort a folder. Nothing moves until the plan is accepted.

## Requirements

- Linux, Ollama, and a terminal emulator.
- Optional: `wmctrl`, `xdotool` and ImageMagick for the X11 popup; GTK 3 for the tray; `sqlite3` for some agent logs.

## Install

```sh
git clone https://github.com/MattFor/local-ai-studio.git
cd local-ai-studio
./install.sh
```

`./install.sh --no-bind` skips the XFCE Super+R shortcut. Other desktops: bind a key to `local-ai-studio-toggle`.

## Usage

```sh
local-ai-studio          # chat in this terminal
local-ai-studio-toggle   # show, hide or start the popup
ai-hub                   # hub menu
ai-hub stats --by model  # usage of the last 30 days
ai-cli help              # service and agent commands
ai-cli on                # start Ollama
ai-cli status            # services, tools and models
```

Config is optional. With no file, the programs use one Linux machine and Ollama on `127.0.0.1:11434`. Keys, paths and remotes: [docs/config.md](docs/config.md). Chat keys and tools: [docs/usage.md](docs/usage.md).

## Building

```sh
cargo build --release --locked
cargo test --locked
```

## Contributing

Issues and pull requests are welcome; see [CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT, see [LICENSE](LICENSE). By [MattFor](https://github.com/MattFor).
