# Changelog

## [Unreleased]

### Changed

- Commands are read the way bash reads them. One that hides or builds its words (`$(…)`, a variable, `xargs`) asks in Auto
  and Manual. One with a file pattern, a redirection or a wrapper such as `command` no longer passes as only looking, so
  Manual asks.
- In Sandbox mode every command runs in the sandbox, also one that only looks. The sandbox no longer shows hidden files
  and folders of the home, live sockets or environment variables, so commands such as `ps` and `tmux` find nothing there.
- `search_text` skips files named like keys, tokens or secrets unless you name their folder.

### Fixed

- `calculate` could reach files, the Docker socket and the sockets of other programs. It now sees only the installed
  programs.
- `command rm`, `find -delete`, `rm` inside a group, a substitution or `sh -c`, and paths to secrets spelled with quotes or
  patterns no longer run without a question in Auto.
- Text typed into a terminal is checked even when Enter follows in a second step.
- More files count as secrets: `tea`, Docker, `rclone`, PostgreSQL, npm and Git logins, `.pem` files, other SSH key names
  and browser passwords.
- Two quick presses of the shortcut no longer open two windows.
- `app-text` removes control characters from window titles and page text.
- Updated the TLS library and its list of trusted certificate authorities.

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
