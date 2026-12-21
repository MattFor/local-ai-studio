# Usage

## Chat

| Key               | Action                                         |
|-------------------|------------------------------------------------|
| Enter / Alt+Enter | Send. While a reply runs, Enter queues a note. |
| Ctrl+T            | Thinking on or off.                            |
| Ctrl+O            | Cycle Auto routing and installed models.       |
| Ctrl+E            | Show or hide the last reply's thinking.        |
| Ctrl+Y            | Copy the last code block, or the whole reply.  |
| Ctrl+L            | New conversation.                              |
| Up / Down         | Earlier prompts.                               |
| PgUp / PgDn       | Scroll.                                        |
| Tab               | Chat, agents, stats.                           |
| F2                | Approval mode.                                 |
| Esc               | Stop a reply, otherwise hide the window.       |
| Ctrl+Q            | Quit.                                          |

On the agents tab: arrows select, Enter applies a plan, `d` discards it, `u` undoes applied moves, `x` stops an agent.

On the stats tab, `c` cycles local stats, every model's usage, and plan limits.

## Where the model runs

1. Ollama at `ollama_url` (default `http://127.0.0.1:11434`).
2. Otherwise the configured `peer`, through an SSH or Tailscale tunnel.
3. Otherwise the chat says that no local model is reachable. Ctrl+R retries.

The Studio uses local models only. Tools run on the machine that opened the chat.

## Tools

The model may call these without a separate install unless noted:

- `view_screen`, `read_selection`, `read_app` (`app-text`), `read_terminal`
- `find_files`, `search_text`, `read_file`, `write_file`, `edit_file`, `view_image`
- `run_command`, `run_code`, `launch`, `window`, `gui`, `type_in_terminal`
- `web_search` when SearXNG answers, `fetch_page`
- `run_remote` when `remote_hosts` is set
- `calculate`, `dictionary`, `system_status`, `media`, `remind`, `set_clipboard`
- `remember`, `forget`, `start_agent`
- `tracker` when that program is installed

## Approval modes

F2 switches the mode. Every mode reads files, looks at windows, searches and fetches pages without a question. Files that look like keys, tokens or secrets are the exception: only Free for all reads them unasked.

| Mode         | Commands and changes                                                                         |
|--------------|----------------------------------------------------------------------------------------------|
| Manual       | Asks before everything that does more than look.                                             |
| Auto         | Asks before it deletes, stops or escalates, and before it touches keys, tokens or secrets.   |
| Free for all | Never asks.                                                                                  |
| Sandbox      | Runs commands in bubblewrap and refuses keys, tokens and secrets. Remote hosts only look on. |

- A command only counts as looking when every word is plain and the program is known to change nothing. Variables, file patterns, redirections and wrappers such as `env` or `xargs` end that.
- Auto also asks when a command builds its words while it runs, such as `$(…)` or `$NAME`. It does not ask before it runs a program or a script, such as `python3 x.py`.
- The sandbox has no network and one writable folder. It hides `/run`, live sockets, environment variables and every hidden file and folder in the home except installed toolchains. Other files stay readable.
- `calculate` never asks. It runs in a stricter sandbox that shows only the installed programs.

## The ai hub

`ai-hub` opens the menu. Letters jump to an item. Programs that need the terminal take it over and return when they exit.

`ai-cli COMMAND` runs a service or agent command. `ai-cli help` lists the commands. `ai-cli NAME` starts an installed agent CLI by id or alias.

`ai-cli on` starts Ollama and any configured compose stack or web app. `ai-cli stop` stops those services and leaves Docker running. `ai-cli remote` talks to Ollama on another Tailscale machine when Tailscale is installed.

A shell function named `ai` can open `ai-hub` with no arguments and pass every other argument to `ai-cli`.

## Files

- Config: `${XDG_CONFIG_HOME:-$HOME/.config}/local-ai-studio/config.json`
- Data: `data_dir` in [config.md](config.md)
- State: `${XDG_STATE_HOME:-$HOME/.local/state}/local-ai-studio` and `.../ai`
- Stats store timings, token counts and model names. They do not store prompts or replies.
- Chat archives can contain private prompts and tool output. The history folder is owner-only.

## Popup

`local-ai-studio-toggle` shows, hides or starts the popup. On X11 with `wmctrl` and `xdotool` it finds the window by title. Without those tools it starts the terminal.

`LAS_TERMINAL` or config `terminal` selects the emulator. Otherwise the toggle tries xfce4-terminal, alacritty, kitty, foot, wezterm, gnome-terminal, konsole, xterm, then `x-terminal-emulator`.

`install.sh` binds Super+R on XFCE. Pass `--no-bind` to skip that. `LAS_SHORTCUT` changes the XFCE key.
