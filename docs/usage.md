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

A click on a tab's name opens it. The stats tab has its own keys: see [Stats](#stats).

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

`ai-hub` opens the menu. Letters jump to an item. A click selects an item and a second click opens it. Programs that need the terminal take it over and return when they exit.

`ai-cli COMMAND` runs a service or agent command. `ai-cli help` lists the commands. `ai-cli NAME` starts an installed agent CLI by id or alias.

`ai-cli on` starts Ollama and any configured compose stack or web app. `ai-cli stop` stops those services and leaves Docker running. `ai-cli remote` talks to Ollama on another Tailscale machine when Tailscale is installed.

A shell function named `ai` can open `ai-hub` with no arguments and pass every other argument to `ai-cli`.

## Stats

The Stats tab of the Studio and the Stats item of `ai-hub` are the same screen. In the hub, Enter or a click goes into it. Esc or a click on the bottom line leaves it.

| View          | Shows                                                                            |
|---------------|----------------------------------------------------------------------------------|
| Usage         | Sessions, prompts, requests, tokens and API price of every app on every machine. |
| Plans         | The limits each agent CLI reports, their pace, and how full earlier windows got. |
| Local replies | Speed and time of the replies that local models gave in this app.                |
| Sources       | Which logs were read on which machine, and which models have no price.           |

| Mouse                     | Action                                                  |
|---------------------------|---------------------------------------------------------|
| Click a row               | Narrow everything to it. Its filter appears at the top. |
| Click a filter            | Remove it.                                              |
| Click a number at the top | Chart that measure.                                     |
| Click a column name       | Sort by it. A second click turns the order round.       |
| Click a bar               | Zoom into its time.                                     |
| Drag over bars            | Zoom into that stretch.                                 |
| Click `per day`           | Change how much time one bar covers.                    |
| Hover                     | Show the exact numbers in the bottom line.              |
| Wheel                     | Scroll a table. Over the chart: move through time.      |
| Right or middle click     | Go back one step.                                       |

| Key                                | Action                                         |
|------------------------------------|------------------------------------------------|
| 1 to 4, `v`                        | View.                                          |
| `f` / `F`                          | Next or previous range.                        |
| `[` / `]`                          | Earlier or later.                              |
| `m` / `M`                          | Measure.                                       |
| `b`                                | Bars per hour, day, week or month.             |
| `p`                                | Next pane. In the hub also Tab.                |
| Left / Right                       | What the table lists, or the bar in the chart. |
| Up / Down, PgUp / PgDn, Home / End | Row.                                           |
| Enter                              | Narrow to the row, or zoom into the bar.       |
| `s` / `S`                          | Sort column, order.                            |
| `x`                                | Remove all filters.                            |
| Backspace                          | Go back one step.                              |
| `r`                                | Read the logs or the limits again.             |

`ai-hub stats` prints the usage in a shell:

```sh
ai-hub stats                                    # the last 30 days, by app
ai-hub stats --by model --range today
ai-hub stats --by day --range 2026-12-01..2026-12-07 --app "Claude Code"
ai-hub stats --by project --json
```

How the numbers are made:

- They come from the logs the agent CLIs write. A subagent's log that a resumed session copied counts once.
- `In` holds fresh and cached input. `Out` holds thinking.
- The API price is what the same tokens cost at public list prices. A subscription is billed differently. `≥` means that a part is missing: a model without a price, or an old log without its cache writes. Set a price with `prices` in [config.md](config.md).
- Usage stays after an agent deletes its logs, because each log's sums are kept. For logs deleted before the update from version 1.0.0, thinking tokens and cache writes are not known.
- A service is asked for its limits at most every 100 seconds. When it asks for a pause, the last answer stays with its age. A newer reading from another machine that shares `stats_dir` takes its place.

## Files

- Config: `${XDG_CONFIG_HOME:-$HOME/.config}/local-ai-studio/config.json`
- Data: `data_dir` in [config.md](config.md)
- State: `${XDG_STATE_HOME:-$HOME/.local/state}/local-ai-studio` and `.../ai`
- Stats store timings, token counts, model names, project folders and session ids. They do not store prompts or replies.
- Chat archives can contain private prompts and tool output. The history folder is owner-only.

## Popup

`local-ai-studio-toggle` shows, hides or starts the popup. On X11 with `wmctrl` and `xdotool` it finds the window by title. Without those tools it starts the terminal.

`LAS_TERMINAL` or config `terminal` selects the emulator. Otherwise the toggle tries xfce4-terminal, alacritty, kitty, foot, wezterm, gnome-terminal, konsole, xterm, then `x-terminal-emulator`.

`install.sh` binds Super+R on XFCE. Pass `--no-bind` to skip that. `LAS_SHORTCUT` changes the XFCE key.
