//! Plan usage of the cloud coding agents, read from what each one exposes on this machine.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::stats;

pub struct Row {
	pub service: &'static str,
	pub label: String,
	pub percent: Option<f64>,
	pub detail: String,
	/// When the limit's window resets, unix seconds; 0 when it has none.
	pub resets: i64,
	/// How long the window lasts, in seconds; 0 when unknown.
	pub window: i64,
	/// What the numbers mean now: time left, pace, where the window ends up. Empty without a known window.
	pub pace: String,
}

fn row(service: &'static str, label: impl Into<String>, percent: Option<f64>, detail: impl Into<String>) -> Row {
	Row {
		service,
		label: label.into(),
		percent,
		detail: detail.into(),
		resets: 0,
		window: 0,
		pace: String::new(),
	}
}

fn when(iso: &str) -> String {
	DateTime::parse_from_rfc3339(iso)
		.map(|t| format!("resets {}", t.with_timezone(&Local).format("%a %d %b %H:%M")))
		.unwrap_or_default()
}

fn home() -> PathBuf {
	PathBuf::from(std::env::var("HOME").unwrap_or_default())
}

fn claude_config() -> PathBuf {
	std::env::var_os("CLAUDE_CONFIG_DIR")
		.map(PathBuf::from)
		.unwrap_or_else(|| home().join(".claude"))
}

fn claude_logged_in() -> Option<bool> {
	let output = Command::new("claude")
		.args(["auth", "status", "--json"])
		.stdin(Stdio::null())
		.stderr(Stdio::null())
		.output()
		.ok()?;
	let status: Value = serde_json::from_slice(&output.stdout).ok()?;
	status["loggedIn"].as_bool()
}

pub(crate) fn claude() -> Vec<Row> {
	let config = claude_config();
	let token = [config.join(".credentials.json"), config.join(".credentials")]
		.into_iter()
		.find_map(|path| {
			std::fs::read_to_string(path)
				.ok()
				.and_then(|text| serde_json::from_str::<Value>(&text).ok())
				.and_then(|value| value["claudeAiOauth"]["accessToken"].as_str().map(String::from))
		});
	let Some(token) = token else {
		return match claude_logged_in() {
			Some(true) => vec![row(
				"Claude Code",
				"signed in",
				None,
				"Claude Code is signed in; its usage token is not available to the hub",
			)],
			Some(false) => vec![row(
				"Claude Code",
				"not signed in",
				None,
				"Claude Code reports no active login",
			)],
			None => vec![row(
				"Claude Code",
				"status unavailable",
				None,
				"could not read Claude Code authentication",
			)],
		};
	};
	let response = ureq::AgentBuilder::new()
		.timeout(Duration::from_secs(10))
		.build()
		.get("https://api.anthropic.com/api/oauth/usage")
		.set("Authorization", &format!("Bearer {token}"))
		.set("anthropic-beta", "oauth-2025-04-20")
		.call();
	let usage = match response {
		Ok(r) => r.into_json::<Value>().unwrap_or_default(),
		Err(ureq::Error::Status(401, _)) => {
			return if claude_logged_in() == Some(true) {
				vec![row(
					"Claude Code",
					"signed in · usage unavailable",
					None,
					"Claude Code is signed in, but its usage token needs refreshing",
				)]
			} else {
				vec![row(
					"Claude Code",
					"login expired",
					None,
					"open Claude Code to refresh its login",
				)]
			};
		}
		Err(e) => {
			let detail = match e {
				ureq::Error::Status(429, _) => "Claude usage service rate limited this request".to_string(),
				other => other.to_string(),
			};
			return vec![row("Claude Code", "signed in · usage unavailable", None, detail)];
		}
	};
	claude_rows(&usage)
}

fn claude_rows(usage: &Value) -> Vec<Row> {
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
			resets: DateTime::parse_from_rfc3339(resets).map_or(0, |t| t.timestamp()),
			// The response names its windows but not their length.
			window: match group {
				"session" => 5 * 3600,
				"weekly" => 7 * 86_400,
				_ => 0,
			},
			..row("Claude Code", label, Some(p), when(resets))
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
			"Claude Code",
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
		rows.push(row("Claude Code", "weekly went to", None, shares.join(" · ")));
	}
	if rows.is_empty() {
		vec![row(
			"Claude Code",
			"signed in",
			None,
			"Claude returned no quota windows",
		)]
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
pub(crate) fn codex() -> Vec<Row> {
	let codex_home = std::env::var_os("CODEX_HOME")
		.map(PathBuf::from)
		.unwrap_or_else(|| home().join(".codex"));
	let tokens = std::fs::read_to_string(codex_home.join("auth.json"))
		.ok()
		.and_then(|text| serde_json::from_str::<Value>(&text).ok())
		.map(|auth| auth["tokens"].clone())
		.filter(|tokens| tokens["access_token"].is_string());
	let Some(tokens) = tokens else {
		return vec![row(
			"Codex",
			"not signed in",
			None,
			"Codex has no ChatGPT login on this machine",
		)];
	};
	let response = ureq::AgentBuilder::new()
		.timeout(Duration::from_secs(10))
		.build()
		.get("https://chatgpt.com/backend-api/wham/usage")
		.set(
			"Authorization",
			&format!("Bearer {}", tokens["access_token"].as_str().unwrap_or("")),
		)
		.set("ChatGPT-Account-Id", tokens["account_id"].as_str().unwrap_or(""))
		.call();
	let usage = match response {
		Ok(r) => r.into_json::<Value>().unwrap_or_default(),
		Err(ureq::Error::Status(401, _)) => {
			return vec![row("Codex", "login expired", None, "open Codex to refresh its login")];
		}
		Err(e) => return vec![row("Codex", "usage unavailable", None, e.to_string())],
	};
	codex_rows(&usage)
}

fn codex_rows(usage: &Value) -> Vec<Row> {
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
		let reset = window["reset_at"]
			.as_i64()
			.and_then(|t| DateTime::from_timestamp(t, 0))
			.map(|t| format!("resets {}", t.with_timezone(&Local).format("%a %d %b %H:%M")))
			.unwrap_or_default();
		let detail = match (plan.is_empty(), reset.is_empty()) {
			(true, _) => reset,
			(false, true) => format!("plan {plan}"),
			(false, false) => format!("plan {plan} · {reset}"),
		};
		rows.push(Row {
			resets: window["reset_at"].as_i64().unwrap_or(0),
			window: window["limit_window_seconds"].as_i64().unwrap_or(0),
			..row("Codex", label, Some(p), detail)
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
					"Codex",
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
		rows.push(row("Codex", "credits", None, format!("{detail}{resets}")));
	}
	if rows.is_empty() {
		vec![row(
			"Codex",
			format!("plan {plan}"),
			None,
			"ChatGPT reported no rate limits",
		)]
	} else {
		rows
	}
}

pub(crate) fn copilot() -> Vec<Row> {
	let out = Command::new("gh")
		.args(["api", "/copilot_internal/user"])
		.stdin(Stdio::null())
		.stderr(Stdio::null())
		.output();
	let Some(user) = out
		.ok()
		.filter(|o| o.status.success())
		.and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok())
	else {
		return vec![row("Copilot", "unavailable", None, "needs gh signed in to GitHub")];
	};
	let date = user["quota_reset_date"].as_str().unwrap_or("");
	let reset = if date.is_empty() {
		String::new()
	} else {
		format!("resets {date}")
	};
	let reset_day = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok();
	let midnight = |d: chrono::NaiveDate| d.and_hms_opt(0, 0, 0).map_or(0, |t| t.and_utc().timestamp());
	let resets = reset_day.map_or(0, midnight);
	// Premium requests reset monthly, so the window started a month before the reset.
	let window = reset_day
		.and_then(|d| d.checked_sub_months(chrono::Months::new(1)))
		.map_or(0, |start| resets - midnight(start));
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
			rows.push(row("Copilot", label, None, "unlimited"));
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
				..row(
					"Copilot",
					label,
					Some(100.0 - left),
					format!("{counted}{overage}{reset}"),
				)
			});
		}
	}
	if let Some(plan) = user["access_type_sku"].as_str().or(user["copilot_plan"].as_str()) {
		rows.push(row("Copilot", "plan", None, plan.replace('_', " ")));
	}
	rows
}

pub(crate) fn cursor() -> Vec<Row> {
	let about = Command::new("agent")
		.args(["about", "--format", "json"])
		.stdin(Stdio::null())
		.stderr(Stdio::null())
		.output()
		.ok()
		.and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok())
		.unwrap_or_default();
	match about["subscriptionTier"].as_str() {
		// Its usage API wants requests signed with the key the CLI keeps in the system keyring.
		Some(tier) => vec![row(
			"Cursor",
			format!("plan {}", tier.to_lowercase()),
			None,
			"usage and limits only on cursor.com/dashboard",
		)],
		None => vec![row("Cursor", "not signed in", None, "run agent login")],
	}
}

/// Vibe's app server over stdin/stdout, JSON-RPC one message per line; killed when dropped.
struct VibeServer {
	child: std::process::Child,
	stdin: std::process::ChildStdin,
	lines: std::sync::mpsc::Receiver<String>,
	next: u32,
}

impl VibeServer {
	fn start() -> Option<Self> {
		use std::io::{BufRead, BufReader};
		let mut child = Command::new("vibe-app-server")
			.current_dir(std::env::temp_dir())
			.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.stderr(Stdio::null())
			.spawn()
			.ok()?;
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
pub(crate) fn vibe() -> Vec<Row> {
	let account = VibeServer::start().and_then(|mut server| {
		let start = serde_json::json!({"agentConfig": {"cwd": std::env::temp_dir()}, "kind": "ephemeral"});
		let session = server.call("session/start", start)?["state"]["session"]["id"]
			.as_str()?
			.to_string();
		Some(server.call("account/read", serde_json::json!({"sessionId": session}))?["account"].clone())
	});
	vibe_rows(account.as_ref())
}

fn vibe_rows(account: Option<&Value>) -> Vec<Row> {
	let Some(account) = account.filter(|a| a.is_object()) else {
		return vibe_cached_plan();
	};
	let plan = account["plan"]["title"]
		.as_str()
		.or(account["plan"]["name"].as_str())
		.unwrap_or("?");
	let budget = &account["budget"];
	let Some(percent) = budget["usagePercentage"].as_f64() else {
		return vec![row(
			"Vibe",
			format!("plan {}", plan.to_lowercase()),
			None,
			"no Vibe budget on this login",
		)];
	};
	let resets_at = budget["resetAt"].as_str().unwrap_or("");
	let resets = DateTime::parse_from_rfc3339(resets_at).map_or(0, |t| t.timestamp());
	// A monthly allowance: the window is the month before the reset.
	let window = DateTime::parse_from_rfc3339(resets_at)
		.ok()
		.and_then(|t| t.checked_sub_months(chrono::Months::new(1)))
		.map_or(0, |start| resets - start.timestamp());
	let payg = if budget["paygEnabled"] == true {
		"pay-as-you-go past 100%"
	} else {
		"pauses at 100% (pay-as-you-go off)"
	};
	vec![Row {
		resets,
		window,
		..row(
			"Vibe",
			"monthly budget",
			Some(percent),
			format!("plan {plan} · {payg} · {}", when(resets_at)),
		)
	}]
}

/// What Vibe last cached of its plan, when its app server does not answer.
fn vibe_cached_plan() -> Vec<Row> {
	let cache = std::env::var_os("VIBE_HOME")
		.map_or_else(|| home().join(".vibe"), PathBuf::from)
		.join("whoami_cache.json");
	let text = std::fs::read_to_string(cache).unwrap_or_default();
	let plan = serde_json::from_str::<Value>(&text)
		.ok()
		.and_then(|v| v.as_object()?.values().next().cloned())
		.map(|entry| entry["payload"].clone())
		.unwrap_or_default();
	match plan["plan_name"].as_str() {
		Some(name) => vec![row(
			"Vibe",
			format!("plan {}", name.to_lowercase()),
			None,
			"budget unavailable: Vibe's app server did not answer",
		)],
		None => vec![row("Vibe", "not signed in", None, "run vibe --setup")],
	}
}

/// Antigravity's model quota and AI credits, from its own `/usage` and `/credits` commands (no model call).
pub(crate) fn antigravity() -> Vec<Row> {
	let ask = |command: &str| {
		Command::new("agy")
			.args(["-p", command, "--output-format", "json"])
			.current_dir(std::env::temp_dir())
			.stdin(Stdio::null())
			.stderr(Stdio::null())
			.output()
			.ok()
			.and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok())
			.map(|v| v["command"]["data"].clone())
	};
	let Some(usage) = ask("/usage") else {
		return vec![row("Antigravity", "quota", None, "agy did not answer /usage")];
	};
	let mut rows = antigravity_rows(&usage);
	if let Some(left) = ask("/credits").and_then(|c| c["remaining_credits"].as_f64()) {
		rows.push(row("Antigravity", "AI credits", None, format!("{left:.0} left")));
	}
	rows
}

fn antigravity_rows(usage: &Value) -> Vec<Row> {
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
					"Antigravity",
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
				resets: DateTime::parse_from_rfc3339(reset).map_or(0, |t| t.timestamp()),
				window,
				..row("Antigravity", label, Some((1.0 - left) * 100.0), when(reset))
			});
		}
	}
	if rows.is_empty() {
		rows.push(row("Antigravity", "quota", None, "agy reported no quota groups"));
	}
	rows
}

/// Where each app's numbers come from, for the screen to say.
pub fn source(service: &str) -> &'static str {
	crate::clis::ALL
		.iter()
		.find(|c| c.name == service)
		.and_then(|c| c.plan.map(|p| p.1))
		.unwrap_or("nothing on this machine reports this CLI's limits")
}

/// Plan limits of every CLI used here, each with its pace worked out; a CLI with no known limits says so.
pub fn fetch() -> Vec<Row> {
	let parts: Vec<_> = crate::clis::present()
		.into_iter()
		.map(|cli| {
			std::thread::spawn(move || match cli.plan {
				Some((read, _)) => read(),
				None => vec![row(cli.name, "limits", None, "this CLI reports no plan limits")],
			})
		})
		.collect();
	let mut rows: Vec<Row> = parts.into_iter().flat_map(|p| p.join().unwrap_or_default()).collect();
	let now = chrono::Utc::now().timestamp();
	for row in &mut rows {
		row.pace = row
			.percent
			.map(|p| pace(p, row.resets, row.window, now))
			.unwrap_or_default();
	}
	remember(&mut rows);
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
/// the average over the window so far, so a burst early in a long window reads as a steep pace.
fn pace(percent: f64, resets: i64, window: i64, now: i64) -> String {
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
	// Right after a reset a few requests extrapolate to nonsense.
	if share < 0.1 {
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
	let rate = percent / gone as f64;
	let projected = percent + rate * left as f64;
	let outlook = if projected > 100.0 {
		let out = now + ((100.0 - percent) / rate) as i64;
		let at = DateTime::from_timestamp(out, 0).map(|t| t.with_timezone(&Local).format("%a %H:%M").to_string());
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

/// Keeps every limit that moved in `stats/plans/<host>.jsonl` and tells each row how full its earlier windows got.
fn remember(rows: &mut [Row]) {
	let dir = stats::dir().join("plans");
	let past: Vec<Reading> = std::fs::read_dir(&dir)
		.into_iter()
		.flatten()
		.flatten()
		.filter_map(|e| std::fs::read_to_string(e.path()).ok())
		.flat_map(|text| {
			text.lines()
				.filter_map(|l| serde_json::from_str(l).ok())
				.collect::<Vec<Reading>>()
		})
		.collect();
	let mut moved = String::new();
	for row in rows.iter_mut() {
		let Some(percent) = row.percent.filter(|_| row.resets > 0) else {
			continue;
		};
		let now = Reading {
			ts: chrono::Utc::now().timestamp(),
			service: row.service.into(),
			label: row.label.clone(),
			resets: row.resets,
			percent,
		};
		let last = past
			.iter()
			.filter(|r| r.service == now.service && r.label == now.label)
			.max_by_key(|r| r.ts);
		if last.is_none_or(|l| (l.resets - now.resets).abs() >= SAME_WINDOW || l.percent != percent) {
			moved += &(serde_json::to_string(&now).unwrap_or_default() + "\n");
		}
		let before = earlier(&past, &now);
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

/// The peak of each of the limit's last three earlier windows, oldest first, e.g. "64 88 100%".
fn earlier(past: &[Reading], now: &Reading) -> String {
	let mut mine: Vec<&Reading> = past
		.iter()
		.filter(|r| r.service == now.service && r.label == now.label)
		.filter(|r| (r.resets - now.resets).abs() >= SAME_WINDOW)
		.collect();
	mine.sort_by_key(|r| r.resets);
	let mut peaks: Vec<(i64, f64)> = Vec::new();
	for r in mine {
		match peaks.last_mut() {
			Some((resets, peak)) if r.resets - *resets < SAME_WINDOW => *peak = peak.max(r.percent),
			_ => peaks.push((r.resets, r.percent)),
		}
	}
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
		let rows = vibe_rows(Some(&account));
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
		assert_eq!(earlier(&past, &now), "30 64 100%");
		assert_eq!(earlier(&past[..1], &reading(1, -1, 50.0)), "");
	}

	#[test]
	fn pace_works_out_the_window() {
		const H: i64 = 3600;
		// 5-hour window, 2 hours in, 40% used: 20%/h leads to 100% exactly at the reset.
		assert_eq!(
			pace(40.0, 3 * H, 5 * H, 0),
			"60% left · 20.0%/h → 100% at reset · room for 20.0%/h · resets in 3h 0m · 40% of window gone"
		);
		// 1 hour in, 50% used: out after one more hour, two hours before the reset.
		assert!(pace(50.0, 4 * H, 5 * H, 0).contains("→ 250% at reset · runs out "));
		assert!(pace(50.0, 4 * H, 5 * H, 0).contains("(3h 0m early) · resets in 4h 0m"));
		assert_eq!(pace(100.0, H, 5 * H, 0), "0% left · used up · resets in 1h 0m");
		assert_eq!(
			pace(1.0, 30 * 86_400 - H, 30 * 86_400, 0),
			"99% left · resets in 29d 23h · 0% of window gone, too early to project"
		);
		// No window length: only what is left and when it resets.
		assert_eq!(pace(10.0, 2 * 86_400 + H, 0, 0), "90% left · resets in 2d 1h");
		assert_eq!(pace(10.0, 0, 5 * H, 0), "");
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
