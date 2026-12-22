//! Configuration loaded from `${XDG_CONFIG_HOME:-$HOME/.config}/local-ai-studio/config.json` (or `LAS_CONFIG`).
//! Every field is optional: with no config file, Local AI Studio and ai-hub run on a single Linux machine with Ollama.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
pub const DEFAULT_SEARCH_URL: &str = "http://127.0.0.1:8080";
pub const DEFAULT_FAST_CTX: u64 = 131_072;
pub const DEFAULT_DEEP_CTX: u64 = 65_536;

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
#[serde(default)]
pub struct Config {
	/// Where settings, instructions, memory, chat archives and stats live.
	/// Overridden by `LAS_DATA_DIR`. Default: `${XDG_DATA_HOME:-$HOME/.local/share}/local-ai-studio`.
	pub data_dir: Option<String>,
	/// Where stats live. Overridden by `LAS_STATS_DIR`. Default: `<data_dir>/stats`.
	pub stats_dir: Option<String>,
	/// Local Ollama base URL. Overridden by `LAS_OLLAMA_URL` or `OLLAMA_HOST`.
	pub ollama_url: Option<String>,
	/// Local SearXNG base URL (empty string disables local web search probing). Overridden by `LAS_SEARCH_URL`.
	pub search_url: Option<String>,
	/// Preferred fast model for Auto routing (default: smallest installed model by active parameters).
	pub fast_model: Option<String>,
	/// Preferred deep model for Auto routing (default: largest installed model by active parameters).
	pub deep_model: Option<String>,
	/// Default Ollama model for `ai chat` and `ai local` (default: interactive picker or first installed).
	pub default_model: Option<String>,
	/// Context window (tokens) for fast-tier models and `ai on` Ollama startup.
	pub fast_ctx: Option<u64>,
	/// Context window (tokens) for deep-tier models.
	pub deep_ctx: Option<u64>,
	/// Remote Ollama peer (`user@host`) used when local Ollama is not running. Overridden by `LAS_PEER`.
	pub peer: Option<String>,
	/// Per-hostname remote Ollama peers (`{ "laptop": "user@workstation" }`).
	pub peers: BTreeMap<String, String>,
	/// Tunnel transport for the remote peer: `"ssh"` (default) or `"tailscale"`. Overridden by `LAS_PEER_TRANSPORT`.
	pub peer_transport: Option<String>,
	/// Extra SSH options for the remote Ollama tunnel.
	pub peer_ssh_args: Vec<String>,
	/// Remote Ollama port on the peer (default: 11434).
	pub peer_ollama_port: Option<u16>,
	/// Remote SearXNG port on the peer (default: 8080).
	pub peer_search_port: Option<u16>,
	/// Launch the GTK tray icon alongside the popup (default: true). Overridden by `LAS_NO_TRAY=1`.
	pub tray: Option<bool>,
	/// Custom terminal command for `local-ai-studio-toggle`. Overridden by `LAS_TERMINAL`.
	pub terminal: Option<String>,
	/// Optional remote machines whose AI CLI usage logs are pulled in Stats.
	pub remotes: Vec<RemoteMachine>,
	/// Optional remote hosts exposed to Local AI Studio's model via the `run_remote` tool.
	pub remote_hosts: Vec<RemoteHost>,
	/// Optional Docker Compose stack managed by `ai on`, `ai stop` and `ai-hub`.
	pub compose: Option<ComposeStack>,
	/// Optional local web UI managed by `ai on`, `ai stop` and `ai-hub`.
	pub web_app: Option<WebApp>,
	/// Optional custom menu items shown in `ai-hub`.
	pub menu_items: Vec<MenuItem>,
	/// Optional command whose stdout feeds the `ai-hub` Todos panel (default: `tracker todo` when `tracker` is installed).
	pub todo_command: Option<Vec<String>>,
	/// Optional extra chat databases counted in Stats (SQLite with a `chat_messages` table).
	pub extra_usage: Vec<ExtraUsage>,
	/// Your own list prices for Stats, by model: US dollars per million tokens as
	/// `[input, cache read, 5-minute cache write, 1-hour cache write, output]`.
	pub prices: BTreeMap<String, crate::prices::Price>,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
#[serde(default)]
pub struct RemoteMachine {
	/// Display name and host match key (matches `uname -n` case-insensitively).
	pub name: String,
	/// SSH target such as `user@host` (used when `command` is empty).
	pub target: Option<String>,
	/// Extra arguments passed to `ssh` when using `target`.
	pub ssh_args: Vec<String>,
	/// Custom remote shell command prefix (for example `["ssh", "user@host"]`); overrides `target`.
	pub command: Vec<String>,
	/// Optional remote root directory containing the agent config folders (default: remote `$HOME`).
	pub root: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
#[serde(default)]
pub struct RemoteHost {
	/// Short host identifier passed to `run_remote`.
	pub name: String,
	/// Short description shown to the model.
	pub description: String,
	/// Command prefix for non-interactive runs; the bash command is appended as the final argument.
	pub command: Vec<String>,
	/// Optional command prefix for interactive runs; defaults to `command`.
	pub interactive_command: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
#[serde(default)]
pub struct ComposeStack {
	/// Path to `docker-compose.yml`.
	pub file: String,
	/// Services to start and stop.
	pub services: Vec<ComposeService>,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
#[serde(default)]
pub struct ComposeService {
	pub name: String,
	pub port: Option<u16>,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
#[serde(default)]
pub struct WebApp {
	pub name: String,
	pub url: String,
	/// Path appended to `url` for health checks (default: `/health`).
	pub health_path: Option<String>,
	/// Working directory used when starting the app.
	pub dir: Option<String>,
	/// Command used by `ai on` to start the app; omit to only probe and open it.
	pub command: Vec<String>,
	/// Substring matched against `/proc/<pid>/cmdline` to validate the pidfile.
	pub match_cmdline: Option<String>,
	/// Log/pid filename stem under the state directory (default: lowercase `name`).
	pub log_name: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
#[serde(default)]
pub struct MenuItem {
	pub key: Option<char>,
	pub title: String,
	pub about: String,
	pub command: Vec<String>,
	/// `"run"` (default, takes over terminal), `"paused"` (waits for Enter) or `"detach"` (background).
	pub mode: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
#[serde(default)]
pub struct ExtraUsage {
	/// Name shown in Stats.
	pub name: String,
	/// Path to a SQLite database with `chat_messages` (role, timestamp, session_id, metadata, content).
	pub db: String,
}

pub fn home_dir() -> PathBuf {
	PathBuf::from(std::env::var("HOME").unwrap_or_default())
}

pub fn expand_tilde(path: &str) -> PathBuf {
	if path == "~" {
		home_dir()
	} else if let Some(rest) = path.strip_prefix("~/") {
		home_dir().join(rest)
	} else {
		PathBuf::from(path)
	}
}

pub fn path() -> PathBuf {
	if let Some(p) = std::env::var_os("LAS_CONFIG").filter(|v| !v.is_empty()) {
		return expand_tilde(&p.to_string_lossy());
	}
	let base = std::env::var_os("XDG_CONFIG_HOME")
		.filter(|v| !v.is_empty())
		.map(PathBuf::from)
		.unwrap_or_else(|| home_dir().join(".config"));
	base.join("local-ai-studio/config.json")
}

pub fn load() -> Config {
	load_from(&path())
}

pub fn load_from(path: &Path) -> Config {
	std::fs::read_to_string(path)
		.ok()
		.and_then(|text| serde_json::from_str(&text).ok())
		.unwrap_or_default()
}

fn non_empty_env(name: &str) -> Option<String> {
	std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn normalize_url(raw: &str) -> String {
	let trimmed = raw.trim().trim_end_matches('/');
	if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
		trimmed.to_string()
	} else {
		format!("http://{trimmed}")
	}
}

/// Extracts the TCP port from an HTTP(S) URL, defaulting to 80 or 443.
pub fn url_port(url: &str) -> u16 {
	let rest = url
		.strip_prefix("https://")
		.or_else(|| url.strip_prefix("http://"))
		.unwrap_or(url);
	let host_port = rest.split('/').next().unwrap_or(rest);
	if let Some((_, port)) = host_port.rsplit_once(':')
		&& let Ok(p) = port.parse::<u16>()
	{
		return p;
	}
	if url.starts_with("https://") { 443 } else { 80 }
}

impl Config {
	pub fn data_dir(&self) -> PathBuf {
		if let Some(dir) = non_empty_env("LAS_DATA_DIR") {
			return expand_tilde(&dir);
		}
		if let Some(dir) = self.data_dir.as_deref().filter(|s| !s.trim().is_empty()) {
			return expand_tilde(dir);
		}
		let base = std::env::var_os("XDG_DATA_HOME")
			.filter(|v| !v.is_empty())
			.map(PathBuf::from)
			.unwrap_or_else(|| home_dir().join(".local/share"));
		base.join("local-ai-studio")
	}

	pub fn stats_dir(&self) -> PathBuf {
		if let Some(dir) = non_empty_env("LAS_STATS_DIR") {
			return expand_tilde(&dir);
		}
		if let Some(dir) = self.stats_dir.as_deref().filter(|s| !s.trim().is_empty()) {
			return expand_tilde(dir);
		}
		self.data_dir().join("stats")
	}

	pub fn ollama_url(&self) -> String {
		if let Some(url) = non_empty_env("LAS_OLLAMA_URL") {
			return normalize_url(&url);
		}
		if let Some(host) = non_empty_env("OLLAMA_HOST") {
			return normalize_url(&host);
		}
		if let Some(url) = self.ollama_url.as_deref().filter(|s| !s.trim().is_empty()) {
			return normalize_url(url);
		}
		DEFAULT_OLLAMA_URL.to_string()
	}

	pub fn search_url(&self) -> Option<String> {
		if let Ok(val) = std::env::var("LAS_SEARCH_URL") {
			let val = val.trim();
			return (!val.is_empty()).then(|| normalize_url(val));
		}
		match self.search_url.as_deref() {
			Some(val) if val.trim().is_empty() => None,
			Some(val) => Some(normalize_url(val)),
			None => Some(DEFAULT_SEARCH_URL.to_string()),
		}
	}

	pub fn fast_ctx(&self) -> u64 {
		self.fast_ctx.unwrap_or(DEFAULT_FAST_CTX)
	}

	pub fn deep_ctx(&self) -> u64 {
		self.deep_ctx.unwrap_or(DEFAULT_DEEP_CTX)
	}

	pub fn peer_for(&self, host: &str) -> Option<String> {
		let raw = non_empty_env("LAS_PEER")
			.or_else(|| {
				let lower = host.split('.').next().unwrap_or(host).to_lowercase();
				self.peers
					.iter()
					.find(|(k, _)| k.to_lowercase() == lower)
					.map(|(_, v)| v.clone())
			})
			.or_else(|| self.peer.clone().filter(|s| !s.trim().is_empty()))?;
		let trimmed = raw.trim();
		if trimmed.is_empty() {
			return None;
		}
		if trimmed.contains('@') {
			Some(trimmed.to_string())
		} else {
			let user = std::env::var("USER").unwrap_or_default();
			if user.is_empty() {
				Some(trimmed.to_string())
			} else {
				Some(format!("{user}@{trimmed}"))
			}
		}
	}

	pub fn peer_transport(&self) -> String {
		non_empty_env("LAS_PEER_TRANSPORT")
			.or_else(|| self.peer_transport.clone().filter(|s| !s.trim().is_empty()))
			.unwrap_or_else(|| "ssh".into())
			.to_lowercase()
	}

	pub fn tray_enabled(&self) -> bool {
		if non_empty_env("LAS_NO_TRAY").is_some_and(|v| v != "0" && v.to_lowercase() != "false") {
			return false;
		}
		self.tray.unwrap_or(true)
	}
}

impl RemoteMachine {
	/// Builds the remote command prefix (program + args) used to run a shell command on this machine.
	pub fn exec_prefix(&self) -> Option<Vec<String>> {
		if !self.command.is_empty() {
			return Some(self.command.clone());
		}
		let target = self.target.as_deref()?.trim();
		if target.is_empty() {
			return None;
		}
		let mut cmd = vec![
			"ssh".to_string(),
			"-o".into(),
			"BatchMode=yes".into(),
			"-o".into(),
			"ConnectTimeout=15".into(),
			"-o".into(),
			"StrictHostKeyChecking=accept-new".into(),
		];
		cmd.extend(self.ssh_args.iter().cloned());
		cmd.push(target.to_string());
		Some(cmd)
	}
}

impl WebApp {
	pub fn log_stem(&self) -> String {
		self.log_name
			.as_deref()
			.filter(|s| !s.trim().is_empty())
			.map(str::to_string)
			.unwrap_or_else(|| {
				let slug: String = self
					.name
					.to_lowercase()
					.chars()
					.map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
					.collect();
				let slug = slug.trim_matches('-').to_string();
				if slug.is_empty() { "webapp".into() } else { slug }
			})
	}

	pub fn health_url(&self) -> String {
		let base = normalize_url(&self.url);
		let path = self.health_path.as_deref().unwrap_or("/health");
		let path = if path.starts_with('/') {
			path.to_string()
		} else {
			format!("/{path}")
		};
		format!("{base}{path}")
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn defaults_work_with_no_config_file() {
		let missing = std::env::temp_dir().join(format!("las-no-such-config-{}.json", std::process::id()));
		let _ = std::fs::remove_file(&missing);
		let cfg = load_from(&missing);
		assert_eq!(cfg.fast_ctx(), DEFAULT_FAST_CTX);
		assert_eq!(cfg.deep_ctx(), DEFAULT_DEEP_CTX);
		assert!(cfg.remotes.is_empty());
		assert!(cfg.remote_hosts.is_empty());
		assert!(cfg.compose.is_none());
		assert!(cfg.web_app.is_none());
		assert!(cfg.menu_items.is_empty());
		assert!(cfg.extra_usage.is_empty());
	}

	#[test]
	fn parses_peer_and_remote_config() {
		let path = std::env::temp_dir().join(format!("las-config-test-{}.json", std::process::id()));
		let raw = r#"{
			"data_dir": "~/my-ai-data",
			"fast_model": "qwen2.5:7b",
			"deep_model": "qwen2.5:32b",
			"peers": { "laptop": "alice@workstation" },
			"peer_transport": "tailscale",
			"remotes": [
				{ "name": "workstation", "target": "alice@workstation" },
				{ "name": "server", "command": ["ssh", "-p", "2222", "alice@server"] }
			],
			"web_app": { "name": "Open WebUI", "url": "http://127.0.0.1:8088", "health_path": "/health" }
		}"#;
		std::fs::write(&path, raw).unwrap();
		let cfg = load_from(&path);
		let _ = std::fs::remove_file(&path);

		assert_eq!(cfg.fast_model.as_deref(), Some("qwen2.5:7b"));
		assert_eq!(cfg.deep_model.as_deref(), Some("qwen2.5:32b"));
		assert_eq!(cfg.peers.get("laptop").map(String::as_str), Some("alice@workstation"));
		assert_eq!(
			cfg.remotes[0].exec_prefix().unwrap().last().map(String::as_str),
			Some("alice@workstation")
		);
		assert_eq!(
			cfg.remotes[1].exec_prefix().unwrap(),
			vec!["ssh", "-p", "2222", "alice@server"]
		);
		let app = cfg.web_app.as_ref().unwrap();
		assert_eq!(app.log_stem(), "open-webui");
		assert_eq!(app.health_url(), "http://127.0.0.1:8088/health");
		assert_eq!(url_port(&app.url), 8088);
		assert_eq!(url_port("https://example.com/app"), 443);
	}
}
