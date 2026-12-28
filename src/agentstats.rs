//! Usage of every AI CLI in use, read from what each keeps on this machine, plus the Studio's own replies,
//! summed per day, hour, model and project.
//! Each machine writes its sums to its own file under the stats directory. Only counts are stored, never prompts or replies.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::UNIX_EPOCH;

use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clis::{self, Log};
use crate::config::{self, RemoteMachine};
use crate::{prices, stats};

fn zero(n: &u64) -> bool {
	*n == 0
}

/// What one app used in one hour, split as finely as its logs allow; empty and zero fields are left out of the files.
#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
#[serde(default)]
pub struct Row {
	#[serde(skip_serializing_if = "String::is_empty")]
	pub host: String,
	pub agent: String,
	/// Local date, YYYY-MM-DD.
	pub day: String,
	/// Local hour of the day, 0-23.
	pub hour: u8,
	/// The folder the app worked in, as a path on its machine; empty when the app does not say.
	#[serde(skip_serializing_if = "String::is_empty")]
	pub project: String,
	/// Empty on rows that only count sessions and prompts.
	#[serde(skip_serializing_if = "String::is_empty")]
	pub model: String,
	/// The app's own id of the session; a subagent's use belongs to the session that started it.
	#[serde(skip_serializing_if = "String::is_empty")]
	pub session: String,
	/// Who in the session used the model: empty for the session itself, else "subagent" or "advisor".
	#[serde(skip_serializing_if = "String::is_empty")]
	pub role: String,
	/// Sessions these rows stand for when they carry no session id (files written before 1.1).
	#[serde(skip_serializing_if = "zero")]
	pub sessions: u64,
	#[serde(skip_serializing_if = "zero")]
	pub prompts: u64,
	#[serde(skip_serializing_if = "zero")]
	pub requests: u64,
	/// Every input token, cached ones included.
	#[serde(skip_serializing_if = "zero")]
	pub input: u64,
	/// The part of the input read from the prompt cache.
	#[serde(skip_serializing_if = "zero")]
	pub cached: u64,
	/// The part of the input written to the prompt cache.
	#[serde(skip_serializing_if = "zero")]
	pub cache_write: u64,
	/// The part of the cache writes kept for an hour.
	#[serde(skip_serializing_if = "zero")]
	pub cache_write_1h: u64,
	/// Every output token, thinking included.
	#[serde(skip_serializing_if = "zero")]
	pub output: u64,
	/// The part of the output spent on thinking.
	#[serde(skip_serializing_if = "zero")]
	pub thinking: u64,
	/// Web searches the model's vendor ran.
	#[serde(skip_serializing_if = "zero")]
	pub searches: u64,
	/// Bytes of text the model wrote: replies, thinking and tool-call input.
	#[serde(skip_serializing_if = "zero")]
	pub written: u64,
	/// Requests from logs that were deleted before cache writes, thinking and advisors were counted.
	#[serde(skip_serializing_if = "zero")]
	pub coarse: u64,
	/// Last activity, unix seconds.
	pub last: i64,
	/// List price in US dollars, worked out by [`prices::fill`].
	#[serde(skip)]
	pub cost: f64,
	/// Tokens of models without a known price.
	#[serde(skip)]
	pub unpriced: u64,
}

impl Row {
	pub(crate) fn add(&mut self, o: &Row) {
		self.sessions += o.sessions;
		self.prompts += o.prompts;
		self.requests += o.requests;
		self.input += o.input;
		self.cached += o.cached;
		self.cache_write += o.cache_write;
		self.cache_write_1h += o.cache_write_1h;
		self.output += o.output;
		self.thinking += o.thinking;
		self.searches += o.searches;
		self.written += o.written;
		self.coarse += o.coarse;
		self.last = self.last.max(o.last);
		self.cost += o.cost;
		self.unpriced += o.unpriced;
	}
}

/// Local date and hour.
fn day_hour(ts: i64) -> (String, u8) {
	stats::local(ts).map_or_else(Default::default, |t| (t.date().to_string(), t.hour() as u8))
}

/// Bytes of text in content blocks: replies, thinking and tool-call input.
fn written(content: &Value) -> u64 {
	content
		.as_array()
		.into_iter()
		.flatten()
		.map(|block| match block["type"].as_str() {
			Some("tool_use") => block["input"].to_string().len(),
			_ => block["text"]
				.as_str()
				.or(block["thinking"].as_str())
				.map_or(0, str::len),
		})
		.sum::<usize>() as u64
}

/// Rows summed per hour, model, role, project and session; readers set the last two before adding what happened there.
#[derive(Default)]
struct Sums {
	project: String,
	session: String,
	rows: HashMap<(String, u8, String, String, String, String), Row>,
}

impl Sums {
	fn add(&mut self, ts: i64, model: &str, row: Row) {
		self.add_as("", ts, model, row);
	}

	fn add_as(&mut self, role: &str, ts: i64, model: &str, row: Row) {
		let (day, hour) = day_hour(ts);
		let key = (
			day.clone(),
			hour,
			model.to_string(),
			role.to_string(),
			self.project.clone(),
			self.session.clone(),
		);
		let entry = self.rows.entry(key).or_insert_with(|| Row {
			day,
			hour,
			model: model.to_string(),
			role: role.to_string(),
			project: self.project.clone(),
			session: self.session.clone(),
			..Default::default()
		});
		entry.add(&Row { last: ts, ..row });
	}

	fn rows(self) -> Vec<Row> {
		self.rows.into_values().collect()
	}
}

/// Rows added up, a session counted once however many rows it has.
#[derive(Default)]
pub struct Sum<'a> {
	pub row: Row,
	named: HashSet<&'a str>,
}

impl<'a> Sum<'a> {
	pub fn add(&mut self, r: &'a Row) {
		self.row.add(r);
		if !r.session.is_empty() {
			self.named.insert(&r.session);
		}
	}

	pub fn sessions(&self) -> u64 {
		self.named.len() as u64 + self.row.sessions
	}
}

/// The folder names above and including a path, nearest first.
fn folder(path: &Path, up: usize) -> String {
	path.ancestors()
		.nth(up)
		.and_then(Path::file_name)
		.map(|n| n.to_string_lossy().into_owned())
		.unwrap_or_default()
}

/// A folder name with every `/`, `.` and other non-letter written as `-`, as Claude Code and Cursor name their
/// project folders, turned back into the path that exists here; what does not exist stays dashed (another machine).
fn undash(name: &str) -> String {
	let dashed = |s: &str| {
		s.chars()
			.map(|c| if c.is_alphanumeric() { c } else { '-' })
			.collect::<String>()
	};
	let mut path = PathBuf::from("/");
	let mut rest = name.strip_prefix('-').unwrap_or(name).to_string();
	while !rest.is_empty() {
		// The longest folder name here that the rest starts with, so dashes and dots inside names survive.
		let next = std::fs::read_dir(&path)
			.into_iter()
			.flatten()
			.flatten()
			.map(|e| e.file_name().to_string_lossy().into_owned())
			.filter(|n| {
				let d = dashed(n);
				(rest == d || rest.starts_with(&format!("{d}-"))) && path.join(n).is_dir()
			})
			.max_by_key(String::len);
		let Some(next) = next else {
			return path.join(&rest).display().to_string();
		};
		rest = rest[next.len()..].strip_prefix('-').unwrap_or("").to_string();
		path.push(next);
	}
	path.display().to_string()
}

fn home() -> PathBuf {
	PathBuf::from(std::env::var("HOME").unwrap_or_default())
}

fn config(var: &str, dir: &str) -> PathBuf {
	std::env::var_os(var).map_or_else(|| home().join(dir), PathBuf::from)
}

pub(crate) fn rfc3339(text: &str) -> i64 {
	text.parse::<Timestamp>().map_or(0, Timestamp::as_second)
}

/// Lines as text; unreadable ones are skipped rather than ending the file.
fn lines(path: &Path) -> impl Iterator<Item = String> {
	File::open(path)
		.into_iter()
		.flat_map(|f| BufReader::new(f).split(b'\n').map_while(Result::ok))
		.filter_map(|line| String::from_utf8(line).ok())
}

/// Every file under a folder that `keep` accepts. Symlinked folders are not followed: Claude Code's memory links
/// point outside its logs.
fn files_under(dir: &Path, keep: fn(&Path) -> bool) -> Vec<PathBuf> {
	let mut found = Vec::new();
	let mut stack = vec![dir.to_path_buf()];
	while let Some(dir) = stack.pop() {
		for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
			let path = entry.path();
			if entry.file_type().is_ok_and(|t| t.is_dir()) {
				stack.push(path);
			} else if keep(&path) {
				found.push(path);
			}
		}
	}
	found
}

/// Whether Claude Code logged this line for something a person or a script asked, not for a tool result, a reminder or
/// a message between agents.
fn claude_prompt(entry: &Value) -> bool {
	let own = |key: &str, fine: &[&str]| entry[key].as_str().is_none_or(|v| fine.contains(&v));
	let content = &entry["message"]["content"];
	let text = content.as_str().or_else(|| {
		content
			.as_array()?
			.iter()
			.find_map(|b| b["text"].as_str().filter(|_| b["type"] == "text"))
	});
	entry["type"] == "user"
		&& entry["isMeta"] != true
		&& entry["isSidechain"] != true
		&& entry["origin"]["kind"].as_str().is_none_or(|k| k == "human")
		&& own("promptSource", &["typed", "queued", "sdk"])
		&& text.is_some_and(|t| !t.starts_with("<local-command") && !t.starts_with("[Request interrupted"))
}

/// The session a transcript belongs to: its own name, or for a subagent's log the folder of the session above it.
fn claude_session(path: &Path) -> String {
	let subagents = path.ancestors().find(|a| a.ends_with("subagents"));
	match subagents.and_then(Path::parent).and_then(Path::file_name) {
		Some(session) => session.to_string_lossy().into_owned(),
		None => path
			.file_stem()
			.map(|n| n.to_string_lossy().into_owned())
			.unwrap_or_default(),
	}
}

/// A Claude Code transcript. Each API message is logged once per content block, so its usage counts once per id
/// while every line adds its block's text.
pub(crate) fn claude_log(path: &Path) -> Vec<Row> {
	#[derive(Deserialize)]
	struct Line {
		timestamp: String,
		#[serde(default, rename = "isSidechain")]
		subagent: bool,
		message: Message,
	}
	#[derive(Deserialize)]
	struct Message {
		id: String,
		model: String,
		usage: Usage,
		#[serde(default)]
		content: Value,
	}
	#[derive(Deserialize, Default)]
	#[serde(default)]
	struct Usage {
		#[serde(flatten)]
		tokens: Tokens,
		// Newer details stay optional, so a shape this reader does not know costs a detail and never the message.
		output_tokens_details: Option<Details>,
		server_tool_use: Option<Searches>,
		/// What the request ran inside: its own turns, and calls to other models that `tokens` leaves out.
		iterations: Value,
	}
	#[derive(Deserialize, Default)]
	#[serde(default)]
	struct Tokens {
		input_tokens: u64,
		cache_creation_input_tokens: u64,
		cache_read_input_tokens: u64,
		output_tokens: u64,
		cache_creation: Option<Written>,
	}
	#[derive(Deserialize, Default)]
	#[serde(default)]
	struct Written {
		ephemeral_1h_input_tokens: u64,
	}
	#[derive(Deserialize, Default)]
	#[serde(default)]
	struct Details {
		thinking_tokens: u64,
	}
	#[derive(Deserialize, Default)]
	#[serde(default)]
	struct Searches {
		web_search_requests: u64,
	}
	#[derive(Deserialize, Default)]
	#[serde(default)]
	struct Iteration {
		r#type: String,
		model: Option<String>,
		#[serde(flatten)]
		tokens: Tokens,
	}
	let counted = |t: &Tokens| Row {
		requests: 1,
		input: t.input_tokens + t.cache_creation_input_tokens + t.cache_read_input_tokens,
		cached: t.cache_read_input_tokens,
		cache_write: t.cache_creation_input_tokens,
		cache_write_1h: t.cache_creation.as_ref().map_or(0, |w| w.ephemeral_1h_input_tokens),
		output: t.output_tokens,
		..Default::default()
	};
	let mut sums = Sums {
		session: claude_session(path),
		..Default::default()
	};
	let mut seen = HashSet::new();
	for line in lines(path) {
		// The first working folder logged is where the session started; later ones follow the shell's cd.
		if sums.project.is_empty() && line.contains("\"cwd\":\"") {
			let entry: Value = serde_json::from_str(&line).unwrap_or_default();
			sums.project = entry["cwd"].as_str().unwrap_or_default().to_string();
		}
		if !line.contains("\"type\":\"assistant\"") {
			if line.contains("\"type\":\"user\"") && !line.contains("\"type\":\"tool_result\"") {
				let entry: Value = serde_json::from_str(&line).unwrap_or_default();
				if claude_prompt(&entry) {
					let row = Row {
						prompts: 1,
						..Default::default()
					};
					sums.add(rfc3339(entry["timestamp"].as_str().unwrap_or("")), "", row);
				}
			}
			continue;
		}
		let Ok(Line {
			timestamp,
			subagent,
			message,
		}) = serde_json::from_str::<Line>(&line)
		else {
			continue;
		};
		// Locally made error messages carry this model and no real usage.
		if message.model == "<synthetic>" {
			continue;
		}
		if sums.project.is_empty() {
			sums.project = claude_folder(path);
		}
		let ts = rfc3339(&timestamp);
		let role = if subagent { "subagent" } else { "" };
		let mut row = Row {
			written: written(&message.content),
			..Default::default()
		};
		if seen.insert(message.id) {
			let u = message.usage;
			row = Row {
				thinking: u.output_tokens_details.map_or(0, |d| d.thinking_tokens),
				searches: u.server_tool_use.map_or(0, |s| s.web_search_requests),
				written: row.written,
				..counted(&u.tokens)
			};
			// An advisor's answer is billed at its own model's price, on top of the message that asked for it.
			let inside = u.iterations.as_array().into_iter().flatten();
			for other in inside.filter_map(|i| Iteration::deserialize(i).ok()) {
				if other.r#type == "message" {
					continue;
				}
				let model = other.model.as_deref().unwrap_or(&message.model);
				let role = other.r#type.trim_end_matches("_message");
				sums.add_as(role, ts, model, counted(&other.tokens));
			}
		}
		sums.add_as(role, ts, &message.model, row);
	}
	sums.rows()
}

/// The project a Claude Code transcript belongs to, from its folder under `projects/`.
fn claude_folder(path: &Path) -> String {
	path.ancestors()
		.zip(path.ancestors().skip(1))
		.find(|(_, parent)| parent.file_name().is_some_and(|n| n == "projects"))
		.and_then(|(folder, _)| folder.file_name())
		.map(|n| undash(&n.to_string_lossy()))
		.unwrap_or_default()
}

/// A Codex rollout. Its token counts are running totals, so each request is the growth since the previous one.
pub(crate) fn codex_log(path: &Path) -> Vec<Row> {
	let mut sums = Sums::default();
	let mut model = String::new();
	let mut role = "";
	let mut before = [0u64; 5];
	let wanted = [
		"\"session_meta\"",
		"\"turn_context\"",
		"\"token_count\"",
		"\"response_item\"",
		"\"UserMessage\"",
		"\"user_message\"",
	];
	for line in lines(path).filter(|l| wanted.iter().any(|w| l.contains(w))) {
		let Ok(event) = serde_json::from_str::<Value>(&line) else {
			continue;
		};
		let payload = &event["payload"];
		let ts = rfc3339(event["timestamp"].as_str().unwrap_or(""));
		if event["type"] == "session_meta" {
			// A subagent's rollout starts with its own entry and repeats its parent's after it.
			if sums.session.is_empty() {
				let parent = &payload["source"]["subagent"]["thread_spawn"]["parent_thread_id"];
				if payload["source"]["subagent"].is_null() {
					sums.session = payload["id"].as_str().unwrap_or_default().to_string();
				} else {
					role = "subagent";
					let id = parent.as_str().or(payload["session_id"].as_str());
					sums.session = id.or(payload["id"].as_str()).unwrap_or_default().to_string();
				}
				sums.project = payload["cwd"].as_str().unwrap_or_default().to_string();
				sums.add_as(role, ts, "", Row::default());
			}
			continue;
		}
		if event["type"] == "event_msg" {
			let typed = payload["type"] == "user_message" || payload["item"]["type"] == "UserMessage";
			if typed && role.is_empty() {
				let row = Row {
					prompts: 1,
					..Default::default()
				};
				sums.add(ts, "", row);
			}
			if payload["type"] != "token_count" {
				continue;
			}
		}
		if event["type"] == "turn_context" {
			model = payload["model"].as_str().unwrap_or_default().to_string();
			if sums.project.is_empty() {
				sums.project = payload["cwd"].as_str().unwrap_or_default().to_string();
			}
			continue;
		}
		if event["type"] == "response_item" {
			let bytes = match payload["type"].as_str() {
				Some("message") if payload["role"] == "assistant" => written(&payload["content"]),
				Some("reasoning") => written(&payload["summary"]),
				Some("custom_tool_call") => payload["input"].as_str().map_or(0, |s| s.len() as u64),
				Some("function_call") => payload["arguments"].as_str().map_or(0, |s| s.len() as u64),
				_ => 0,
			};
			if bytes > 0 {
				sums.add_as(
					role,
					ts,
					&model,
					Row {
						written: bytes,
						..Default::default()
					},
				);
			}
			continue;
		}
		let total = &payload["info"]["total_token_usage"];
		let now = [
			"input_tokens",
			"cached_input_tokens",
			"output_tokens",
			"cache_write_input_tokens",
			"reasoning_output_tokens",
		]
		.map(|k| total[k].as_u64().unwrap_or(0));
		// A total that shrank started over, so all of it is new.
		let grew = if now.iter().zip(&before).any(|(n, b)| n < b) {
			now
		} else {
			[0, 1, 2, 3, 4].map(|i| now[i] - before[i])
		};
		before = now;
		if grew[0] + grew[2] > 0 {
			sums.add_as(
				role,
				ts,
				&model,
				Row {
					requests: 1,
					input: grew[0],
					cached: grew[1],
					output: grew[2],
					cache_write: grew[3],
					thinking: grew[4],
					..Default::default()
				},
			);
		}
	}
	sums.rows()
}

/// An Antigravity CLI transcript (`~/.gemini/antigravity-cli/brain/*/.system_generated/logs/transcript.jsonl`).
pub(crate) fn antigravity_log(path: &Path) -> Vec<Row> {
	// brain/SESSION/.system_generated/logs/transcript.jsonl
	let mut sums = Sums {
		session: folder(path, 3),
		..Default::default()
	};
	let mut placed = false;
	// Transcripts do not name their folder; the CLI's prompt history does, so the first prompt's entry gives it.
	let history = path.ancestors().nth(5).map(|cli| cli.join("history.jsonl"));
	let workspaces: Vec<(i64, String)> = history
		.iter()
		.flat_map(|h| lines(h))
		.filter_map(|l| {
			let v: Value = serde_json::from_str(&l).ok()?;
			Some((v["timestamp"].as_i64()? / 1000, v["workspace"].as_str()?.to_string()))
		})
		.collect();
	for line in lines(path) {
		if !line.contains("\"PLANNER_RESPONSE\"") && !line.contains("\"USER_INPUT\"") {
			continue;
		}
		let Ok(entry) = serde_json::from_str::<Value>(&line) else {
			continue;
		};
		let ts = rfc3339(entry["created_at"].as_str().unwrap_or(""));
		match entry["type"].as_str() {
			Some("USER_INPUT") => {
				if !placed {
					sums.project = workspaces
						.iter()
						.filter(|(at, _)| (at - ts).abs() <= 120)
						.min_by_key(|(at, _)| (at - ts).abs())
						.map(|(_, w)| w.clone())
						.unwrap_or_default();
				}
				placed = true;
				sums.add(
					ts,
					"",
					Row {
						prompts: 1,
						..Default::default()
					},
				);
			}
			Some("PLANNER_RESPONSE") => {
				let model = entry["model"].as_str().unwrap_or("");
				let in_tok = entry["input_tokens"].as_u64().unwrap_or(0);
				let cache_tok = entry["cache_read_tokens"].as_u64().unwrap_or(0);
				let out_tok = entry["output_tokens"].as_u64().unwrap_or(0);
				let content_b = entry["content"].as_str().map_or(0, str::len);
				let think_b = entry["thinking"].as_str().map_or(0, str::len);
				let tools_b = entry
					.get("tool_calls")
					.and_then(Value::as_array)
					.map_or(0, |a| a.iter().map(|t| t.to_string().len()).sum::<usize>());
				sums.add(
					ts,
					model,
					Row {
						requests: 1,
						input: in_tok + cache_tok,
						cached: cache_tok,
						output: out_tok,
						written: (content_b + think_b + tools_b) as u64,
						..Default::default()
					},
				);
			}
			_ => {}
		}
	}
	sums.rows()
}

/// The time Cursor writes above a prompt, such as "Sunday, Dec 20, 2026, 3:47 AM (UTC+1)".
fn cursor_time(line: &str) -> Option<i64> {
	let text = line.split_once("<timestamp>")?.1.split_once("</timestamp>")?.0;
	let (local, zone) = text.split_once(" (UTC")?;
	let local = DateTime::strptime("%A, %b %e, %Y, %I:%M %p", local).ok()?;
	let local = local.to_zoned_datetime(TimeZone::UTC).ok()?.timestamp().as_second();
	let zone = zone.trim_end_matches(')').replace('−', "-");
	let (hours, minutes) = zone.split_once(':').unwrap_or((&zone, "0"));
	let ahead = hours.trim_start_matches(['+', '-']).parse::<i64>().unwrap_or(0) * 60 + minutes.parse::<i64>().ok()?;
	let ahead = if zone.starts_with('-') { -ahead } else { ahead };
	Some(local - ahead * 60)
}

/// The chat a Cursor transcript belongs to: its own name, or for a subagent's the folder of the chat above it.
fn cursor_session(path: &Path) -> String {
	let subagents = path.ancestors().find(|a| a.ends_with("subagents"));
	folder(subagents.unwrap_or(path), 1)
}

/// The tokens Cursor's own agent host saves beside a chat, one entry per turn. Older chats have no such file.
pub(crate) fn cursor_usage(path: &Path) -> Vec<Row> {
	let mut sums = Sums {
		session: folder(path, 1),
		project: json_file(&path.with_file_name("meta.json"))["workspacePaths"][0]
			.as_str()
			.unwrap_or_default()
			.to_string(),
		..Default::default()
	};
	for turn in json_file(path)["turns"].as_array().into_iter().flatten() {
		let ts = rfc3339(turn["endedAt"].as_str().unwrap_or(""));
		for (model, used) in turn["modelUsage"].as_object().into_iter().flatten() {
			let n = |k: &str| used[k].as_u64().unwrap_or(0);
			let row = Row {
				requests: n("modelCalls"),
				input: n("inputTokens"),
				cached: n("cachedReadTokens"),
				cache_write: n("cacheCreationTokens"),
				output: n("outputTokens"),
				thinking: n("reasoningTokens"),
				..Default::default()
			};
			sums.add(ts, model, row);
		}
	}
	sums.rows()
}

/// A Cursor Agent chat. It holds no token counts, and older ones no times: those count when the file last changed.
pub(crate) fn cursor_log(path: &Path) -> Vec<Row> {
	let changed = std::fs::metadata(path)
		.and_then(|m| m.modified())
		.ok()
		.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
		.map_or(0, |d| d.as_secs() as i64);
	let project = path
		.ancestors()
		.find(|a| a.parent().and_then(Path::file_name).is_some_and(|n| n == "projects"));
	let role = if path.components().any(|c| c.as_os_str() == "subagents") {
		"subagent"
	} else {
		""
	};
	let mut sums = Sums {
		project: project.map(|p| undash(&folder(p, 0))).unwrap_or_default(),
		session: cursor_session(path),
		..Default::default()
	};
	let mut ts = changed;
	for line in lines(path) {
		let mut row = Row::default();
		if line.starts_with("{\"role\":\"user\"") {
			ts = cursor_time(&line).unwrap_or(ts);
			row.prompts = u64::from(role.is_empty());
		} else if line.starts_with("{\"role\":\"assistant\"")
			&& let Ok(entry) = serde_json::from_str::<Value>(&line)
		{
			row.written = written(&entry["message"]["content"]);
		} else {
			continue;
		}
		sums.add_as(role, ts, "", row);
	}
	sums.rows()
}

/// Typed prompts from a history file, which outlives the logs of the sessions it names.
fn history(path: &Path, ts_key: &str, ms: bool, session_key: &str, project: impl Fn(&Value) -> String) -> Vec<Row> {
	let mut sums = Sums::default();
	for line in lines(path) {
		let Ok(entry) = serde_json::from_str::<Value>(&line) else {
			continue;
		};
		let Some(ts) = entry[ts_key].as_i64() else {
			continue;
		};
		let ts = if ms { ts / 1000 } else { ts };
		sums.project = project(&entry);
		sums.session = entry[session_key].as_str().unwrap_or_default().to_string();
		sums.add(
			ts,
			"",
			Row {
				prompts: 1,
				..Default::default()
			},
		);
	}
	sums.rows()
}

pub(crate) fn claude_history(path: &Path) -> Vec<Row> {
	history(path, "timestamp", true, "sessionId", |e| {
		e["project"].as_str().unwrap_or_default().to_string()
	})
}

pub(crate) fn codex_history(path: &Path) -> Vec<Row> {
	// Codex's history does not say where a prompt was typed; the session's rollout, named by the same id, does.
	let sessions = path.with_file_name("sessions");
	let folders: HashMap<String, String> = files_under(&sessions, |p| p.extension().is_some_and(|e| e == "jsonl"))
		.iter()
		.filter_map(|f| {
			let first = lines(f).next()?;
			let meta: Value = serde_json::from_str(&first).ok()?;
			let payload = &meta["payload"];
			Some((
				payload["id"].as_str()?.to_string(),
				payload["cwd"].as_str()?.to_string(),
			))
		})
		.collect();
	history(path, "ts", false, "session_id", |e| {
		folders
			.get(e["session_id"].as_str().unwrap_or_default())
			.cloned()
			.unwrap_or_default()
	})
}

fn json_file(path: &Path) -> Value {
	std::fs::read(path)
		.ok()
		.and_then(|bytes| serde_json::from_slice(&bytes).ok())
		.unwrap_or_default()
}

/// A Mistral Vibe session folder, found by its `CURRENT` file. Vibe prunes its journals, so the tokens are the
/// session's running total in the generation `CURRENT` names; prompts and replies come from the history chunks,
/// which keep superseded copies, so each entry counts once.
pub(crate) fn vibe_session(current: &Path) -> Vec<Row> {
	let Some(dir) = current.parent() else { return Vec::new() };
	let generation = json_file(current)["generation"]
		.as_str()
		.unwrap_or_default()
		.to_string();
	let state = json_file(&dir.join("generations").join(generation).join("projection-state.json"));
	let meta = json_file(&dir.join("meta.json"));
	let model = meta["config"]["active_model"].as_str().unwrap_or_default();
	let mut sums = Sums {
		project: meta["environment"]["working_directory"]
			.as_str()
			.unwrap_or_default()
			.to_string(),
		session: meta["parent_session_id"]
			.as_str()
			.map_or_else(|| folder(current, 1), String::from),
		..Default::default()
	};
	let role = if meta["parent_session_id"].is_null() {
		""
	} else {
		"subagent"
	};
	let mut seen = HashSet::new();
	let (mut requests, mut bytes, mut last) = (0, 0, rfc3339(meta["start_time"].as_str().unwrap_or("")));
	let chunks = std::fs::read_dir(dir.join("chunks")).into_iter().flatten().flatten();
	for entry in chunks.flat_map(|c| json_file(&c.path()).as_array().cloned().unwrap_or_default()) {
		if entry["source"] == "history" {
			// The model's own messages: one assistant message per model call.
			if entry["message"]["role"] == "assistant" && seen.insert(entry.to_string()) {
				requests += 1;
				bytes += vibe_written(&entry["message"]["content"]);
			}
			continue;
		}
		last = last.max(entry["updatedAt"].as_i64().unwrap_or(0) / 1000);
		if role.is_empty()
			&& entry["type"] == "message"
			&& entry["role"] == "user"
			&& seen.insert(entry["id"].to_string())
		{
			let row = Row {
				prompts: 1,
				..Default::default()
			};
			sums.add(entry["createdAt"].as_i64().unwrap_or(0) / 1000, "", row);
		}
	}
	sums.add_as(
		role,
		rfc3339(meta["start_time"].as_str().unwrap_or("")),
		"",
		Row::default(),
	);
	// shortcut: the whole session's tokens land on its last hour, and whether a parent's total includes its
	// subagents is unverified (no subagent sessions yet); split per call if Vibe ever keeps per-call usage.
	let usage = &state["snapshot"]["session"]["tokenUsage"];
	let n = |k: &str| usage[k].as_u64().unwrap_or(0);
	let row = Row {
		requests,
		// Vibe's input already includes the cached part.
		input: n("inputTokens"),
		cached: n("cachedInputTokens"),
		output: n("outputTokens"),
		written: bytes,
		..Default::default()
	};
	if row.requests + row.input + row.output > 0 {
		sums.add_as(role, last, model, row);
	}
	sums.rows()
}

/// Bytes Vibe's model wrote in one message: text, reasoning and tool-call arguments.
fn vibe_written(content: &Value) -> u64 {
	content
		.as_array()
		.into_iter()
		.flatten()
		.map(|part| match part["type"].as_str() {
			Some("text") => part["text"].as_str().map_or(0, str::len) as u64,
			Some("reasoning") => written(&part["content"]),
			Some("tool_call") => part["arguments"]["raw"]
				.as_str()
				.map_or_else(|| part["arguments"].to_string().len(), str::len) as u64,
			_ => 0,
		})
		.sum()
}

/// Rows of a query, through the sqlite3 program.
fn sqlite(db: &Path, query: &str) -> Vec<Value> {
	Command::new("sqlite3")
		.arg("-readonly")
		.arg("-json")
		.arg(db)
		.arg(query)
		.stdin(Stdio::null())
		.stderr(Stdio::null())
		.output()
		.ok()
		.and_then(|out| serde_json::from_slice(&out.stdout).ok())
		.unwrap_or_default()
}

/// Copilot CLI keeps everything in SQLite.
pub(crate) fn copilot(db: &Path) -> Vec<Row> {
	let query = "select 'r' k, strftime('%s', e.created_at) ts, model m, input_tokens i, cache_read_tokens c, \
	             cache_write_tokens cw, reasoning_tokens t, agent_id is not null a, \
	             output_tokens o, 0 p, 0 w, s.cwd d, e.session_id s \
	             from assistant_usage_events e left join sessions s on s.id = e.session_id \
	             union all select 't', strftime('%s', timestamp), '', 0, 0, 0, 0, 0, 0, user_message <> '', \
	             length(cast(coalesce(assistant_response, '') as blob)), s.cwd, t.session_id \
	             from turns t left join sessions s on s.id = t.session_id \
	             union all select 's', strftime('%s', created_at), '', 0, 0, 0, 0, 0, 0, 0, 0, cwd, id from sessions";
	let mut sums = Sums::default();
	for e in &sqlite(db, query) {
		let ts = e["ts"].as_str().and_then(|t| t.parse().ok()).unwrap_or(0);
		let n = |k: &str| e[k].as_u64().unwrap_or(0);
		let text = |k: &str| e[k].as_str().unwrap_or_default();
		sums.project = text("d").to_string();
		sums.session = text("s").to_string();
		let row = Row {
			requests: u64::from(e["k"] == "r"),
			prompts: n("p"),
			input: n("i"),
			cached: n("c"),
			cache_write: n("cw"),
			output: n("o"),
			thinking: n("t"),
			written: n("w"),
			..Default::default()
		};
		let role = if n("a") == 1 { "subagent" } else { "" };
		sums.add_as(role, ts, text("m"), row);
	}
	sums.rows()
}

/// A chat database that stores replies in `chat_messages`, with UTC timestamps and token counts in metadata.
pub(crate) fn chat_db(db: &Path) -> Vec<Row> {
	let query = "select role k, strftime('%s', timestamp) ts, session_id s, metadata md, \
	             length(cast(content as blob)) w from chat_messages where role in ('user', 'assistant') \
	             order by timestamp";
	let mut sums = Sums::default();
	for e in &sqlite(db, query) {
		let ts = e["ts"].as_str().and_then(|t| t.parse().ok()).unwrap_or(0);
		sums.session = e["s"].as_str().unwrap_or_default().to_string();
		if e["k"] == "user" {
			let row = Row {
				prompts: 1,
				..Default::default()
			};
			sums.add(ts, "", row);
			continue;
		}
		let meta: Value = serde_json::from_str(e["md"].as_str().unwrap_or("")).unwrap_or_default();
		let n = |k: &str| meta[k].as_u64().unwrap_or(0);
		let row = Row {
			requests: 1,
			input: n("input_tokens"),
			output: n("output_tokens"),
			written: e["w"].as_u64().unwrap_or(0),
			..Default::default()
		};
		sums.add(ts, meta["model"].as_str().unwrap_or(""), row);
	}
	sums.rows()
}

/// The Studio's own replies as rows, so one table covers every model in use.
pub fn studio_rows(records: &[stats::Record]) -> Vec<Row> {
	records
		.iter()
		.filter(|r| r.kind != "apply")
		.map(|r| Row {
			host: r.host.clone(),
			agent: "Local AI Studio".into(),
			day: day_hour(r.ts).0,
			hour: day_hour(r.ts).1,
			model: r.model.clone(),
			prompts: u64::from(r.kind != "agent"),
			requests: 1,
			input: r.prompt_tokens,
			output: r.output_tokens,
			written: r.reply_bytes + r.thinking_bytes,
			last: r.ts,
			..Default::default()
		})
		.collect()
}

/// Every machine's rows and the Studio's with their list prices, for screens that sum across all of them.
pub fn all_rows(summaries: &[Summary], records: &[stats::Record]) -> Vec<Row> {
	let mut rows: Vec<Row> = summaries.iter().flat_map(|s| s.rows.iter().cloned()).collect();
	rows.extend(studio_rows(records));
	prices::fill(&mut rows, &config::load().prices);
	rows
}

/// One machine's sums and where they came from.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default)]
pub struct Summary {
	pub host: String,
	/// The machine that fetched these logs from `host` over SSH; empty when `host` read its own.
	pub pulled_by: String,
	/// When the logs were read, unix seconds.
	pub scanned: i64,
	/// `READERS` of the program that read them; 0 for a 1.0.
	pub readers: u32,
	pub sources: Vec<Source>,
	pub rows: Vec<Row>,
}

/// A place an agent's usage was read from, as a path on that machine.
#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
#[serde(default)]
pub struct Source {
	pub agent: String,
	pub place: String,
	/// Log files read there; 0 for a single history file or database.
	pub files: u64,
}

/// Bump when a reader counts something new: logs that still exist are read again, deleted ones keep their rows.
const READERS: u32 = 3;
/// The first version whose rows know their session, cache writes, thinking and advisors.
const DETAILED: u32 = 3;

#[derive(Serialize, Deserialize, Default)]
struct Cached {
	agent: String,
	size: u64,
	modified: i64,
	#[serde(default)]
	version: u32,
	rows: Vec<Row>,
}

pub(crate) fn state() -> PathBuf {
	config("XDG_STATE_HOME", ".local/state").join("local-ai-studio")
}

fn dir() -> PathBuf {
	stats::dir().join("agents")
}

/// Held while a file is read, changed and written back: threads and both programs do that to the same files. It ends
/// with the value, or with the program.
pub(crate) fn lock(path: &Path) -> Option<File> {
	let _ = std::fs::create_dir_all(path.parent()?);
	let file = File::create(path.with_extension("lock")).ok()?;
	file.lock().ok().map(|()| file)
}

pub(crate) fn write_atomic(path: &Path, value: &impl Serialize) {
	let Some(parent) = path.parent() else { return };
	let _ = std::fs::create_dir_all(parent);
	let temp = parent.join(format!(
		".{}.{}",
		std::process::id(),
		path.file_name().unwrap_or_default().display()
	));
	let save = |bytes: Vec<u8>| {
		let mut file = File::create(&temp)?;
		file.write_all(&bytes)?;
		file.sync_all()
	};
	if serde_json::to_vec(value).is_ok_and(|bytes| save(bytes).is_ok()) {
		let _ = std::fs::rename(&temp, path);
	} else {
		let _ = std::fs::remove_file(&temp);
	}
}

/// The rows read before, by log path. They are the only record of logs the apps have deleted, so a cache that cannot
/// be read is kept under another name instead of being replaced; `None` when even that fails.
fn read_cache(path: &Path) -> Option<HashMap<String, Cached>> {
	let bytes = match std::fs::read(path) {
		Ok(bytes) => bytes,
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(HashMap::new()),
		Err(_) => return None,
	};
	serde_json::from_slice(&bytes).ok().or_else(|| {
		let aside = path.with_extension(format!("unreadable-{}.json", now()));
		std::fs::rename(path, aside).ok().map(|()| HashMap::new())
	})
}

/// The session a log belongs to, from its path: rows read before 1.1 do not say.
fn session_of(agent: &str, path: &Path) -> String {
	match agent {
		"Claude Code" => claude_session(path),
		"Cursor" => cursor_session(path),
		"Antigravity" => folder(path, 3),
		"Vibe" => folder(path, 1),
		// rollout-DATE-ID.jsonl, where the id is 36 characters long.
		_ => {
			let stem = path.file_stem().unwrap_or_default().to_string_lossy();
			let id = stem.len().checked_sub(36).and_then(|at| stem.get(at..));
			id.unwrap_or(&stem).to_string()
		}
	}
}

/// Sums what every log and history holds, each thing once.
fn combine(cache: &HashMap<String, Cached>, whole: &[(String, Vec<Row>)]) -> Vec<Row> {
	// A resumed or forked Claude session copies the logs of its subagents, so of those with one name the fullest counts.
	let copied = |path: &str| {
		let name = path.rsplit('/').next().filter(|n| n.starts_with("agent-"));
		name.filter(|_| path.contains("/subagents/")).map(String::from)
	};
	let mut fullest: HashMap<String, (u64, &str)> = HashMap::new();
	for (path, log) in cache {
		if let Some(name) = copied(path) {
			let this = (log.rows.iter().map(|r| r.output).sum(), path.as_str());
			let best = fullest.entry(name).or_insert(this);
			*best = this.max(*best);
		}
	}
	let mut rows: Vec<Row> = Vec::new();
	for (agent, read) in whole {
		rows.extend(read.iter().map(|r| Row {
			agent: agent.clone(),
			..r.clone()
		}));
	}
	// A history knows every typed prompt of its sessions, also those cleared from a log.
	let told: HashSet<(String, String)> = rows
		.iter()
		.filter(|r| r.prompts > 0 && !r.session.is_empty())
		.map(|r| (r.agent.clone(), r.session.clone()))
		.collect();
	for (path, log) in cache {
		if copied(path).is_some_and(|name| fullest[&name].1 != path) {
			continue;
		}
		for row in &log.rows {
			let mut row = Row {
				agent: log.agent.clone(),
				..row.clone()
			};
			if log.version < DETAILED {
				row.session = session_of(&log.agent, Path::new(path));
				row.sessions = 0;
				row.coarse = row.requests;
				if path.contains("/subagents/") {
					row.role = "subagent".into();
				}
			}
			if told.contains(&(row.agent.clone(), row.session.clone())) {
				row.prompts = 0;
			}
			rows.push(row);
		}
	}
	let key = |r: &Row| {
		(
			r.agent.clone(),
			r.day.clone(),
			r.hour,
			r.project.clone(),
			r.session.clone(),
			r.model.clone(),
			r.role.clone(),
		)
	};
	let mut sums: BTreeMap<_, Row> = BTreeMap::new();
	for row in rows {
		match sums.entry(key(&row)) {
			Entry::Vacant(new) => _ = new.insert(row),
			Entry::Occupied(mut same) => same.get_mut().add(&row),
		}
	}
	sums.into_values().collect()
}

/// Reads every app in [`clis::ALL`] under one home directory: this machine's own (whose apps may move their folders
/// through environment variables), or a copy pulled from another machine. Only log files that changed since `cache`
/// are read.
fn read_home(home: &Path, local: bool, cache_path: &Path) -> (Vec<Row>, Vec<Source>) {
	let shown = |path: &Path| match path.strip_prefix(home) {
		Ok(rest) => format!("~/{}", rest.display()),
		Err(_) => path.display().to_string(),
	};
	let _alone = lock(cache_path);
	// The file has a new name since 1.1: a 1.0 still running would drop what it does not know from the old one.
	let name = cache_path.file_name().unwrap_or_default().to_string_lossy();
	let old = cache_path.with_file_name(name.replace("log-sums", "agent-logs"));
	let known = read_cache(if cache_path.exists() { cache_path } else { &old });
	let writable = known.is_some();
	let mut cache = known.unwrap_or_default();
	let mut sources = Vec::new();
	let mut small: Vec<(String, Vec<Row>)> = Vec::new();
	for cli in clis::ALL {
		if cli.logs.is_empty() {
			continue;
		}
		let default_base = if local && !cli.home_var.is_empty() {
			config(cli.home_var, cli.home)
		} else {
			home.join(cli.home)
		};
		let mut bases: Vec<(String, PathBuf)> = vec![("default".into(), default_base)];
		for (acct, dir) in clis::account_dirs(cli, home, local).into_iter().skip(1) {
			let log_base = if cli.id == "agy" {
				dir.join("antigravity-cli")
			} else {
				dir
			};
			bases.push((acct, log_base));
		}
		for (acct, base) in bases {
			let is_extra = acct != "default";
			let at = |path: &str| match path.strip_prefix("~/") {
				Some(rest) if is_extra && cli.id == "cursor" => {
					base.join(rest.strip_prefix(".grok/").unwrap_or(rest))
				}
				Some(rest) if !is_extra => home.join(rest),
				Some(_) => PathBuf::new(),
				None => base.join(path),
			};
			for log in cli.logs {
				match *log {
					Log::Files(dir, keep, read) => {
						let folder = at(dir);
						if folder.as_os_str().is_empty() {
							continue;
						}
						let files = files_under(&folder, keep);
						if !files.is_empty() {
							sources.push(Source {
								agent: cli.name.into(),
								place: shown(&folder),
								files: files.len() as u64,
							});
						}
						for path in files {
							let Ok(meta) = std::fs::metadata(&path) else { continue };
							let modified = meta
								.modified()
								.ok()
								.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
								.map_or(0, |d| d.as_nanos() as i64);
							let key = path.display().to_string();
							if cache
								.get(&key)
								.is_some_and(|c| c.size == meta.len() && c.modified == modified && c.version == READERS)
							{
								continue;
							}
							let cached = Cached {
								agent: cli.name.into(),
								size: meta.len(),
								modified,
								version: READERS,
								rows: read(&path),
							};
							cache.insert(key, cached);
						}
					}
					Log::Whole(file, read) => {
						let path = at(file);
						if !path.as_os_str().is_empty() && path.is_file() {
							sources.push(Source {
								agent: cli.name.into(),
								place: shown(&path),
								files: 0,
							});
							small.push((cli.name.to_string(), read(&path)));
						}
					}
				}
			}
		}
	}
	if local {
		for extra in config::load().extra_usage {
			if extra.name.trim().is_empty() || extra.db.trim().is_empty() {
				continue;
			}
			let path = config::expand_tilde(&extra.db);
			if path.is_file() {
				sources.push(Source {
					agent: extra.name.clone(),
					place: shown(&path),
					files: 0,
				});
				small.push((extra.name, chat_db(&path)));
			}
		}
	}
	if writable {
		write_atomic(cache_path, &cache);
	}
	// Logs an agent has since deleted keep counting: Claude Code prunes transcripts after a month.
	(combine(&cache, &small), sources)
}

/// Every machine's latest summary. Each machine writes only its own file, and a machine fetched by two others
/// appears in both files, so the newest read of each wins.
pub fn load() -> Vec<Summary> {
	load_from(&dir())
}

pub fn load_from(dir: &Path) -> Vec<Summary> {
	let mut newest: HashMap<String, Summary> = HashMap::new();
	let all = std::fs::read_dir(dir)
		.into_iter()
		.flatten()
		.flatten()
		.filter(|e| e.path().extension().is_some_and(|x| x == "json"))
		.filter_map(|e| std::fs::read(e.path()).ok())
		.flat_map(|bytes| serde_json::from_slice::<Vec<Summary>>(&bytes).unwrap_or_default())
		.filter(|s| !s.host.is_empty() && s.scanned > 0);
	for mut summary in all {
		if summary.readers < DETAILED {
			summary.rows.iter_mut().for_each(|r| r.coarse = r.requests);
		}
		if newest
			.get(&summary.host)
			.is_none_or(|known| known.scanned < summary.scanned)
		{
			newest.insert(summary.host.clone(), summary);
		}
	}
	let mut summaries: Vec<Summary> = newest.into_values().collect();
	summaries.sort_by(|a, b| a.host.cmp(&b.host));
	summaries
}

/// Puts new summaries into this machine's file and returns every machine's.
fn publish(host: &str, mut mine: Vec<Summary>) -> Vec<Summary> {
	let _alone = lock(&state().join("published"));
	// Its own and those it fetched before stay, also while a machine is out of reach.
	for known in load() {
		let kept = known.host == host || !known.pulled_by.is_empty();
		if kept && !mine.iter().any(|m| m.host == known.host) {
			mine.push(known);
		}
	}
	write_atomic(&dir().join(format!("{host}.json")), &mine);
	load()
}

fn now() -> i64 {
	Timestamp::now().as_second()
}

/// Reads this machine's agent logs, publishes its sums, and returns every machine's.
pub fn scan(host: &str) -> Vec<Summary> {
	let (mut rows, sources) = read_home(&home(), true, &state().join("log-sums.json"));
	rows.iter_mut().for_each(|r| r.host = host.to_string());
	publish(
		host,
		vec![Summary {
			host: host.to_string(),
			pulled_by: String::new(),
			scanned: now(),
			readers: READERS,
			sources,
			rows,
		}],
	)
}

/// Asked on a configured remote machine: if it has `ai-hub`, it scans its own logs and prints JSON;
/// otherwise it prints its hostname so rsync can pull its agent log folders.
const PROBE: &str = r#"h="$HOME/.local/bin/ai-hub"; [ -x "$h" ] && exec "$h" --scan; uname -n"#;

/// Passes a remote-shell command prefix via `LAS_R_*` env vars so arbitrary arguments (spaces, quotes) stay intact.
const RSYNC_SHIM: &str = r#"sh -c 'shift; i=$LAS_R_N; while [ "$i" -gt 0 ]; do i=$((i-1)); eval "set -- \"\$LAS_R_$i\" \"\$@\""; done; exec "$@"' _"#;

fn run_remote(prefix: &[String], command: &str) -> Option<String> {
	let (program, rest) = prefix.split_first()?;
	let out = Command::new(program)
		.args(rest)
		.arg(command)
		.stdin(Stdio::null())
		.stderr(Stdio::null())
		.output()
		.ok()?;
	out.status
		.success()
		.then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// One configured remote machine's summary: its own scan when it has `ai-hub`, else its logs copied via rsync.
fn fetch(host: &str, remote: &RemoteMachine) -> Option<Summary> {
	let prefix = remote.exec_prefix()?;
	let answer = run_remote(&prefix, PROBE)?;
	if answer.starts_with('[') {
		let mut summary = serde_json::from_str::<Vec<Summary>>(&answer).ok()?.into_iter().next()?;
		summary.pulled_by = host.to_string();
		return Some(summary);
	}
	let real = answer.lines().next().unwrap_or("").trim();
	let machine = if real.is_empty() || real == "localhost" {
		remote.name.clone()
	} else {
		real.to_string()
	};
	let root = remote.root.as_deref().unwrap_or("").trim();
	let root = if root.is_empty() || root.ends_with('/') {
		root.to_string()
	} else {
		format!("{root}/")
	};
	let copy = state().join("remote").join(&machine);
	std::fs::create_dir_all(&copy).ok()?;
	// Every log path in the table, relative to the remote home (`/./` keeps the rest of the path under --relative).
	let mut sources = Vec::new();
	for cli in clis::ALL {
		for log in cli.logs {
			let (Log::Files(path, ..) | Log::Whole(path, _)) = *log;
			let at = match path.strip_prefix("~/") {
				Some(rest) => rest.to_string(),
				None => format!("{}/{path}", cli.home),
			};
			let at = if root.is_empty() { at } else { format!("{root}./{at}") };
			if at.ends_with(".db") {
				sources.push(format!("{}:{at}-wal", remote.name));
			}
			sources.push(format!("{}:{at}", remote.name));
		}
	}
	let mut cmd = Command::new("rsync");
	cmd.args(["-rtmLR", "-e", RSYNC_SHIM])
		.env("LAS_R_N", prefix.len().to_string());
	for (i, arg) in prefix.iter().enumerate() {
		cmd.env(format!("LAS_R_{i}"), arg);
	}
	let status = cmd
		.args([
			"--include=*/",
			"--include=*.jsonl",
			"--include=*.json",
			"--include=*.db",
			"--include=*.db-wal",
		])
		.args(["--include=CURRENT", "--exclude=*"])
		.args(&sources)
		.arg(&copy)
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.status()
		.ok()?;
	// 23 and 24: some sources were missing or vanished, as an agent that is not installed there leaves them.
	if !matches!(status.code(), Some(0 | 23 | 24)) {
		return None;
	}
	let (mut rows, sources) = read_home(&copy, false, &state().join(format!("log-sums-{machine}.json")));
	rows.iter_mut().for_each(|r| r.host = machine.clone());
	Some(Summary {
		host: machine,
		pulled_by: host.to_string(),
		scanned: now(),
		readers: READERS,
		sources,
		rows,
	})
}

/// Fetches every configured remote machine whose newest summary is over five minutes old;
/// returns `None` when no remotes are configured or nothing new was fetched.
pub fn pull(host: &str) -> Option<Vec<Summary>> {
	let remotes = config::load().remotes;
	if remotes.is_empty() {
		return None;
	}
	let known = load();
	let lower_host = host.to_lowercase();
	let mut fetched: Vec<Summary> = std::thread::scope(|scope| {
		let jobs: Vec<_> = remotes
			.into_iter()
			.filter(|r| !r.name.is_empty() && r.name.to_lowercase() != lower_host)
			.filter(|r| {
				!known
					.iter()
					.any(|s| s.host.eq_ignore_ascii_case(&r.name) && now() - s.scanned < 300)
			})
			.map(|remote| scope.spawn(move || fetch(host, &remote)))
			.collect();
		jobs.into_iter().filter_map(|j| j.join().ok().flatten()).collect()
	});
	fetched.retain(|s| s.host != host);
	(!fetched.is_empty()).then(|| publish(host, fetched))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn file(name: &str, text: &str) -> PathBuf {
		let dir = std::env::temp_dir().join(format!("las-agentstats-{}", std::process::id()));
		let path = dir.join(name);
		std::fs::create_dir_all(path.parent().unwrap()).unwrap();
		std::fs::write(&path, text).unwrap();
		path
	}

	fn sessions(rows: &[Row]) -> u64 {
		let mut sum = Sum::default();
		rows.iter().for_each(|r| sum.add(r));
		sum.sessions()
	}

	fn total(rows: &[Row]) -> Row {
		let mut sum = Row::default();
		rows.iter().for_each(|r| sum.add(r));
		Row { last: 0, ..sum }
	}

	#[test]
	fn cursor_reads_times_and_exact_tokens() {
		let at = |text: &str| cursor_time(&format!("x<timestamp>{text}</timestamp>y"));
		let utc = rfc3339("2026-12-20T02:47:00Z");
		assert_eq!(at("Sunday, Dec 20, 2026, 3:47 AM (UTC+1)"), Some(utc));
		assert_eq!(at("Sunday, Dec 20, 2026, 8:17 AM (UTC+5:30)"), Some(utc));
		assert_eq!(at("Saturday, Dec 19, 2026, 9:47 PM (UTC-5)"), Some(utc));
		assert_eq!(at("yesterday"), None);

		let dir = std::env::temp_dir().join(format!("las-cursor-{}/chat-1", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		std::fs::write(dir.join("meta.json"), r#"{"workspacePaths":["/work/a"]}"#).unwrap();
		let usage = dir.join("usage.json");
		std::fs::write(
			&usage,
			r#"{"session":{"inputTokens":9},"turns":[{"endedAt":"2026-12-20T02:47:00Z","modelUsage":{"grok-4.7":{"inputTokens":9,"cachedReadTokens":7,"outputTokens":4,"reasoningTokens":3,"modelCalls":2}}}]}"#,
		)
		.unwrap();
		let rows = cursor_usage(&usage);
		let _ = std::fs::remove_dir_all(dir.parent().unwrap());
		assert_eq!(
			(
				rows[0].session.as_str(),
				rows[0].project.as_str(),
				rows[0].model.as_str()
			),
			("chat-1", "/work/a", "grok-4.7")
		);
		let r = &rows[0];
		assert_eq!((r.requests, r.input, r.cached, r.output, r.thinking), (2, 9, 7, 4, 3));
	}

	#[test]
	fn claude_counts_what_an_advisor_used_under_its_own_model() {
		let text = r#"{"type":"user","timestamp":"2026-10-30T10:00:00Z","origin":{"kind":"human"},"message":{"content":"hi"}}
{"type":"user","timestamp":"2026-10-30T10:00:00Z","origin":{"kind":"task-notification"},"message":{"content":"done"}}
{"type":"user","timestamp":"2026-10-30T10:00:00Z","message":{"content":[{"type":"tool_result","content":"x"}]}}
{"type":"user","timestamp":"2026-10-30T10:00:00Z","isMeta":true,"message":{"content":"note"}}
{"type":"assistant","timestamp":"2026-10-30T10:00:00Z","message":{"id":"a","model":"small","content":[],"usage":{"input_tokens":2,"cache_creation_input_tokens":30,"cache_read_input_tokens":100,"output_tokens":5,"cache_creation":{"ephemeral_5m_input_tokens":10,"ephemeral_1h_input_tokens":20},"output_tokens_details":{"thinking_tokens":3},"server_tool_use":{"web_search_requests":1},"iterations":[{"type":"message","model":"small","input_tokens":2,"output_tokens":5},{"type":"advisor_message","model":"big","input_tokens":70,"output_tokens":900}]}}}
{"type":"assistant","timestamp":"2026-10-30T10:00:00Z","message":{"id":"b","model":"small","content":[],"usage":{"input_tokens":1,"output_tokens":1,"iterations":null,"server_tool_use":null,"output_tokens_details":null}}}"#;
		let rows = claude_log(&file("advisor.jsonl", text));
		let of = |model: &str| rows.iter().find(|r| r.model == model).unwrap();
		let (small, big) = (of("small"), of("big"));
		assert_eq!((small.requests, small.input, small.output), (2, 133, 6));
		assert_eq!((small.cache_write, small.cache_write_1h), (30, 20));
		assert_eq!((small.thinking, small.searches), (3, 1));
		assert_eq!((big.requests, big.input, big.output), (1, 70, 900));
		assert_eq!((small.role.as_str(), big.role.as_str()), ("", "advisor"));
		assert!(rows.iter().all(|r| r.session == "advisor"));
		assert_eq!(total(&rows).prompts, 1);
	}

	#[test]
	fn each_session_prompt_and_copied_log_counts_once() {
		let row = |session: &str, prompts, output| Row {
			day: "2026-10-30".into(),
			session: session.into(),
			prompts,
			requests: 1,
			output,
			..Default::default()
		};
		let log = |version, row: Row| Cached {
			agent: "Claude Code".into(),
			version,
			rows: vec![row],
			..Default::default()
		};
		let cache = HashMap::from([
			("/p/s1.jsonl".to_string(), log(3, row("s1", 9, 10))),
			("/p/s2.jsonl".to_string(), log(3, row("s2", 4, 10))),
			// The copy a resumed session made of its subagent's log, cut short.
			("/p/s1/subagents/agent-x.jsonl".to_string(), log(3, row("s1", 0, 100))),
			("/p/s2/subagents/agent-x.jsonl".to_string(), log(3, row("s2", 0, 4))),
			// Read by an earlier version and deleted since.
			("/p/s0/subagents/agent-y.jsonl".to_string(), log(1, row("", 0, 1000))),
		]);
		let rows = combine(&cache, &[("Claude Code".into(), vec![row("s1", 5, 0)])]);
		let sum = total(&rows);
		assert_eq!((sum.output, sum.prompts, sum.coarse), (1120, 5 + 4, 1));
		assert_eq!(sessions(&rows), 3);
		let old = rows.iter().find(|r| r.coarse > 0).unwrap();
		assert_eq!((old.session.as_str(), old.role.as_str()), ("s0", "subagent"));
	}

	#[test]
	fn the_cache_is_never_replaced_unread() {
		let dir = std::env::temp_dir().join(format!("las-cache-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		std::fs::create_dir_all(&dir).unwrap();
		// As the first release wrote it, under the name it used: no version, and none of the later fields.
		let (path, first) = (dir.join("log-sums.json"), dir.join("agent-logs.json"));
		let old = r#"{"/gone.jsonl":{"agent":"Claude Code","size":1,"modified":2,"rows":[{"agent":"","day":"2026-10-01","hour":3,"project":"/w","model":"m","sessions":0,"prompts":0,"requests":7,"input":5,"cached":1,"output":2,"written":3,"last":9}]}}"#;
		std::fs::write(&first, old).unwrap();
		assert_eq!(read_home(&dir, false, &path).0[0].requests, 7);
		assert_eq!(std::fs::read_to_string(&first).unwrap(), old);
		std::fs::remove_file(&first).unwrap();
		assert_eq!(read_home(&dir, false, &path).0[0].requests, 7);

		std::fs::write(&path, &old[..40]).unwrap();
		assert!(read_home(&dir, false, &path).0.is_empty());
		let mut kept = std::fs::read_dir(&dir).unwrap().flatten();
		let kept = kept.find(|e| e.file_name().to_string_lossy().contains("unreadable"));
		assert_eq!(std::fs::read_to_string(kept.unwrap().path()).unwrap(), &old[..40]);
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[test]
	fn claude_counts_each_message_once() {
		let line = |id: &str, model: &str| {
			format!(
				r#"{{"type":"assistant","timestamp":"2026-10-30T10:00:00Z","message":{{"id":"{id}","model":"{model}","content":[{{"type":"text","text":"hey"}}],"usage":{{"input_tokens":2,"cache_creation_input_tokens":10,"cache_read_input_tokens":100,"output_tokens":5}}}}}}"#
			)
		};
		let block = r#"{"type":"assistant","timestamp":"2026-10-30T10:00:00Z","message":{"id":"a","model":"claude-opus-5-5","content":[{"type":"tool_use","input":{"a":1}}],"usage":{"input_tokens":2,"cache_creation_input_tokens":10,"cache_read_input_tokens":100,"output_tokens":5}}}"#;
		let text = [
			line("a", "claude-opus-5-5"),
			block.to_string(),
			line("b", "claude-opus-5-5"),
			line("c", "<synthetic>"),
		]
		.join("\n");
		let rows = claude_log(&file("claude.jsonl", &text));
		assert_eq!(rows.len(), 1);
		assert_eq!(rows[0].model, "claude-opus-5-5");
		assert_eq!(
			total(&rows),
			Row {
				requests: 2,
				input: 224,
				cached: 200,
				cache_write: 20,
				output: 10,
				// "hey" on lines a and b, and the second block of a: {"a":1}.
				written: 3 + 7 + 3,
				..Default::default()
			}
		);
	}

	#[test]
	fn codex_takes_growth_of_running_totals() {
		let count = |i: u64, c: u64, o: u64| {
			format!(
				r#"{{"timestamp":"2026-10-30T10:00:00Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":{i},"cached_input_tokens":{c},"output_tokens":{o}}}}}}}}}"#
			)
		};
		let text = [
			r#"{"type":"turn_context","payload":{"model":"gpt-6-luna"}}"#.to_string(),
			count(100, 10, 5),
			count(100, 10, 5),
			count(250, 90, 20),
			count(40, 0, 2),
			r#"{"timestamp":"2026-10-30T10:00:00Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}}"#.into(),
			r#"{"timestamp":"2026-10-30T10:00:00Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"ignored"}]}}"#.into(),
			r#"{"timestamp":"2026-10-30T10:00:00Z","type":"response_item","payload":{"type":"custom_tool_call","input":"*** patch"}}"#.into(),
		]
		.join("\n");
		let rows = codex_log(&file("codex.jsonl", &text));
		let sum = total(&rows);
		assert_eq!(
			(sum.requests, sum.input, sum.cached, sum.output),
			(3, 100 + 150 + 40, 10 + 80, 5 + 15 + 2)
		);
		assert_eq!(sum.written, 4 + 9);
		assert_eq!(rows[0].model, "gpt-6-luna");
	}

	#[test]
	fn history_counts_prompts_and_sessions() {
		let text = r#"{"timestamp":1793327964896,"sessionId":"x"}
{"timestamp":1793327965896,"sessionId":"x"}
not json
{"timestamp":1793327966896,"sessionId":"y"}"#;
		let rows = history(&file("history.jsonl", text), "timestamp", true, "sessionId", |_| {
			String::new()
		});
		assert_eq!((total(&rows).prompts, sessions(&rows)), (3, 2));
	}

	#[test]
	fn newest_read_of_each_machine_wins() {
		let dir = std::env::temp_dir().join(format!("las-agentstats-load-{}", std::process::id()));
		let summary = |host: &str, scanned: i64| Summary {
			host: host.into(),
			scanned,
			rows: vec![Row {
				requests: 4,
				..Default::default()
			}],
			..Default::default()
		};
		std::fs::create_dir_all(dir.join("agents")).unwrap();
		let write = |name: &str, list: &[Summary]| {
			std::fs::write(dir.join("agents").join(name), serde_json::to_vec(list).unwrap()).unwrap()
		};
		write("PC.json", &[summary("PC", 5), summary("Pi", 10)]);
		write("Laptop.json", &[summary("Laptop", 7), summary("Pi", 20)]);
		// The earlier format, a bare list of rows, was never scanned and is skipped.
		std::fs::write(dir.join("agents/old.json"), br#"[{"host":"Old","agent":"Codex"}]"#).unwrap();
		let new = Summary {
			readers: READERS,
			..summary("New", 1)
		};
		write("New.json", &[new]);
		let mut all = load_from(&dir.join("agents"));
		// What a 1.0 published lacks the details; the new program's sums have them.
		let coarse: Vec<u64> = all.iter().map(|s| s.rows[0].coarse).collect();
		assert_eq!(coarse, [4, 0, 4, 4]);
		all.retain(|s| s.host != "New");
		let got: Vec<(String, i64)> = all.into_iter().map(|s| (s.host, s.scanned)).collect();
		assert_eq!(got, [("Laptop".into(), 7), ("PC".into(), 5), ("Pi".into(), 20)]);
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[test]
	fn rsync_shim_preserves_prefix_arguments_with_spaces() {
		let out = Command::new("sh")
			.args([
				"-c",
				r#"shift; i=$LAS_R_N; while [ "$i" -gt 0 ]; do i=$((i-1)); eval "set -- \"\$LAS_R_$i\" \"\$@\""; done; exec "$@""#,
				"_",
				"dummy-host",
				"rsync",
				"--server",
			])
			.env("LAS_R_N", "3")
			.env("LAS_R_0", "printf")
			.env("LAS_R_1", "%s|")
			.env("LAS_R_2", "ProxyCommand=tailscale nc %h %p")
			.output()
			.unwrap();
		assert!(out.status.success());
		assert_eq!(
			String::from_utf8_lossy(&out.stdout),
			"ProxyCommand=tailscale nc %h %p|rsync|--server|"
		);
	}

	#[test]
	fn antigravity_adds_cache_reads_to_input() {
		let text = [
			r#"{"type":"USER_INPUT","created_at":"2026-11-26T12:36:30Z"}"#,
			r#"{"type":"PLANNER_RESPONSE","created_at":"2026-11-26T12:36:36Z","model":"gemini-4-neon-high","input_tokens":8108,"cache_read_tokens":8580,"output_tokens":191,"content":"done"}"#,
			r#"{"type":"GENERIC","created_at":"2026-11-26T12:36:37Z"}"#,
			r#"{"type":"USER_INPUT","created_at":"2026-11-26T12:40:00Z"}"#,
		]
		.join("\n");
		let rows = antigravity_log(&file("chat/.system_generated/logs/transcript.jsonl", &text));
		assert_eq!(rows[0].session, "chat");
		let sum = total(&rows);
		assert_eq!(
			(
				sessions(&rows),
				sum.prompts,
				sum.requests,
				sum.input,
				sum.cached,
				sum.output,
				sum.written
			),
			(1, 2, 1, 16688, 8580, 191, 4)
		);
	}

	#[test]
	fn vibe_counts_each_entry_once_and_takes_the_running_total() {
		let dir = std::env::temp_dir().join(format!("las-vibe-{}", std::process::id()));
		let generation = dir.join("generations/0000000000000009");
		std::fs::create_dir_all(&generation).unwrap();
		std::fs::create_dir_all(dir.join("chunks")).unwrap();
		std::fs::write(dir.join("CURRENT"), r#"{"generation":"0000000000000009"}"#).unwrap();
		std::fs::write(
			dir.join("meta.json"),
			r#"{"start_time":"2026-11-23T21:32:00+00:00","parent_session_id":null,"config":{"active_model":"mistral-large-4-0"}}"#,
		)
		.unwrap();
		std::fs::write(
			generation.join("projection-state.json"),
			r#"{"snapshot":{"session":{"tokenUsage":{"inputTokens":1000,"cachedInputTokens":600,"outputTokens":50}}}}"#,
		)
		.unwrap();
		let prompt =
			r#"{"type":"message","role":"user","id":"u1","createdAt":1795476150523,"updatedAt":1795476150523}"#;
		let reply = r#"{"source":"history","turn_index":0,"message":{"role":"assistant","content":[{"type":"text","text":"hey"},{"type":"reasoning","content":[{"type":"text","text":"hmm"}]},{"type":"tool_call","arguments":{"raw":"{}"}}]}}"#;
		// The same entries in two chunk files, as Vibe leaves superseded chunks behind.
		std::fs::write(dir.join("chunks/a.json"), format!("[{prompt},{reply}]")).unwrap();
		std::fs::write(dir.join("chunks/b.json"), format!("[{prompt},{reply}]")).unwrap();
		let rows = vibe_session(&dir.join("CURRENT"));
		let sum = total(&rows);
		assert_eq!(
			(
				sessions(&rows),
				sum.prompts,
				sum.requests,
				sum.input,
				sum.cached,
				sum.output,
				sum.written
			),
			(1, 1, 1, 1000, 600, 50, 3 + 3 + 2)
		);
		assert!(rows.iter().any(|r| r.model == "mistral-large-4-0"));
	}

	#[test]
	fn dashed_folders_turn_back_into_paths() {
		let root = std::env::temp_dir().join(format!("las-undash-{}", std::process::id()));
		std::fs::create_dir_all(root.join(".cache/rm-wt")).unwrap();
		std::fs::create_dir_all(root.join("my-app")).unwrap();
		std::fs::create_dir_all(root.join("site.com/c++")).unwrap();
		let dashed = |p: &str| format!("{}{p}", root.display()).replace(['/', '.', '+'], "-");
		assert_eq!(
			undash(&dashed("/.cache/rm-wt")),
			format!("{}/.cache/rm-wt", root.display())
		);
		assert_eq!(undash(&dashed("/my-app")), format!("{}/my-app", root.display()));
		assert_eq!(
			undash(&dashed("/site.com/c++")),
			format!("{}/site.com/c++", root.display())
		);
		// A folder that is not here keeps its dashes.
		assert_eq!(undash(&dashed("/gone/x-y")), format!("{}/gone-x-y", root.display()));
	}

	#[test]
	fn rows_keep_their_hour_and_project() {
		let text = r#"{"type":"system","cwd":"/work/a","message":{"content":"hi"}}
{"type":"assistant","cwd":"/work/a/sub","timestamp":"2026-10-30T10:00:00Z","message":{"id":"a","model":"m","content":[],"usage":{"input_tokens":1,"output_tokens":1}}}
{"type":"assistant","timestamp":"2026-10-30T13:00:00Z","message":{"id":"b","model":"m","content":[],"usage":{"input_tokens":1,"output_tokens":1}}}"#;
		let rows = claude_log(&file("hours.jsonl", text));
		assert_eq!(rows.len(), 2);
		assert!(rows.iter().all(|r| r.project == "/work/a"));
		let mut hours: Vec<u8> = rows.iter().map(|r| r.hour).collect();
		hours.sort();
		assert_eq!(hours[1] - hours[0], 3);
	}

	#[test]
	fn cursor_counts_user_turns() {
		let text = "{\"role\":\"user\",\"message\":{}}\n{\"role\":\"assistant\"}\n{\"role\":\"user\"}";
		let rows = cursor_log(&file("cursor.jsonl", text));
		let sum = total(&rows);
		assert_eq!((sessions(&rows), sum.prompts, sum.requests), (1, 2, 0));
	}

	#[test]
	fn chat_db_counts_sessions_prompts_and_tokens() {
		let path = std::env::temp_dir().join(format!("las-chat-db-{}.db", std::process::id()));
		let _ = std::fs::remove_file(&path);
		let sql = "create table chat_messages(role text, timestamp text, session_id text, metadata text, content text);
			insert into chat_messages values
			('user','2026-10-30 10:00:00','s1','','hi'),
			('assistant','2026-10-30 10:00:01','s1','{\"model\":\"m\",\"input_tokens\":4,\"output_tokens\":2}','ok'),
			('user','2026-10-30 10:01:00','s1','','again'),
			('assistant','2026-10-30 10:01:01','s1','{\"model\":\"m\",\"input_tokens\":3,\"output_tokens\":1}','yes');";
		let status = Command::new("sqlite3").arg(&path).arg(sql).status().unwrap();
		assert!(status.success());
		let rows = chat_db(&path);
		let sum = total(&rows);
		let _ = std::fs::remove_file(&path);
		assert_eq!(
			(sessions(&rows), sum.prompts, sum.requests, sum.input, sum.output),
			(1, 2, 2, 7, 3)
		);
		assert_eq!(sum.written, 2 + 3);
	}
}
