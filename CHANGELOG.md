# Changelog

## [1.0.0] - 04:09 CET 20-12-2026

First public release.

### Added

- `local-ai-studio`: chat with a local Ollama model in a terminal or in a popup. Each reply shows the model, total time,
  time to first token and tokens per second.
- Approval modes: Manual asks before changes, Auto asks before risky actions, Free for all skips prompts, and Sandbox
  isolates commands.
- Tools for the model: the previous window, the selection, files, a program's accessibility text, and web search through
  SearXNG.
- Folder sorting by an agent under `$HOME`. Nothing moves until you accept the plan.
- Usage stats for this app and the installed coding-agent CLIs, per app and machine, per model and per folder, over a
  range picked with `f`.
- `ai-hub`: starts or stops Ollama, launches the installed agent CLIs, and shows their usage and plan limits.
- Optional `config.json` for paths, models, a remote Ollama peer, remote machines, compose stacks, a web UI, extra menu
  items and extra chat databases. With no file, everything runs on one Linux machine with Ollama.

[1.0.0]: https://github.com/MattFor/local-ai-studio/releases/tag/v1.0.0
