//! Finding a local Ollama (this machine, else an optional configured peer over an SSH or Tailscale tunnel),
//! listing its models, and routing each request to a fast or deep model.

use std::fs::File;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use local_ai_studio::{config, http};
use serde_json::{Value, json};

use crate::AppEvent;

// Tunnel ports differ from the default local ports so a peer tunnel never shadows a local service.
const TUNNEL_OLLAMA_PORT: u16 = 11435;
const TUNNEL_SEARCH_PORT: u16 = 18080;

#[derive(Clone)]
pub struct Endpoint {
	pub base: String,
	pub search: Option<String>,
	pub via: String,
}

/// Kills the ssh tunnel when the app exits.
pub struct Tunnel(Child);

impl Drop for Tunnel {
	fn drop(&mut self) {
		let _ = self.0.kill();
		let _ = self.0.wait();
	}
}

fn get_json(url: &str, timeout: Duration) -> Option<Value> {
	http::json(http::within(timeout).get(url).call()).ok()
}

/// Asks for the version, which needs no disk: listing the models can take seconds on a busy machine.
fn ollama_up(base: &str) -> bool {
	get_json(&format!("{base}/api/version"), Duration::from_secs(3)).is_some()
}

fn search_up(base: &str) -> Option<String> {
	http::success(
		http::within(Duration::from_secs(1))
			.get(format!("{base}/healthz"))
			.call(),
	)
	.ok()
	.map(|_| base.to_string())
}

pub fn hostname() -> String {
	std::fs::read_to_string("/proc/sys/kernel/hostname")
		.map(|h| h.trim().to_string())
		.unwrap_or_else(|_| "unknown".into())
}

fn peer_online(peer: &str) -> bool {
	let host = peer.rsplit('@').next().unwrap_or(peer).to_lowercase();
	let Ok(out) = Command::new("tailscale")
		.args(["status", "--json"])
		.stderr(Stdio::null())
		.output()
	else {
		return false;
	};
	let Ok(status) = serde_json::from_slice::<Value>(&out.stdout) else {
		return false;
	};
	status["Peer"].as_object().is_some_and(|peers| {
		peers.values().any(|p| {
			let name = p["HostName"].as_str().unwrap_or("").to_lowercase();
			let dns = p["DNSName"]
				.as_str()
				.unwrap_or("")
				.split('.')
				.next()
				.unwrap_or("")
				.to_lowercase();
			p["Online"].as_bool() == Some(true) && (name == host || dns == host)
		})
	})
}

/// Runs on a worker thread: local Ollama first, then an optional configured peer through an SSH tunnel.
pub fn resolve(tx: Sender<AppEvent>) {
	let cfg = config::load();
	let local_ollama = cfg.ollama_url();
	if ollama_up(&local_ollama) {
		let search = cfg.search_url().and_then(|url| search_up(&url));
		let endpoint = Endpoint {
			base: local_ollama,
			search,
			via: "local".into(),
		};
		let _ = tx.send(AppEvent::Resolved(Ok(endpoint)));
		return;
	}
	let Some(peer) = cfg.peer_for(&hostname()) else {
		let _ = tx.send(AppEvent::Resolved(Err(format!(
			"No local Ollama is reachable at {local_ollama}."
		))));
		return;
	};
	let base = format!("http://127.0.0.1:{TUNNEL_OLLAMA_PORT}");
	let search = format!("http://127.0.0.1:{TUNNEL_SEARCH_PORT}");
	let via = peer.rsplit('@').next().unwrap_or(&peer).to_string();
	if ollama_up(&base) {
		let _ = tx.send(AppEvent::Resolved(Ok(Endpoint {
			search: search_up(&search),
			base,
			via,
		})));
		return;
	}
	let transport = cfg.peer_transport();
	let tailscale = transport == "tailscale";
	if tailscale && !peer_online(&peer) {
		let _ = tx.send(AppEvent::Resolved(Err(format!(
			"No local Ollama is running and peer {via} is not reachable."
		))));
		return;
	}
	let via_label = if tailscale { "Tailscale" } else { "SSH" };
	let _ = tx.send(AppEvent::Status(format!("Connecting to {via} over {via_label}…")));
	let log = crate::state_dir().join("tunnel.log");
	let Ok(log_file) = File::create(&log) else {
		let _ = tx.send(AppEvent::Resolved(Err("Could not write the tunnel log.".into())));
		return;
	};
	let remote_ollama = cfg.peer_ollama_port.unwrap_or(11434);
	let remote_search = cfg.peer_search_port.unwrap_or(8080);
	let mut cmd = Command::new("ssh");
	cmd.args(["-o", "StrictHostKeyChecking=accept-new"]);
	if tailscale {
		cmd.args([
			"-o",
			"KexAlgorithms=curve25519-sha256",
			"-o",
			"ProxyCommand=tailscale nc %h %p",
		]);
	} else {
		cmd.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=15"]);
	}
	cmd.args(&cfg.peer_ssh_args);
	cmd.args([&peer, "-N"])
		.args(["-L", &format!("{TUNNEL_OLLAMA_PORT}:127.0.0.1:{remote_ollama}")])
		.args(["-L", &format!("{TUNNEL_SEARCH_PORT}:127.0.0.1:{remote_search}")])
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(log_file);
	let Ok(child) = cmd.spawn() else {
		let _ = tx.send(AppEvent::Resolved(Err("Could not start ssh tunnel.".into())));
		return;
	};
	// Keep ownership until Ollama answers, so a failed tunnel is killed on drop instead of leaking.
	let mut tunnel = Tunnel(child);
	// Tailscale SSH check mode prints an approval URL and waits, so allow time for a browser round trip.
	let started = Instant::now();
	let mut asked = false;
	while started.elapsed() < Duration::from_secs(if asked { 180 } else { 20 }) {
		if ollama_up(&base) {
			let _ = tx.send(AppEvent::Tunnel(tunnel));
			let _ = tx.send(AppEvent::Resolved(Ok(Endpoint {
				search: search_up(&search),
				base,
				via,
			})));
			return;
		}
		if tunnel.0.try_wait().ok().flatten().is_some() {
			break;
		}
		if tailscale
			&& !asked
			&& let Some(url) = std::fs::read_to_string(&log).ok().and_then(|text| {
				text.split_whitespace()
					.find(|w| w.starts_with("https://login.tailscale.com"))
					.map(String::from)
			}) {
			asked = true;
			let _ = tx.send(AppEvent::Approval(url));
		}
		std::thread::sleep(Duration::from_millis(400));
	}
	drop(tunnel);
	let _ = tx.send(AppEvent::Resolved(Err(format!(
		"{via} did not answer on its Ollama port (see {}).",
		log.display()
	))));
}

pub fn models(base: &str) -> Vec<String> {
	let mut names: Vec<String> = get_json(&format!("{base}/api/tags"), Duration::from_secs(30))
		.and_then(|v| v["models"].as_array().cloned())
		.unwrap_or_default()
		.iter()
		.filter_map(|m| m["name"].as_str().map(String::from))
		.filter(|n| !n.contains("embed"))
		.collect();
	names.sort();
	names.dedup();
	names
}

/// Loaded models as (name, total bytes, bytes in VRAM).
pub fn loaded(base: &str) -> Vec<(String, u64, u64)> {
	get_json(&format!("{base}/api/ps"), Duration::from_secs(2))
		.and_then(|v| v["models"].as_array().cloned())
		.unwrap_or_default()
		.iter()
		.map(|m| {
			let name = m["name"].as_str().unwrap_or("?").to_string();
			(
				name,
				m["size"].as_u64().unwrap_or(0),
				m["size_vram"].as_u64().unwrap_or(0),
			)
		})
		.collect()
}

/// What quitting must undo: the models loaded on the endpoint in use, and the tunnel to it.
#[derive(Default)]
pub struct Session {
	pub base: Option<String>,
	pub tunnel: Option<Tunnel>,
}

impl Session {
	/// Frees VRAM and RAM now rather than waiting for `OLLAMA_KEEP_ALIVE`; the tunnel goes last.
	pub fn close(&mut self) {
		if let Some(base) = self.base.take() {
			for (name, _, _) in loaded(&base) {
				let _ = http::within(Duration::from_secs(5))
					.post(format!("{base}/api/generate"))
					.send_json(json!({ "model": name, "keep_alive": 0 }));
			}
		}
		self.tunnel = None;
	}
}

pub fn web_search(base: &str, query: &str, news: bool) -> String {
	let answer = http::within(Duration::from_secs(10))
		.get(format!("{base}/search"))
		.query("q", query)
		.query("format", "json")
		.query("categories", if news { "news" } else { "general" })
		.call();
	let Ok(value) = http::json(answer) else {
		return "Web search failed.".into();
	};
	let results = value["results"].as_array().cloned().unwrap_or_default();
	if results.is_empty() {
		return "No results.".into();
	}
	results
		.iter()
		.take(6)
		.enumerate()
		.map(|(i, r)| {
			let date = r["publishedDate"]
				.as_str()
				.map(|d| format!(" ({})", d.get(..10).unwrap_or(d)))
				.unwrap_or_default();
			format!(
				"[{}] {}{}\n{}\n{}",
				i + 1,
				r["title"].as_str().unwrap_or(""),
				date,
				r["url"].as_str().unwrap_or(""),
				r["content"].as_str().unwrap_or("")
			)
		})
		.collect::<Vec<_>>()
		.join("\n\n")
}

/// What a model can do.
pub struct Skills {
	pub vision: bool,
	pub tools: bool,
	pub thinking: bool,
}

/// Ollama refuses a request that asks a model for more than this. An Ollama that does not tell is taken to refuse
/// nothing but pictures.
pub fn skills(base: &str, model: &str) -> Skills {
	let answer = http::within(Duration::from_secs(3))
		.post(format!("{base}/api/show"))
		.send_json(json!({ "model": model }));
	let known = http::json(answer)
		.ok()
		.and_then(|v| v["capabilities"].as_array().cloned());
	let can = |skill: &str| known.as_ref().map(|caps| caps.iter().any(|c| c == skill));
	Skills {
		vision: can("vision").unwrap_or(false),
		tools: can("tools").unwrap_or(true),
		thinking: can("thinking").unwrap_or(true),
	}
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tier {
	Fast,
	Deep,
}

impl Tier {
	/// Thinking tokens allowed per model call before it is told to answer from its notes.
	pub fn budget(self) -> usize {
		match self {
			Tier::Fast => 700,
			Tier::Deep => 1500,
		}
	}
}

pub fn tier_of(model: &str) -> Tier {
	let cfg = config::load();
	if cfg.deep_model.as_deref() == Some(model) {
		Tier::Deep
	} else {
		Tier::Fast
	}
}

pub fn ctx_limit(model: &str) -> u64 {
	let cfg = config::load();
	match tier_of(model) {
		Tier::Deep => cfg.deep_ctx(),
		Tier::Fast => cfg.fast_ctx(),
	}
}

/// Picks the model for a request from its wording, instantly: a routing call to a model would replace Ollama's
/// cached prompt, forcing the real request to re-read the whole system prompt.
pub fn route(models: &[String], prompt: &str) -> (String, Tier) {
	let cfg = config::load();
	route_with(models, prompt, cfg.fast_model.as_deref(), cfg.deep_model.as_deref())
}

pub fn route_with(models: &[String], prompt: &str, fast_pref: Option<&str>, deep_pref: Option<&str>) -> (String, Tier) {
	let fast = fast_pref
		.and_then(|want| models.iter().find(|m| m.as_str() == want))
		.or_else(|| models.iter().min_by_key(|m| parameter_size(m)))
		.cloned()
		.unwrap_or_default();
	if !wants_depth(prompt) {
		return (fast, Tier::Fast);
	}
	let deep = deep_pref
		.and_then(|want| models.iter().find(|m| m.as_str() == want))
		.or_else(|| models.iter().max_by_key(|m| parameter_size(m)));
	match deep {
		Some(model) if model != &fast || deep_pref == Some(model.as_str()) => (model.clone(), Tier::Deep),
		_ => (fast, Tier::Fast),
	}
}

/// Prefer the active-parameter count in MoE names (`125b-a6b` => 6B); use total size
/// as a fallback for ordinary dense models (`32b`). Unknown naming schemes sort last.
fn parameter_size(model: &str) -> u64 {
	let name = model.to_lowercase();
	if let Some((_, active)) = name.split_once("-a")
		&& let Some(size) = active
			.split(|c: char| !c.is_ascii_digit() && c != '.')
			.find(|part| !part.is_empty())
			.and_then(|n| n.parse::<f64>().ok())
	{
		return (size * 1000.0) as u64;
	}
	name.split(|c: char| !c.is_ascii_digit() && c != '.')
		.filter_map(|part| part.parse::<f64>().ok())
		.max_by(|a, b| a.total_cmp(b))
		.map_or(u64::MAX, |size| (size * 1000.0) as u64)
}

fn wants_depth(prompt: &str) -> bool {
	let p = prompt.to_lowercase();
	let has = |words: &[&str]| words.iter().any(|w| p.contains(w));
	if p.starts_with("/fast") || has(&["quick", "quickly", "briefly", "tl;dr", "one line", "short answer"]) {
		return false;
	}
	if p.starts_with("/deep")
		|| has(&[
			"think hard",
			"think carefully",
			"in depth",
			"in-depth",
			"deep dive",
			"step by step",
			"rigorous",
		]) {
		return true;
	}
	let hard = [
		"prove",
		"proof",
		"derive",
		"derivation",
		"theorem",
		"lemma",
		"complexity of",
		"algorithm",
		"architecture",
		"design a",
		"design an",
		"refactor",
		"why does",
		"why is my",
		"analy",
		"compare",
		"comparison",
		"trade-off",
		"tradeoff",
		"pros and cons",
		"explain in detail",
		"essay",
		"strategy",
		"optimi",
		"bug in",
		"debug this",
		"debug",
		"diagnos",
		"implement",
		"build me",
		"write a program",
		"write code",
		"fix this",
		"fix the",
		"review this",
		"security",
		"migrate",
		"multiple",
		"step-by-step",
	];
	let code = prompt.contains("```") || prompt.lines().filter(|l| l.contains(['{', '}', ';'])).count() >= 3;
	let question_count = prompt.matches('?').count();
	has(&hard)
		|| prompt.chars().count() > 700
		|| question_count >= 2
		|| (code && (prompt.chars().count() > 180 || has(&["fix", "wrong", "bug", "review", "improve", "why"])))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn routing_by_wording() {
		let models = vec!["qwen2.5:7b".to_string(), "qwen2.5:32b".to_string()];
		for fast in [
			"what's the integral of x^-1",
			"quickly find where ripgrep is installed",
			"move this window to the other monitor",
			"what's the news today",
			"/fast prove it",
		] {
			assert_eq!(route_with(&models, fast, None, None), ("qwen2.5:7b".into(), Tier::Fast));
		}
		for deep in [
			"prove that sqrt(2) is irrational",
			"compare tokio and async-std for a server",
			"/deep what is 2+2",
			"think hard about this design",
		] {
			assert_eq!(
				route_with(&models, deep, None, None),
				("qwen2.5:32b".into(), Tier::Deep)
			);
		}
		assert_eq!(
			route_with(&["qwen2.5:7b".to_string()], "prove it", None, None),
			("qwen2.5:7b".into(), Tier::Fast)
		);
		assert_eq!(
			route_with(&models, "hello", Some("qwen2.5:32b"), None),
			("qwen2.5:32b".into(), Tier::Fast)
		);
	}
}
