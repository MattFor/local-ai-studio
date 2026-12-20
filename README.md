# Local AI Studio

[![CI](https://github.com/MattFor/local-ai-studio/actions/workflows/ci.yml/badge.svg)](https://github.com/MattFor/local-ai-studio/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/MattFor/local-ai-studio)](https://github.com/MattFor/local-ai-studio/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A popup chat for local Ollama models, plus a terminal hub for AI services and coding-agent usage.

![The popup answering a short bash question from a local Ollama model, with timing for the reply](docs/images/chat-answer.png)

## Features

- Chat with a local Ollama model. Each reply shows the model, total time, time to first token and tokens per second.
- Approval modes: Manual asks before changes, Auto asks before risky actions, Free for all skips prompts, Sandbox isolates commands.
- Tools: the model can read the previous window, the selection, files, a program's accessibility text, and the web when SearXNG is up.
- Agents sort files in one folder under `$HOME`. Nothing moves until you accept the plan.
- Stats cover this app and installed coding-agent CLIs. Optional remotes and extra chat databases come from config.
- `ai-hub` starts or stops Ollama, launches installed agent CLIs, and shows usage and plan limits.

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
