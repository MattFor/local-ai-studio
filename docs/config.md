# Configuration

Local AI Studio and ai-hub read `${XDG_CONFIG_HOME:-$HOME/.config}/local-ai-studio/config.json`. `LAS_CONFIG` overrides that path. Every field is optional. With no file, both programs run on one Linux machine with Ollama.

Environment variables override the matching fields.

## Paths and models

| Key             | Default                                                | Meaning                                                                                                                                         |
|-----------------|--------------------------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------|
| `data_dir`      | `${XDG_DATA_HOME:-$HOME/.local/share}/local-ai-studio` | Settings, instructions, memory, chat archives and stats. `LAS_DATA_DIR` overrides it.                                                           |
| `stats_dir`     | `<data_dir>/stats`                                     | Stats files. `LAS_STATS_DIR` overrides it.                                                                                                      |
| `ollama_url`    | `http://127.0.0.1:11434`                               | Local Ollama. `LAS_OLLAMA_URL` or `OLLAMA_HOST` override it.                                                                                    |
| `search_url`    | `http://127.0.0.1:8080`                                | Local SearXNG. An empty string turns local search probing off. `LAS_SEARCH_URL` overrides it.                                                   |
| `fast_model`    | smallest installed model                               | Auto routing, fast tier.                                                                                                                        |
| `deep_model`    | largest installed model                                | Auto routing, deep tier.                                                                                                                        |
| `default_model` | first installed model                                  | `ai chat` and `ai local`.                                                                                                                       |
| `fast_ctx`      | `131072`                                               | Context window for the fast tier and `ai on`.                                                                                                   |
| `deep_ctx`      | `65536`                                                | Context window for the deep tier.                                                                                                               |
| `tray`          | `true`                                                 | Start the GTK tray with the popup. `LAS_NO_TRAY=1` turns it off.                                                                                |
| `terminal`      | first found emulator                                   | Command used by `local-ai-studio-toggle`. `LAS_TERMINAL` overrides it. The command runs in bash with `LAS_TITLE`, `LAS_GEOMETRY` and `LAS_BIN`. |

## Remote Ollama

When local Ollama is down, the Studio can open an SSH tunnel to a peer.

| Key                | Default | Meaning                                                             |
|--------------------|---------|---------------------------------------------------------------------|
| `peer`             | unset   | `user@host` of the remote Ollama. `LAS_PEER` overrides it.          |
| `peers`            | `{}`    | Per-hostname peers, for example `{ "laptop": "user@workstation" }`. |
| `peer_transport`   | `ssh`   | `ssh` or `tailscale`. `LAS_PEER_TRANSPORT` overrides it.            |
| `peer_ssh_args`    | `[]`    | Extra SSH arguments for the tunnel.                                 |
| `peer_ollama_port` | `11434` | Ollama port on the peer.                                            |
| `peer_search_port` | `8080`  | SearXNG port on the peer.                                           |

The tunnel listens on local ports 11435 and 18080 and closes when the app exits.

## Remotes and tools

`remotes` lists machines whose coding-agent logs Stats can pull:

```json
{
  "remotes": [
    { "name": "workstation", "target": "alice@workstation" },
    { "name": "server", "command": ["ssh", "-p", "2222", "alice@server"], "root": "/root" }
  ]
}
```

`name` is the display name. It is skipped when it matches this machine's hostname. `target` uses `ssh` with `BatchMode=yes`. `command` replaces that prefix. `root` is the remote home that holds the agent folders.

`remote_hosts` exposes machines to the chat model as `run_remote`:

```json
{
  "remote_hosts": [
    {
      "name": "server",
      "description": "build host",
      "command": ["ssh", "-o", "BatchMode=yes", "alice@server"],
      "interactive_command": ["ssh", "-t", "alice@server"]
    }
  ]
}
```

The bash command is appended as the last argument.

## Services, menu and usage

`compose` starts and stops a Docker Compose file with `ai on` and `ai stop`:

```json
{
  "compose": {
    "file": "~/src/stack/docker-compose.yml",
    "services": [
      { "name": "searxng", "port": 8080 }
    ]
  }
}
```

`web_app` adds a local web UI to the hub and to `ai webapp`:

```json
{
  "web_app": {
    "name": "Open WebUI",
    "url": "http://127.0.0.1:8088",
    "health_path": "/health",
    "dir": "~/src/open-webui",
    "command": [".venv/bin/python", "-m", "uvicorn", "app:app", "--host", "127.0.0.1", "--port", "8088"]
  }
}
```

`menu_items` adds hub entries. `mode` is `run`, `paused` or `detach`.

`todo_command` is the argv whose stdout fills the Todos panel. The default is `tracker todo` when `tracker` is on `PATH`.

`extra_usage` counts extra SQLite chat databases in Stats. Each entry needs `name` and `db`.

The database must have a `chat_messages` table with `role`, `timestamp`, `session_id`, `metadata` and `content`. Assistant `metadata` may hold `model`, `input_tokens` and `output_tokens`.

`prices` sets what a model's tokens cost, in US dollars per million: input, cache read, 5-minute cache write, 1-hour cache write, output. It adds to the built-in list and overrides it:

```json
{
  "prices": {
    "my-model": [1.0, 0.1, 1.25, 2.0, 5.0]
  }
}
```

Set `data_dir` when the files already live in another folder.

## Example

See [config.example.json](config.example.json).
