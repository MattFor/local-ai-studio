//! Plan usage of the cloud coding agents, read from what each one exposes on this machine.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{agentstats, http, stats};

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Row {
	pub service: String,
	pub label: String,
	pub percent: Option<f64>,
	pub detail: String,
	/// When the limit's window resets, unix seconds; 0 when it has none.
	pub resets: i64,
	/// How long the window lasts, in seconds; 0 when unknown.
	pub window: i64,
	/// What the numbers mean now: time left, pace, where the window ends up. Empty without a known window.
	pub pace: String,
	/// When the service gave this answer, unix seconds; 0 when it never did.
	pub at: i64,
	/// Why there is no newer answer.
	#[serde(skip)]
	pub note: String,
	/// Every window of this limit seen so far, oldest first: when it resets and the highest percentage read in it.
	#[serde(skip)]
	pub windows: Vec<(i64, f64)>,
}

impl Row {
	/// How old the answer is, and why if there should be a newer one.
	pub fn read(&self) -> String {
		let age = match Timestamp::now().as_second() - self.at {
			_ if self.at == 0 => "never answered".into(),
			..60 => "just read".into(),
			age => format!("read {} ago", span(age)),
		};
		if self.note.is_empty() {
			age
		} else {
			format!("{age} · {}", self.note)
		}
	}
}

/// Why a service gave no limits this time: what to show if there is no earlier answer, and how long it asks to be left
/// alone, in seconds.
pub struct Refused {
	rows: Vec<Row>,
	why: String,
	wait: i64,
}

pub type Answer = Result<Vec<Row>, Refused>;

fn refused(service: &str, label: &str, why: String, wait: i64) -> Answer {
	Err(Refused {
		rows: vec![row(service, label, None, why.clone())],
		why,
		wait,
	})
}

fn row(service: &str, label: impl Into<String>, percent: Option<f64>, detail: impl Into<String>) -> Row {
	Row {
		service: service.into(),
		label: label.into(),
		percent,
		detail: detail.into(),
		..Default::default()
	}
}

fn when(iso: &str) -> String {
	iso.parse::<Timestamp>()
		.map_or(String::new(), |t| resets_on(t.as_second()))
}

fn resets_on(at: i64) -> String {
	stats::local(at).map_or(String::new(), |t| t.strftime("resets %a %d %b %H:%M").to_string())
}

/// The length of a monthly allowance, which began a month before it resets.
fn month_before(resets: i64) -> i64 {
	let start = Timestamp::from_second(resets)
		.and_then(|t| t.to_zoned_datetime(TimeZone::UTC).checked_sub(1.month()))
		.map(|t| t.timestamp().as_second());
	start.ok().filter(|_| resets > 0).map_or(0, |start| resets - start)
}

fn home() -> PathBuf {
	PathBuf::from(std::env::var("HOME").unwrap_or_default())
}

fn claude_config() -> PathBuf {
	std::env::var_os("CLAUDE_CONFIG_DIR")
		.map(PathBuf::from)
		.unwrap_or_else(|| home().join(".claude"))
}

fn claude_logged_in(config_dir: Option<&Path>) -> Option<bool> {
	let mut cmd = Command::new("claude");
	cmd.args(["auth", "status", "--json"])
		.stdin(Stdio::null())
		.stderr(Stdio::null());
	if let Some(dir) = config_dir {
		cmd.env("CLAUDE_CONFIG_DIR", dir);
	}
	let output = cmd.output().ok()?;
	let status: Value = serde_json::from_slice(&output.stdout).ok()?;
	status["loggedIn"].as_bool()
}

pub(crate) fn claude() -> Answer {
	claude_at(&claude_config(), "Claude Code", false)
}

fn claude_provider(config: &Path) -> String {
	if let Ok(text) = std::fs::read_to_string(config.join(".provider")) {
		let p = text.trim();
		if !p.is_empty() {
			return p.to_string();
		}
	}
	if let Some(name) = config.file_name().and_then(|s| s.to_str())
		&& let Ok(text) = std::fs::read_to_string(crate::clis::accounts_dir(&home(), true).join("accounts.json"))
		&& let Ok(v) = serde_json::from_str::<Value>(&text)
		&& let Some(p) = v["agents"]["claude"]["accounts"][name]["provider"].as_str()
		&& !p.is_empty()
	{
		return p.to_string();
	}
	String::new()
}

fn claude_at(config: &Path, service: &str, extra: bool) -> Answer {
	if claude_provider(config) == "deepseek" {
		return deepseek_at(config, service);
	}
	let token = [config.join(".credentials.json"), config.join(".credentials")]
		.into_iter()
		.find_map(|path| {
			std::fs::read_to_string(path)
				.ok()
				.and_then(|text| serde_json::from_str::<Value>(&text).ok())
				.and_then(|value| value["claudeAiOauth"]["accessToken"].as_str().map(String::from))
		});
	let cfg_opt = extra.then_some(config);
	let Some(token) = token else {
		return Ok(match claude_logged_in(cfg_opt) {
			Some(true) => vec![row(
				service,
				"signed in",
				None,
				"Claude Code is signed in; its usage token is not available to the hub",
			)],
			Some(false) => vec![row(
				service,
				"not signed in",
				None,
				"Claude Code reports no active login",
			)],
			None => vec![row(
				service,
				"status unavailable",
				None,
				"could not read Claude Code authentication",
			)],
		});
	};
	let answer = http::within(Duration::from_secs(10))
		.get("https://api.anthropic.com/api/oauth/usage")
		.header("Authorization", format!("Bearer {token}"))
		.header("anthropic-beta", "oauth-2025-04-20")
		.call();
	let usage = match http::json(answer) {
		Ok(usage) => usage,
		Err(e) if e.status == 401 => {
			let (label, why) = if claude_logged_in(cfg_opt) == Some(true) {
				(
					"signed in · usage unavailable",
					"its usage token needs refreshing; Claude Code does that when it runs",
				)
			} else {
				("login expired", "open Claude Code to refresh its login")
			};
			return refused(service, label, why.into(), 0);
		}
		Err(e) => {
			let why = match e.status {
				429 => "the usage service is limiting requests".to_string(),
				0 => e.text,
				status => format!("the usage service answered HTTP {status}"),
			};
			return refused(service, "signed in · usage unavailable", why, e.retry_after);
		}
	};
	Ok(claude_rows_for(service, &usage))
}

fn deepseek_at(config: &Path, service: &str) -> Answer {
	let key = std::fs::read_to_string(config.join(".api-key"))
		.ok()
		.map(|s| s.trim().to_string())
		.filter(|s| !s.is_empty())
		.or_else(|| std::env::var("DEEPSEEK_API_KEY").ok().filter(|s| !s.is_empty()));
	let Some(key) = key else {
		return Ok(vec![row(service, "not signed in", None, "no DeepSeek API key")]);
	};
	let answer = http::within(Duration::from_secs(10))
		.get("https://api.deepseek.com/user/balance")
		.header("Authorization", format!("Bearer {key}"))
		.header("Accept", "application/json")
		.call();
	let body = match http::json(answer) {
		Ok(v) => v,
		Err(e) if e.status == 401 => {
			return refused(service, "invalid key", "DeepSeek rejected the API key".into(), 0);
		}
		Err(e) => {
			let why = if e.status > 0 {
				format!("DeepSeek answered HTTP {}", e.status)
			} else {
				e.text
			};
			return refused(service, "balance unavailable", why, e.retry_after);
		}
	};
	let avail = body["is_available"].as_bool().unwrap_or(false);
	let parts: Vec<String> = body["balance_infos"]
		.as_array()
		.into_iter()
		.flatten()
		.filter_map(|b| {
			let total = b["total_balance"].as_str()?;
			let cur = b["currency"].as_str().unwrap_or("");
			Some(format!("{total} {cur}").trim().to_string())
		})
		.collect();
	let detail = if parts.is_empty() {
		if avail { "available".into() } else { "empty".into() }
	} else {
		format!("{} · {}", parts.join(" · "), if avail { "available" } else { "empty" })
	};
	Ok(vec![row(service, "DeepSeek balance", None, detail)])
}

#[cfg(test)]
fn claude_rows(usage: &Value) -> Vec<Row> {
	claude_rows_for("Claude Code", usage)
}

fn claude_rows_for(service: &str, usage: &Value) -> Vec<Row> {
	// `limits` is what Claude itself lists; the older per-window keys miss model-scoped limits.
	let mut rows = Vec::new();
	for limit in usage["limits"].as_array().into_iter().flatten() {
		let Some(p) = limit["percent"].as_f64() else {
			continue;
		};
		let group = limit["group"].as_str().unwrap_or("");
		let window = if group == "session" { "5-hour window" } else { group };
		let label = match limit["scope"]["model"]["display_name"].as_str() {
			Some(model) => format!("{window} {model}"),
			None => window.to_string(),
		};
		let resets = limit["resets_at"].as_str().unwrap_or("");
		rows.push(Row {
			resets: agentstats::rfc3339(resets),
			// The response names its windows but not their length.
			window: match group {
				"session" => 5 * 3600,
				"weekly" => 7 * 86_400,
				_ => 0,
			},
			..row(service, label, Some(p), when(resets))
		});
	}
	let spend = &usage["spend"];
	let money = |m: &Value| {
		let places = m["exponent"].as_u64().unwrap_or(2) as usize;
		m["amount_minor"].as_f64().map(|minor| {
			format!(
				"{:.*} {}",
				places,
				minor / 10f64.powi(places as i32),
				m["currency"].as_str().unwrap_or("")
			)
		})
	};
	// Usage credits pay once a plan limit is hit; their state matters even while they are off.
	let used_minor = spend["used"]["amount_minor"].as_f64().unwrap_or(0.0);
	if let Some(used) = money(&spend["used"]).filter(|_| used_minor > 0.0 || spend["enabled"] == true) {
		let state = if spend["enabled"] == true {
			"on".to_string()
		} else {
			match spend["disabled_reason"].as_str() {
				Some(reason) => format!("off: {}", reason.replace('_', " ")),
				None => "off".into(),
			}
		};
		let (percent, amount) = match money(&spend["limit"]) {
			Some(limit) => (spend["percent"].as_f64(), format!("{used} of {limit}")),
			None => (None, format!("{used} used")),
		};
		let balance = money(&spend["balance"])
			.map(|b| format!(" · {b} left"))
			.unwrap_or_default();
		rows.push(row(
			service,
			"usage credits",
			percent,
			format!("{amount}{balance} · {state}"),
		));
	}
	// Which surfaces the weekly limit went to (Claude Code, chats, Cowork).
	let shares: Vec<String> = usage["seven_day_breakdown"]["rows"]
		.as_array()
		.into_iter()
		.flatten()
		.filter(|r| r["percent"].as_f64().unwrap_or(0.0) > 0.0)
		.map(|r| {
			format!(
				"{} {:.0}%",
				r["display_name"].as_str().unwrap_or("?"),
				r["percent"].as_f64().unwrap_or(0.0)
			)
		})
		.collect();
	if !shares.is_empty() {
		rows.push(row(service, "weekly went to", None, shares.join(" · ")));
	}
	if rows.is_empty() {
		vec![row(service, "signed in", None, "Claude returned no quota windows")]
	} else {
		rows
	}
}

fn window_label(seconds: i64) -> String {
	match seconds / 60 {
		300 => "5-hour window".into(),
		10_080 => "weekly window".into(),
		43_200 => "30-day window".into(),
		n if n >= 1_440 && n % 1_440 == 0 => format!("{}-day window", n / 1_440),
		n if n >= 60 && n % 60 == 0 => format!("{}-hour window", n / 60),
		n => format!("{n}-minute window"),
	}
}

/// Asks ChatGPT live with the login Codex keeps; its session logs only hold whatever this machine last saw.
pub(crate) fn codex() -> Answer {
	let codex_home = std::env::var_os("CODEX_HOME")
		.map(PathBuf::from)
		.unwrap_or_else(|| home().join(".codex"));
	codex_at(&codex_home, "Codex")
}

fn codex_at(codex_home: &Path, service: &str) -> Answer {
	let tokens = std::fs::read_to_string(codex_home.join("auth.json"))
		.ok()
		.and_then(|text| serde_json::from_str::<Value>(&text).ok())
		.map(|auth| auth["tokens"].clone())
		.filter(|tokens| tokens["access_token"].is_string());
	let Some(tokens) = tokens else {
		return Ok(vec![row(
			service,
			"not signed in",
			None,
			"Codex has no ChatGPT login on this machine",
		)]);
	};
	let answer = http::within(Duration::from_secs(10))
		.get("https://chatgpt.com/backend-api/wham/usage")
		.header(
			"Authorization",
			format!("Bearer {}", tokens["access_token"].as_str().unwrap_or("")),
		)
		.header("ChatGPT-Account-Id", tokens["account_id"].as_str().unwrap_or(""))
		.call();
	let usage = match http::json(answer) {
		Ok(usage) => usage,
		Err(e) if e.status == 401 => {
			return refused(service, "login expired", "open Codex to refresh its login".into(), 0);
		}
		Err(e) => {
			let why = if e.status > 0 {
				format!("the usage service answered HTTP {}", e.status)
			} else {
				e.text
			};
			return refused(service, "usage unavailable", why, e.retry_after);
		}
	};
	Ok(codex_rows_for(service, &usage))
}

#[cfg(test)]
fn codex_rows(usage: &Value) -> Vec<Row> {
	codex_rows_for("Codex", usage)
}

fn codex_rows_for(service: &str, usage: &Value) -> Vec<Row> {
	let plan = usage["plan_type"].as_str().unwrap_or("");
	let mut rows = Vec::new();
	for (key, fallback) in [
		("primary_window", "primary limit"),
		("secondary_window", "secondary limit"),
	] {
		let window = &usage["rate_limit"][key];
		let Some(p) = window["used_percent"].as_f64() else {
			continue;
		};
		let label = window["limit_window_seconds"]
			.as_i64()
			.map_or_else(|| fallback.to_string(), window_label);
		let reset = window["reset_at"].as_i64().map(resets_on).unwrap_or_default();
		let detail = match (plan.is_empty(), reset.is_empty()) {
			(true, _) => reset,
			(false, true) => format!("plan {plan}"),
			(false, false) => format!("plan {plan} · {reset}"),
		};
		rows.push(Row {
			resets: window["reset_at"].as_i64().unwrap_or(0),
			window: window["limit_window_seconds"].as_i64().unwrap_or(0),
			..row(service, label, Some(p), detail)
		});
	}
	// Code review and model-specific limits have the same shape as the main one.
	let extra = usage["additional_rate_limits"].as_array().cloned().unwrap_or_default();
	let named = std::iter::once(("code review".to_string(), usage["code_review_rate_limit"].clone())).chain(
		extra.iter().map(|l| {
			(
				l["limit_name"].as_str().unwrap_or("other").to_string(),
				l["rate_limit"].clone(),
			)
		}),
	);
	for (name, limit) in named {
		for key in ["primary_window", "secondary_window"] {
			let window = &limit[key];
			let Some(p) = window["used_percent"].as_f64() else {
				continue;
			};
			let seconds = window["limit_window_seconds"].as_i64().unwrap_or(0);
			rows.push(Row {
				resets: window["reset_at"].as_i64().unwrap_or(0),
				window: seconds,
				..row(
					service,
					format!("{name} {}", window_label(seconds).replace(" window", "")),
					Some(p),
					"",
				)
			});
		}
	}
	let credits = &usage["credits"];
	let detail = if credits["unlimited"] == true {
		Some("unlimited".to_string())
	} else if credits["has_credits"] == true {
		let messages = [("local", "approx_local_messages"), ("cloud", "approx_cloud_messages")]
			.iter()
			.filter_map(|(kind, k)| credits[*k].as_f64().map(|n| format!("~{n:.0} {kind} messages")))
			.collect::<Vec<_>>()
			.join(", ");
		let balance = credits["balance"]
			.as_str()
			.map(String::from)
			.or(credits["balance"].as_f64().map(|b| b.to_string()));
		Some(
			format!("balance {} {messages}", balance.unwrap_or_else(|| "?".into()))
				.trim()
				.to_string(),
		)
	} else if credits.is_object() {
		Some("none".to_string())
	} else {
		None
	};
	if let Some(detail) = detail {
		let resets = usage["rate_limit_reset_credits"]["available_count"]
			.as_u64()
			.unwrap_or(0);
		let resets = if resets > 0 {
			format!(" · {resets} limit resets to spend")
		} else {
			String::new()
		};
		rows.push(row(service, "credits", None, format!("{detail}{resets}")));
	}
	if rows.is_empty() {
		vec![row(
			service,
			format!("plan {plan}"),
			None,
			"ChatGPT reported no rate limits",
		)]
	} else {
		rows
	}
}

fn copilot_config_token(dir: &Path) -> Option<String> {
	let raw = std::fs::read_to_string(dir.join("config.json")).ok()?;
	let stripped: String = raw
		.lines()
		.filter(|l| !l.trim_start().starts_with("//"))
		.collect::<Vec<_>>()
		.join("\n");
	let cfg: Value = serde_json::from_str(&stripped).ok()?;
	cfg["authTokens"]
		.as_object()?
		.values()
		.find_map(|v| v.as_str().filter(|s| !s.is_empty()).map(String::from))
}

pub(crate) fn copilot() -> Answer {
	let dir = std::env::var_os("COPILOT_HOME")
		.map(PathBuf::from)
		.unwrap_or_else(|| home().join(".copilot"));
	copilot_at(&dir, "Copilot", false)
}

fn copilot_at(dir: &Path, service: &str, extra: bool) -> Answer {
	let user = if let Some(tok) = copilot_config_token(dir) {
		let answer = http::within(Duration::from_secs(10))
			.get("https://api.github.com/copilot_internal/user")
			.header("Authorization", format!("token {tok}"))
			.header("Accept", "application/vnd.github+json")
			.call();
		http::json(answer).ok()
	} else {
		let mut cmd = Command::new("gh");
		cmd.args(["api", "/copilot_internal/user"])
			.stdin(Stdio::null())
			.stderr(Stdio::null());
		if extra {
			cmd.env("GH_CONFIG_DIR", dir.join("gh"));
		}
		cmd.output()
			.ok()
			.filter(|o| o.status.success())
			.and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok())
	};
	let Some(user) = user else {
		let why = "gh gave no answer; it needs to be signed in to GitHub";
		return refused(service, "unavailable", why.into(), 0);
	};
	let date = user["quota_reset_date"].as_str().unwrap_or("");
	let reset = if date.is_empty() {
		String::new()
	} else {
		format!("resets {date}")
	};
	let resets = Date::strptime("%Y-%m-%d", date)
		.and_then(|d| d.to_zoned_datetime(TimeZone::UTC))
		.map_or(0, |t| t.timestamp().as_second());
	let window = month_before(resets);
	let mut rows = Vec::new();
	for (key, label) in [
		("premium_interactions", "premium requests"),
		("chat", "chat"),
		("completions", "completions"),
	] {
		let quota = &user["quota_snapshots"][key];
		if quota.is_null() {
			continue;
		}
		if quota["unlimited"].as_bool() == Some(true) {
			rows.push(row(service, label, None, "unlimited"));
		} else if let Some(left) = quota["percent_remaining"].as_f64() {
			// Premium requests are billed as credits: how many of the month's are gone, and whether more may be bought.
			let counted = match (quota["credits_used"].as_f64(), quota["entitlement"].as_f64()) {
				(Some(used), Some(all)) if all > 0.0 => format!("{used:.0} of {all:.0} credits · "),
				_ => String::new(),
			};
			let overage = if quota["overage_permitted"] == true {
				format!(
					"overage on ({:.0} used) · ",
					quota["overage_count"].as_f64().unwrap_or(0.0)
				)
			} else {
				"no overage · ".to_string()
			};
			rows.push(Row {
				resets,
				window,
				..row(service, label, Some(100.0 - left), format!("{counted}{overage}{reset}"))
			});
		}
	}
	if let Some(plan) = user["access_type_sku"].as_str().or(user["copilot_plan"].as_str()) {
		rows.push(row(service, "plan", None, plan.replace('_', " ")));
	}
	Ok(rows)
}

pub(crate) fn cursor() -> Answer {
	cursor_at(&home().join(".grok"), "Cursor", false)
}

fn cursor_at(dir: &Path, service: &str, extra: bool) -> Answer {
	let mut cmd = Command::new("agent");
	cmd.args(["about", "--format", "json"])
		.stdin(Stdio::null())
		.stderr(Stdio::null());
	if extra {
		cmd.env("GROK_HOME", dir).env("CURSOR_CONFIG_DIR", dir.join("cursor"));
	}
	let about = cmd
		.output()
		.ok()
		.and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok())
		.unwrap_or_default();
	if about.is_null() {
		return refused(service, "plan", "agent gave no answer".into(), 0);
	}
	Ok(match about["subscriptionTier"].as_str() {
		// Its usage API wants requests signed with the key the CLI keeps in the system keyring.
		Some(tier) => vec![row(
			service,
			format!("plan {}", tier.to_lowercase()),
			None,
			"usage and limits only on cursor.com/dashboard",
		)],
		None => vec![row(service, "not signed in", None, "run agent login")],
	})
}

/// Vibe's app server over stdin/stdout, JSON-RPC one message per line; killed when dropped.
struct VibeServer {
	child: std::process::Child,
	stdin: std::process::ChildStdin,
	lines: std::sync::mpsc::Receiver<String>,
	next: u32,
}

impl VibeServer {
	fn start(vibe_home: Option<&Path>) -> Option<Self> {
		use std::io::{BufRead, BufReader};
		let mut cmd = Command::new("vibe-app-server");
		cmd.current_dir(std::env::temp_dir())
			.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.stderr(Stdio::null());
		if let Some(dir) = vibe_home {
			cmd.env("VIBE_HOME", dir).env("VIBE_TOKEN_STORE", "file");
		}
		let mut child = cmd.spawn().ok()?;
		let stdin = child.stdin.take()?;
		let stdout = child.stdout.take()?;
		let (tx, lines) = std::sync::mpsc::channel();
		std::thread::spawn(move || {
			for line in BufReader::new(stdout).lines().map_while(Result::ok) {
				if tx.send(line).is_err() {
					break;
				}
			}
		});
		let mut server = VibeServer {
			child,
			stdin,
			lines,
			next: 0,
		};
		server.call(
			"initialize",
			serde_json::json!({"clientInfo": {"name": "ai-hub", "version": "1"}}),
		)?;
		server.send(&serde_json::json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}))?;
		Some(server)
	}

	fn send(&mut self, message: &Value) -> Option<()> {
		self.stdin.write_all((message.to_string() + "\n").as_bytes()).ok()
	}

	/// A request's result; `None` on an error answer or after 20 s of silence.
	fn call(&mut self, method: &str, params: Value) -> Option<Value> {
		self.next += 1;
		let id = self.next.to_string();
		self.send(&serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
		// Notifications come between answers; wait for the one with this id.
		loop {
			let line = self.lines.recv_timeout(Duration::from_secs(20)).ok()?;
			let Ok(answer) = serde_json::from_str::<Value>(&line) else {
				continue;
			};
			if answer["id"] == id.as_str() {
				return answer.get("result").cloned();
			}
		}
	}
}

impl Drop for VibeServer {
	fn drop(&mut self) {
		let _ = self.child.kill();
		let _ = self.child.wait();
	}
}

/// Vibe's monthly budget, through its own app server, which holds the login and refreshes it. The session it opens
/// is the throwaway kind, which Vibe neither saves nor counts.
pub(crate) fn vibe() -> Answer {
	let dir = std::env::var_os("VIBE_HOME").map_or_else(|| home().join(".vibe"), PathBuf::from);
	vibe_at(&dir, "Vibe", false)
}

fn vibe_at(dir: &Path, service: &str, extra: bool) -> Answer {
	let account = VibeServer::start(extra.then_some(dir)).and_then(|mut server| {
		let start = serde_json::json!({"agentConfig": {"cwd": std::env::temp_dir()}, "kind": "ephemeral"});
		let session = server.call("session/start", start)?["state"]["session"]["id"]
			.as_str()?
			.to_string();
		Some(server.call("account/read", serde_json::json!({"sessionId": session}))?["account"].clone())
	});
	match account.filter(Value::is_object) {
		Some(account) => Ok(vibe_rows_for(service, &account)),
		None => Err(Refused {
			rows: vibe_cached_plan(dir, service),
			why: "Vibe's app server did not answer".into(),
			wait: 0,
		}),
	}
}

#[cfg(test)]
fn vibe_rows(account: &Value) -> Vec<Row> {
	vibe_rows_for("Vibe", account)
}

fn vibe_rows_for(service: &str, account: &Value) -> Vec<Row> {
	let plan = account["plan"]["title"]
		.as_str()
		.or(account["plan"]["name"].as_str())
		.unwrap_or("?");
	let budget = &account["budget"];
	let Some(percent) = budget["usagePercentage"].as_f64() else {
		return vec![row(
			service,
			format!("plan {}", plan.to_lowercase()),
			None,
			"no Vibe budget on this login",
		)];
	};
	let resets_at = budget["resetAt"].as_str().unwrap_or("");
	let resets = agentstats::rfc3339(resets_at);
	let window = month_before(resets);
	let payg = if budget["paygEnabled"] == true {
		"pay-as-you-go past 100%"
	} else {
		"pauses at 100% (pay-as-you-go off)"
	};
	vec![Row {
		resets,
		window,
		..row(
			service,
			"monthly budget",
			Some(percent),
			format!("plan {plan} · {payg} · {}", when(resets_at)),
		)
	}]
}

/// What Vibe last cached of its plan, when its app server does not answer.
fn vibe_cached_plan(dir: &Path, service: &str) -> Vec<Row> {
	let cache = dir.join("whoami_cache.json");
	let text = std::fs::read_to_string(cache).unwrap_or_default();
	let plan = serde_json::from_str::<Value>(&text)
		.ok()
		.and_then(|v| v.as_object()?.values().next().cloned())
		.map(|entry| entry["payload"].clone())
		.unwrap_or_default();
	match plan["plan_name"].as_str() {
		Some(name) => vec![row(
			service,
			format!("plan {}", name.to_lowercase()),
			None,
			"budget unavailable: Vibe's app server did not answer",
		)],
		None => vec![row(service, "not signed in", None, "run vibe --setup")],
	}
}

/// Antigravity's model quota and AI credits, from its own `/usage` and `/credits` commands (no model call).
pub(crate) fn antigravity() -> Answer {
	antigravity_at(&home().join(".gemini"), "Antigravity", false)
}

fn antigravity_at(dir: &Path, service: &str, extra: bool) -> Answer {
	let ask = |command: &str| {
		let mut cmd = Command::new("agy");
		cmd.args(["-p", command, "--output-format", "json"])
			.current_dir(std::env::temp_dir())
			.stdin(Stdio::null())
			.stderr(Stdio::null());
		if extra {
			cmd.env("ANTIGRAVITY_GEMINI_DIR", dir)
				.env("ANTIGRAVITY_APP_DATA_DIR", dir.join("antigravity-cli"))
				.env("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1");
		}
		cmd.output()
			.ok()
			.and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok())
			.map(|v| v["command"]["data"].clone())
	};
	let Some(usage) = ask("/usage") else {
		return refused(service, "quota", "agy did not answer /usage".into(), 0);
	};
	let mut rows = antigravity_rows_for(service, &usage);
	if let Some(left) = ask("/credits").and_then(|c| c["remaining_credits"].as_f64()) {
		rows.push(row(service, "AI credits", None, format!("{left:.0} left")));
	}
	Ok(rows)
}

#[cfg(test)]
fn antigravity_rows(usage: &Value) -> Vec<Row> {
	antigravity_rows_for("Antigravity", usage)
}

fn antigravity_rows_for(service: &str, usage: &Value) -> Vec<Row> {
	let mut rows = Vec::new();
	for group in usage["groups"].as_array().into_iter().flatten() {
		// "Claude and GPT models" reads "Claude+GPT", "Gemini Models" reads "Gemini".
		let name = group["name"].as_str().unwrap_or("models");
		let short = name
			.trim_end_matches(" models")
			.trim_end_matches(" Models")
			.replace(" and ", "+");
		for bucket in group["buckets"].as_array().into_iter().flatten() {
			let (span, window) = match bucket["window"].as_str() {
				Some("weekly") => ("weekly", 7 * 86_400),
				Some("5h") => ("5-hour", 5 * 3600),
				Some(other) => (other, 0),
				None => ("?", 0),
			};
			let label = format!("{short} {span}");
			if bucket["disabled"] == true {
				rows.push(row(
					service,
					label,
					None,
					"not counted while the weekly limit is used up",
				));
				continue;
			}
			let Some(left) = bucket["remaining_fraction"].as_f64() else {
				continue;
			};
			let reset = bucket["reset_time"].as_str().unwrap_or("");
			rows.push(Row {
				resets: agentstats::rfc3339(reset),
				window,
				..row(service, label, Some((1.0 - left) * 100.0), when(reset))
			});
		}
	}
	if rows.is_empty() {
		rows.push(row(service, "quota", None, "agy reported no quota groups"));
	}
	rows
}

fn read_account(id: &str, dir: &Path, service: &str, extra: bool) -> Answer {
	match id {
		"claude" => claude_at(dir, service, extra),
		"codex" => codex_at(dir, service),
		"copilot" => copilot_at(dir, service, extra),
		"cursor" => cursor_at(dir, service, extra),
		"agy" => antigravity_at(dir, service, extra),
		"vibe" => vibe_at(dir, service, extra),
		_ => Ok(vec![row(service, "limits", None, "this CLI reports no plan limits")]),
	}
}

/// Where each app's numbers come from, for the screen to say.
pub fn source(service: &str) -> &'static str {
	let base_name = service.split(" (").next().unwrap_or(service);
	crate::clis::ALL
		.iter()
		.find(|c| c.name == base_name)
		.and_then(|c| c.plan.map(|p| p.1))
		.unwrap_or("nothing on this machine reports this CLI's limits")
}

/// A service's last good answer, shared by both programs and kept over restarts.
#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct Kept {
	/// When it answered; 0 when it never did.
	at: i64,
	/// Not to be asked again before this.
	next: i64,
	/// Why the last request gave nothing.
	why: String,
	rows: Vec<Row>,
}

/// How long an answer stays good, in seconds: the hub and the Studio may both be open.
const FRESH: i64 = 100;

/// What is known of a service after asking it.
fn settle(kept: Option<Kept>, answer: Answer, now: i64) -> Kept {
	match answer {
		Ok(rows) => Kept {
			at: now,
			next: now + FRESH,
			why: String::new(),
			rows,
		},
		Err(no) => {
			let known = kept.filter(|k| k.at > 0);
			Kept {
				next: now + no.wait.max(FRESH),
				why: no.why,
				at: known.as_ref().map_or(0, |k| k.at),
				rows: known.map_or(no.rows, |k| k.rows),
			}
		}
	}
}

/// Brings a refused service's limits up to the newest readings any machine has on file, if they are newer: limits
/// belong to the account, not to the machine.
fn catch_up(kept: &mut Kept, past: &[Reading], service: &str) {
	let mine: Vec<&Reading> = past.iter().filter(|r| r.service == service).collect();
	let Some(at) = mine.iter().map(|r| r.ts).max().filter(|at| *at > kept.at) else {
		return;
	};
	let mut latest: BTreeMap<&str, &Reading> = BTreeMap::new();
	for r in mine {
		let known = latest.entry(&r.label).or_insert(r);
		if r.ts >= known.ts {
			*known = r;
		}
	}
	// A limit that was over by then is one the service no longer has.
	latest.retain(|_, r| r.resets > at);
	if latest.is_empty() {
		return;
	}
	if kept.at == 0 {
		kept.rows.clear();
	}
	kept.at = at;
	for r in latest.into_values() {
		let new = row(service, &r.label, Some(r.percent), resets_on(r.resets));
		match kept.rows.iter_mut().find(|known| known.label == r.label) {
			Some(known) => (known.percent, known.detail, known.resets) = (new.percent, new.detail, r.resets),
			None => kept.rows.push(Row {
				resets: r.resets,
				..new
			}),
		}
	}
}

/// Its rows as they stand now.
fn standing(kept: &Kept, now: i64) -> Vec<Row> {
	let mut rows = kept.rows.clone();
	for row in &mut rows {
		row.at = kept.at;
		if !kept.why.is_empty() {
			let next = stats::local(kept.next).map_or(String::new(), |t| t.strftime("%H:%M").to_string());
			// The rows of a service that never answered give the reason themselves.
			row.note = match kept.at {
				0 => format!("next try {next}"),
				_ => format!("{}, next try {next}", kept.why),
			};
		}
		if row.resets > 0 && row.resets <= now {
			row.percent = None;
			row.detail = "started over since it was read".into();
		}
		row.pace = row
			.percent
			.map(|p| pace(p, row.resets, row.window, kept.at, now))
			.unwrap_or_default();
	}
	rows
}

/// Plan limits of every CLI used here, each with its pace worked out; a CLI with no known limits says so. A service is
/// asked at most every `FRESH` seconds and never before the time it named itself.
pub fn fetch() -> Vec<Row> {
	let path = agentstats::state().join("plans.json");
	// Whoever comes second waits and then finds the first one's answers.
	let _alone = agentstats::lock(&path);
	let mut known: BTreeMap<String, Kept> = std::fs::read(&path)
		.ok()
		.and_then(|bytes| serde_json::from_slice(&bytes).ok())
		.unwrap_or_default();
	let now = Timestamp::now().as_second();
	let h = home();
	let mut tasks: Vec<(String, &'static crate::clis::Cli, String, PathBuf)> = Vec::new();
	for cli in crate::clis::present() {
		for (acct, dir) in crate::clis::account_dirs(cli, &h, true) {
			let service = if acct == "default" {
				cli.name.to_string()
			} else {
				format!("{} ({acct})", cli.name)
			};
			tasks.push((service, cli, acct, dir));
		}
	}
	let parts: Vec<_> = tasks
		.into_iter()
		.map(|(service, cli, acct, dir)| {
			let kept = known.remove(&service);
			std::thread::spawn(move || {
				let extra = acct != "default";
				let state = match (cli.plan, kept) {
					(None, _) => Kept {
						at: now,
						rows: vec![row(&service, "limits", None, "this CLI reports no plan limits")],
						..Default::default()
					},
					(_, Some(kept)) if now < kept.next => kept,
					(Some(_), kept) => settle(kept, read_account(cli.id, &dir, &service, extra), now),
				};
				(service, state)
			})
		})
		.collect();
	let mut states: Vec<(String, Kept)> = parts.into_iter().filter_map(|p| p.join().ok()).collect();
	let past = readings();
	for (service, kept) in states.iter_mut().filter(|(_, kept)| !kept.why.is_empty()) {
		catch_up(kept, &past, service);
	}
	let mut rows: Vec<Row> = states.iter().flat_map(|(_, kept)| standing(kept, now)).collect();
	agentstats::write_atomic(&path, &states.into_iter().collect::<BTreeMap<_, _>>());
	remember(&mut rows, &past, now);
	rows
}

/// "2d 4h", "3h 12m", "9m": the two largest units.
fn span(seconds: i64) -> String {
	let (d, h, m) = (seconds / 86_400, seconds % 86_400 / 3600, seconds % 3600 / 60);
	match (d, h) {
		(0, 0) => format!("{}m", m.max(1)),
		(0, _) => format!("{h}h {m}m"),
		_ => format!("{d}d {h}h"),
	}
}

/// A rate in percent, with a second decimal when it would otherwise read 0.0.
fn rate_text(x: f64) -> String {
	if x > 0.0 && x < 0.1 {
		format!("{x:.2}")
	} else {
		format!("{x:.1}")
	}
}

/// A limit's state in words, most useful first so a narrow screen cuts the least: what is left, where the rate so
/// far ends the window (and when it runs out if sooner), the countdown, how much of the window is gone. The rate is
/// the average over the window until `read`, so a burst early in a long window reads as a steep pace.
fn pace(percent: f64, resets: i64, window: i64, read: i64, now: i64) -> String {
	let left = resets - now;
	if resets == 0 || left <= 0 {
		return String::new();
	}
	let remaining = format!("{:.0}% left", (100.0 - percent).max(0.0));
	let countdown = format!("resets in {}", span(left));
	let gone = window - left;
	if window <= 0 || gone <= 0 {
		return format!("{remaining} · {countdown}");
	}
	if percent >= 100.0 {
		return format!("{remaining} · used up · {countdown}");
	}
	let share = gone as f64 / window as f64;
	let known_for = gone - (now - read);
	// Right after a reset a few requests extrapolate to nonsense.
	if (known_for as f64) < window as f64 * 0.1 {
		return format!(
			"{remaining} · {countdown} · {:.0}% of window gone, too early to project",
			share * 100.0
		);
	}
	// Short windows read per hour, long ones per day.
	let (unit, per) = if window <= 86_400 {
		("h", 3600.0)
	} else {
		("day", 86_400.0)
	};
	let rate = percent / known_for as f64;
	let projected = percent + rate * (resets - read) as f64;
	let outlook = if projected > 100.0 {
		let out = read + ((100.0 - percent) / rate) as i64;
		let at = stats::local(out).map(|t| t.strftime("%a %H:%M").to_string());
		format!("runs out {} ({} early)", at.unwrap_or_default(), span(resets - out))
	} else {
		format!("room for {}%/{unit}", rate_text((100.0 - percent) / left as f64 * per))
	};
	format!(
		"{remaining} · {}%/{unit} → {projected:.0}% at reset · {outlook} · {countdown} · {:.0}% of window gone",
		rate_text(rate * per),
		share * 100.0
	)
}

/// A limit's percentage at one fetch; its window is told apart by when that resets.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct Reading {
	ts: i64,
	service: String,
	label: String,
	resets: i64,
	percent: f64,
}

/// Reset times this close are one window: the API's jitter by a second, real windows are hours apart.
const SAME_WINDOW: i64 = 3600;

/// Every machine's readings.
fn readings() -> Vec<Reading> {
	std::fs::read_dir(stats::dir().join("plans"))
		.into_iter()
		.flatten()
		.flatten()
		.filter_map(|e| std::fs::read_to_string(e.path()).ok())
		.flat_map(|text| {
			text.lines()
				.filter_map(|l| serde_json::from_str(l).ok())
				.collect::<Vec<Reading>>()
		})
		.collect()
}

/// Keeps every limit that moved in `stats/plans/<host>.jsonl` and tells each row how full its windows got.
fn remember(rows: &mut [Row], past: &[Reading], asked: i64) {
	let dir = stats::dir().join("plans");
	let mut moved = String::new();
	for row in rows.iter_mut() {
		let Some(percent) = row.percent.filter(|_| row.resets > 0) else {
			continue;
		};
		let now = Reading {
			ts: row.at,
			service: row.service.clone(),
			label: row.label.clone(),
			resets: row.resets,
			percent,
		};
		let last = past
			.iter()
			.filter(|r| r.service == now.service && r.label == now.label)
			.max_by_key(|r| r.ts);
		let changed = last.is_none_or(|l| (l.resets - now.resets).abs() >= SAME_WINDOW || l.percent != percent);
		if row.at == asked && changed {
			moved += &(serde_json::to_string(&now).unwrap_or_default() + "\n");
		}
		row.windows = windows(past, &now);
		let before = earlier(&row.windows, row.resets);
		if !before.is_empty() {
			row.detail = format!("{} · before {before}", row.detail);
		}
	}
	let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
	if !moved.is_empty() && std::fs::create_dir_all(&dir).is_ok() {
		let _ = std::fs::OpenOptions::new()
			.create(true)
			.append(true)
			.open(dir.join(format!("{}.jsonl", host.trim())))
			.and_then(|mut file| file.write_all(moved.as_bytes()));
	}
}

/// The limit's windows, oldest first: when each resets and the highest percentage read in it.
fn windows(past: &[Reading], now: &Reading) -> Vec<(i64, f64)> {
	let mut mine: Vec<&Reading> = past
		.iter()
		.filter(|r| r.service == now.service && r.label == now.label)
		.chain([now])
		.collect();
	mine.sort_by_key(|r| r.resets);
	let mut peaks: Vec<(i64, f64)> = Vec::new();
	for r in mine {
		match peaks.last_mut() {
			Some((resets, peak)) if r.resets - *resets < SAME_WINDOW => *peak = peak.max(r.percent),
			_ => peaks.push((r.resets, r.percent)),
		}
	}
	peaks
}

/// The peaks of the last three windows before the one that ends at `resets`, e.g. "64 88 100%".
fn earlier(windows: &[(i64, f64)], resets: i64) -> String {
	let peaks: Vec<_> = windows.iter().filter(|(end, _)| resets - end >= SAME_WINDOW).collect();
	let shown: Vec<String> = peaks[peaks.len().saturating_sub(3)..]
		.iter()
		.map(|(_, peak)| format!("{peak:.0}"))
		.collect();
	if shown.is_empty() {
		String::new()
	} else {
		format!("{}%", shown.join(" "))
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;

	fn shown(rows: &[Row]) -> Vec<(String, Option<f64>, String)> {
		rows.iter()
			.map(|r| (r.label.clone(), r.percent, r.detail.clone()))
			.collect()
	}

	#[test]
	fn claude_lists_its_limits_and_extra_spend() {
		let usage = json!({
			"iguana_necktie": { "utilization": 100.0, "limit_dollars": 250, "used_dollars": 251.7 },
			"limits": [
				{ "group": "session", "percent": 48, "resets_at": "", "scope": null },
				{ "group": "weekly", "percent": 88, "resets_at": "", "scope": null },
				{ "group": "weekly", "percent": 0, "resets_at": "", "scope": { "model": { "display_name": "Fable" } } },
			],
			"spend": { "enabled": true, "used": { "amount_minor": 14615, "currency": "EUR", "exponent": 2 }, "limit": null },
		});
		assert_eq!(
			shown(&claude_rows(&usage)),
			[
				("5-hour window".into(), Some(48.0), String::new()),
				("weekly".into(), Some(88.0), String::new()),
				("weekly Fable".into(), Some(0.0), String::new()),
				("usage credits".into(), None, "146.15 EUR used · on".into()),
			]
		);
		// Credits switched off still show what they cost, and why they are off; the weekly split shows who used it.
		let off = json!({
			"limits": [],
			"spend": { "enabled": false, "disabled_reason": "out_of_credits", "used": { "amount_minor": 2179, "currency": "EUR", "exponent": 2 } },
			"seven_day_breakdown": { "rows": [
				{ "display_name": "Claude Code", "percent": 100 },
				{ "display_name": "Chats", "percent": 0 },
			] },
		});
		assert_eq!(
			shown(&claude_rows(&off)),
			[
				(
					"usage credits".into(),
					None,
					"21.79 EUR used · off: out of credits".into()
				),
				("weekly went to".into(), None, "Claude Code 100%".into()),
			]
		);
	}

	#[test]
	fn codex_reports_credits_and_extra_limits() {
		let usage = json!({
			"plan_type": "plus",
			"rate_limit": { "primary_window": { "used_percent": 10, "limit_window_seconds": 18_000, "reset_at": null } },
			"code_review_rate_limit": { "primary_window": { "used_percent": 5, "limit_window_seconds": 604_800, "reset_at": null } },
			"credits": { "has_credits": true, "unlimited": false, "balance": "12.5", "approx_local_messages": 40, "approx_cloud_messages": 8 },
			"rate_limit_reset_credits": { "available_count": 1 },
		});
		let rows = shown(&codex_rows(&usage));
		assert_eq!(rows[1], ("code review weekly".into(), Some(5.0), String::new()));
		assert_eq!(
			rows[2],
			(
				"credits".into(),
				None,
				"balance 12.5 ~40 local messages, ~8 cloud messages · 1 limit resets to spend".into()
			)
		);
	}

	#[test]
	fn antigravity_reads_each_group_and_window() {
		let usage = json!({ "groups": [
			{ "name": "Gemini Models", "buckets": [
				{ "window": "weekly", "remaining_fraction": 0.47, "reset_time": "2026-12-03T12:37:27Z" },
				{ "window": "5h", "remaining_fraction": 0.91, "reset_time": "2026-11-28T16:27:50Z" },
			] },
			{ "name": "Claude and GPT models", "buckets": [
				{ "window": "weekly", "remaining_fraction": 0, "reset_time": "2026-12-03T01:11:33Z" },
				{ "window": "5h", "disabled": true, "remaining_fraction": 1 },
			] },
		] });
		let rows = antigravity_rows(&usage);
		let labels: Vec<(&str, i64)> = rows.iter().map(|r| (r.label.as_str(), r.window)).collect();
		assert_eq!(
			labels,
			[
				("Gemini weekly", 604_800),
				("Gemini 5-hour", 18_000),
				("Claude+GPT weekly", 604_800),
				("Claude+GPT 5-hour", 0)
			]
		);
		assert_eq!(rows[0].percent.map(|p| p.round()), Some(53.0));
		assert_eq!(rows[2].percent, Some(100.0));
		assert_eq!(rows[3].percent, None);
	}

	#[test]
	fn vibe_budget_is_a_monthly_window() {
		let account = json!({
			"plan": { "kind": "chat", "name": "INDIVIDUAL", "title": "Pro" },
			"budget": { "usagePercentage": 0.75, "resetAt": "2026-12-01T00:00:00Z", "paygEnabled": false },
		});
		let rows = vibe_rows(&account);
		assert_eq!(rows[0].label, "monthly budget");
		assert_eq!(rows[0].percent, Some(0.75));
		// November has 30 days.
		assert_eq!(rows[0].window, 30 * 86_400);
		assert!(
			rows[0]
				.detail
				.starts_with("plan Pro · pauses at 100% (pay-as-you-go off) · resets ")
		);
	}

	#[test]
	fn earlier_windows_show_their_peaks_oldest_first() {
		const WEEK: i64 = 7 * 86_400;
		let reading = |week: i64, jitter: i64, percent: f64| Reading {
			ts: 0,
			service: "Claude Code".into(),
			label: "weekly".into(),
			resets: week * WEEK + jitter,
			percent,
		};
		let past = [
			reading(1, 0, 10.0),
			reading(2, 0, 30.0),
			reading(3, 0, 40.0),
			// The same window a second earlier, as the API sometimes reports it.
			reading(3, -1, 64.0),
			reading(4, 0, 100.0),
			reading(5, 1, 12.0),
			Reading {
				label: "5-hour window".into(),
				..reading(4, 7, 99.0)
			},
		];
		let now = reading(5, 0, 20.0);
		let all = windows(&past, &now);
		assert_eq!(all.last().map(|w| w.1), Some(20.0));
		assert_eq!(earlier(&all, now.resets), "30 64 100%");
		let same = reading(1, -1, 50.0);
		assert_eq!(earlier(&windows(&past[..1], &same), same.resets), "");
	}

	#[test]
	fn a_refusal_keeps_the_last_answer_and_waits() {
		let limit = Row {
			resets: 5000,
			window: 5000,
			..row("Claude Code", "5-hour window", Some(40.0), "")
		};
		let good = settle(None, Ok(vec![limit]), 1000);
		let no = refused("Claude Code", "usage unavailable", "limited".into(), 3000);
		let kept = settle(Some(good), no, 2000);
		assert_eq!((kept.at, kept.next), (1000, 5000));
		let rows = standing(&kept, 2000);
		assert_eq!((rows[0].percent, rows[0].at), (Some(40.0), 1000));
		assert!(rows[0].note.starts_with("limited, next try "));
		// 40% in the 1000 s before it was read, whatever the time is now.
		assert!(rows[0].pace.contains("→ 200% at reset"), "{}", rows[0].pace);
		// Once the window is over its percentage means nothing.
		assert_eq!(standing(&kept, 5000)[0].percent, None);
		// Another machine's newer reading of the same account stands in, without the limits that are gone.
		let mut kept = kept;
		let seen = |ts, label: &str, resets, percent| Reading {
			ts,
			service: "Claude Code".into(),
			label: label.into(),
			resets,
			percent,
		};
		let past = [
			seen(1500, "weekly", 9000, 60.0),
			seen(1800, "weekly", 9000, 70.0),
			seen(900, "old limit", 1000, 100.0),
		];
		catch_up(&mut kept, &past, "Claude Code");
		let rows = standing(&kept, 2000);
		assert_eq!(
			(rows.len(), rows[0].percent, rows[1].percent),
			(2, Some(40.0), Some(70.0))
		);
		assert_eq!((rows[1].at, kept.next), (1800, 5000));
		// A limit it already had keeps its window, and so its pace.
		catch_up(&mut kept, &[seen(1900, "5-hour window", 5000, 45.0)], "Claude Code");
		assert!(standing(&kept, 2000)[0].pace.starts_with("55% left · "));
		assert_eq!((kept.rows[0].window, kept.rows.len()), (5000, 2));
		// With nothing kept the reason itself shows.
		let nothing = settle(None, refused("Codex", "login expired", "open Codex".into(), 0), 2000);
		assert_eq!((nothing.at, nothing.rows[0].label.as_str()), (0, "login expired"));
	}

	#[test]
	fn pace_works_out_the_window() {
		const H: i64 = 3600;
		// 5-hour window, 2 hours in, 40% used: 20%/h leads to 100% exactly at the reset.
		assert_eq!(
			pace(40.0, 3 * H, 5 * H, 0, 0),
			"60% left · 20.0%/h → 100% at reset · room for 20.0%/h · resets in 3h 0m · 40% of window gone"
		);
		// 1 hour in, 50% used: out after one more hour, two hours before the reset.
		assert!(pace(50.0, 4 * H, 5 * H, 0, 0).contains("→ 250% at reset · runs out "));
		assert!(pace(50.0, 4 * H, 5 * H, 0, 0).contains("(3h 0m early) · resets in 4h 0m"));
		assert_eq!(pace(100.0, H, 5 * H, 0, 0), "0% left · used up · resets in 1h 0m");
		assert_eq!(
			pace(1.0, 30 * 86_400 - H, 30 * 86_400, 0, 0),
			"99% left · resets in 29d 23h · 0% of window gone, too early to project"
		);
		// No window length: only what is left and when it resets.
		assert_eq!(pace(10.0, 2 * 86_400 + H, 0, 0, 0), "90% left · resets in 2d 1h");
		assert_eq!(pace(10.0, 0, 5 * H, 0, 0), "");
	}

	#[test]
	fn codex_reads_live_windows() {
		let usage = json!({
			"plan_type": "go",
			"rate_limit": {
				"primary_window": { "used_percent": 100, "limit_window_seconds": 2_592_000, "reset_at": null },
				"secondary_window": null,
			},
		});
		assert_eq!(
			shown(&codex_rows(&usage)),
			[("30-day window".into(), Some(100.0), "plan go".into())]
		);
		assert_eq!(window_label(18_000), "5-hour window");
		assert_eq!(window_label(7_200), "2-hour window");
	}
}
