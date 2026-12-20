//! Usage of every AI CLI in use, read from what each keeps on this machine, plus the Studio's own replies,
//! summed per day, hour, model and project.
//! Each machine writes its sums to its own file under the stats directory. Only counts are stored, never prompts or replies.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::UNIX_EPOCH;

use chrono::{DateTime, Local, TimeZone, Timelike};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clis::{self, Log};
use crate::config::{self, RemoteMachine};
use crate::stats;

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
#[serde(default)]
pub struct Row {
	pub host: String,
	pub agent: String,
	/// Local date, YYYY-MM-DD.
	pub day: String,
	/// Local hour of the day, 0-23.
	pub hour: u8,
	/// The folder the app worked in, as a path on its machine; empty when the app does not say.
	pub project: String,
	/// Empty on rows that only count sessions and prompts.
	pub model: String,
	pub sessions: u64,
	pub prompts: u64,
	pub requests: u64,
	/// Every input token, cached ones included.
	pub input: u64,
	pub cached: u64,
	pub output: u64,
	/// Bytes of text the model wrote: replies, thinking and tool-call input.
	pub written: u64,
	/// Last activity, unix seconds.
	pub last: i64,
}

impl Row {
	pub(crate) fn add(&mut self, o: &Row) {
		self.sessions += o.sessions;
		self.prompts += o.prompts;
		self.requests += o.requests;
		self.input += o.input;
		self.cached += o.cached;
		self.output += o.output;
		self.written += o.written;
		self.last = self.last.max(o.last);
	}
}

/// Local date and hour.
fn day_hour(ts: i64) -> (String, u8) {
	Local
		.timestamp_opt(ts, 0)
		.single()
		.map_or_else(Default::default, |t| (t.format("%Y-%m-%d").to_string(), t.hour() as u8))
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

/// Rows summed per hour, model and project; readers set `project` before adding what happened there.
#[derive(Default)]
struct Sums {
	project: String,
	rows: HashMap<(String, u8, String, String), Row>,
}

impl Sums {
	fn add(&mut self, ts: i64, model: &str, row: Row) {
		let (day, hour) = day_hour(ts);
		let key = (day.clone(), hour, model.to_string(), self.project.clone());
		let entry = self.rows.entry(key).or_insert_with(|| Row {
			day,
			hour,
			model: model.to_string(),
			project: self.project.clone(),
			..Default::default()
		});
		entry.add(&Row { last: ts, ..row });
	}

	fn rows(self) -> Vec<Row> {
		self.rows.into_values().collect()
	}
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

fn rfc3339(text: &str) -> i64 {
	DateTime::parse_from_rfc3339(text).map_or(0, |t| t.timestamp())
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

/// A Claude Code transcript. Each API message is logged once per content block, so its usage counts once per id
/// while every line adds its block's text.
pub(crate) fn claude_log(path: &Path) -> Vec<Row> {
	#[derive(Deserialize)]
	struct Line {
		timestamp: String,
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
		input_tokens: u64,
		cache_creation_input_tokens: u64,
		cache_read_input_tokens: u64,
		output_tokens: u64,
	}
	let mut sums = Sums::default();
	let mut seen = HashSet::new();
	for line in lines(path) {
		// The first working folder logged is where the session started; later ones follow the shell's cd.
		if sums.project.is_empty() && line.contains("\"cwd\":\"") {
			let entry: Value = serde_json::from_str(&line).unwrap_or_default();
			sums.project = entry["cwd"].as_str().unwrap_or_default().to_string();
		}
		if !line.contains("\"type\":\"assistant\"") {
			continue;
		}
		let Ok(Line { timestamp, message }) = serde_json::from_str::<Line>(&line) else {
			continue;
		};
		// Locally made error messages carry this model and no real usage.
		if message.model == "<synthetic>" {
			continue;
		}
		let mut row = Row {
			written: written(&message.content),
			..Default::default()
		};
		if seen.insert(message.id) {
			let u = message.usage;
			row = Row {
				requests: 1,
				input: u.input_tokens + u.cache_creation_input_tokens + u.cache_read_input_tokens,
				cached: u.cache_read_input_tokens,
				output: u.output_tokens,
				..row
			};
		}
		if sums.project.is_empty() {
			sums.project = claude_folder(path);
		}
		sums.add(rfc3339(&timestamp), &message.model, row);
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
	let mut before = [0u64; 3];
	let wanted = ["\"turn_context\"", "\"token_count\"", "\"response_item\""];
	for line in lines(path).filter(|l| wanted.iter().any(|w| l.contains(w))) {
		let Ok(event) = serde_json::from_str::<Value>(&line) else {
			continue;
		};
		let payload = &event["payload"];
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
				sums.add(
					rfc3339(event["timestamp"].as_str().unwrap_or("")),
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
		let now = ["input_tokens", "cached_input_tokens", "output_tokens"].map(|k| total[k].as_u64().unwrap_or(0));
		// A total that shrank started over, so all of it is new.
		let grew = if now.iter().zip(&before).any(|(n, b)| n < b) {
			now
		} else {
			[0, 1, 2].map(|i| now[i] - before[i])
		};
		before = now;
		if grew[0] + grew[2] > 0 {
			sums.add(
				rfc3339(event["timestamp"].as_str().unwrap_or("")),
				&model,
				Row {
					requests: 1,
					input: grew[0],
					cached: grew[1],
					output: grew[2],
					..Default::default()
				},
			);
		}
	}
	sums.rows()
}

/// An Antigravity CLI transcript (`~/.gemini/antigravity-cli/brain/*/.system_generated/logs/transcript.jsonl`).
pub(crate) fn antigravity_log(path: &Path) -> Vec<Row> {
	let mut sums = Sums::default();
	let mut counted_session = false;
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
				let sessions = u64::from(!counted_session);
				if !counted_session {
					sums.project = workspaces
						.iter()
						.filter(|(at, _)| (at - ts).abs() <= 120)
						.min_by_key(|(at, _)| (at - ts).abs())
						.map(|(_, w)| w.clone())
						.unwrap_or_default();
				}
				counted_session = true;
				sums.add(
					ts,
					"",
					Row {
						sessions,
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

/// A Cursor Agent chat. Cursor keeps no token counts or times in it, so its prompts count on the day it last changed.
pub(crate) fn cursor_log(path: &Path) -> Vec<Row> {
	let changed = std::fs::metadata(path)
		.and_then(|m| m.modified())
		.ok()
		.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
		.map_or(0, |d| d.as_secs() as i64);
	let (mut prompts, mut bytes) = (0, 0);
	let folder = path
		.ancestors()
		.find(|a| a.parent().and_then(Path::file_name).is_some_and(|n| n == "projects"));
	for line in lines(path) {
		if line.starts_with("{\"role\":\"user\"") {
			prompts += 1;
		} else if line.starts_with("{\"role\":\"assistant\"")
			&& let Ok(entry) = serde_json::from_str::<Value>(&line)
		{
			bytes += written(&entry["message"]["content"]);
		}
	}
	let mut sums = Sums {
		project: folder
			.and_then(Path::file_name)
			.map(|n| undash(&n.to_string_lossy()))
			.unwrap_or_default(),
		..Default::default()
	};
	sums.add(
		changed,
		"",
		Row {
			sessions: 1,
			prompts,
			written: bytes,
			..Default::default()
		},
	);
	sums.rows()
}

/// Typed prompts from a history file, each session counted on the day of its first prompt.
fn history(path: &Path, ts_key: &str, ms: bool, session_key: &str, project: impl Fn(&Value) -> String) -> Vec<Row> {
	let mut sums = Sums::default();
	let mut sessions = HashSet::new();
	for line in lines(path) {
		let Ok(entry) = serde_json::from_str::<Value>(&line) else {
			continue;
		};
		let Some(ts) = entry[ts_key].as_i64() else {
			continue;
		};
		let ts = if ms { ts / 1000 } else { ts };
		sums.project = project(&entry);
		let new = sessions.insert(entry[session_key].as_str().unwrap_or_default().to_string());
		sums.add(
			ts,
			"",
			Row {
				sessions: u64::from(new),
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
		..Default::default()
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
		if entry["type"] == "message" && entry["role"] == "user" && seen.insert(entry["id"].to_string()) {
			let row = Row {
				prompts: 1,
				..Default::default()
			};
			sums.add(entry["createdAt"].as_i64().unwrap_or(0) / 1000, "", row);
		}
	}
	if meta["parent_session_id"].is_null() {
		let row = Row {
			sessions: 1,
			..Default::default()
		};
		sums.add(rfc3339(meta["start_time"].as_str().unwrap_or("")), "", row);
	}
	// ponytail: the whole session's tokens land on its last day, and whether a parent's total includes its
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
		sums.add(last, model, row);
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
	             output_tokens o, 0 p, 0 w, s.cwd d from assistant_usage_events e left join sessions s on s.id = e.session_id \
	             union all select 't', strftime('%s', timestamp), '', 0, 0, 0, user_message <> '', \
	             length(cast(coalesce(assistant_response, '') as blob)), s.cwd from turns t left join sessions s on s.id = t.session_id \
	             union all select 's', strftime('%s', created_at), '', 0, 0, 0, 0, 0, cwd from sessions";
	let mut sums = Sums::default();
	for e in &sqlite(db, query) {
		let ts = e["ts"].as_str().and_then(|t| t.parse().ok()).unwrap_or(0);
		let n = |k: &str| e[k].as_u64().unwrap_or(0);
		sums.project = e["d"].as_str().unwrap_or_default().to_string();
		let row = match e["k"].as_str() {
			Some("r") => Row {
				requests: 1,
				input: n("i"),
				cached: n("c"),
				output: n("o"),
				..Default::default()
			},
			Some("t") => Row {
				prompts: n("p"),
				written: n("w"),
				..Default::default()
			},
			_ => Row {
				sessions: 1,
				..Default::default()
			},
		};
		sums.add(ts, e["m"].as_str().unwrap_or(""), row);
	}
	sums.rows()
}

/// A chat database that stores replies in `chat_messages`, with UTC timestamps and token counts in metadata.
pub(crate) fn chat_db(db: &Path) -> Vec<Row> {
	let query = "select role k, strftime('%s', timestamp) ts, session_id s, metadata md, \
	             length(cast(content as blob)) w from chat_messages where role in ('user', 'assistant') \
	             order by timestamp";
	let mut sums = Sums::default();
	let mut sessions = HashSet::new();
	for e in &sqlite(db, query) {
		let ts = e["ts"].as_str().and_then(|t| t.parse().ok()).unwrap_or(0);
		if e["k"] == "user" {
			let new = sessions.insert(e["s"].as_str().unwrap_or_default().to_string());
			let row = Row {
				sessions: u64::from(new),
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

/// Every machine's rows and the Studio's, for screens that sum across all of them.
pub fn all_rows(summaries: &[Summary], records: &[stats::Record]) -> Vec<Row> {
	let mut rows: Vec<Row> = summaries.iter().flat_map(|s| s.rows.iter().cloned()).collect();
	rows.extend(studio_rows(records));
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
const READERS: u32 = 2;

#[derive(Serialize, Deserialize)]
struct Cached {
	agent: String,
	size: u64,
	modified: i64,
	#[serde(default)]
	version: u32,
	rows: Vec<Row>,
}

fn state() -> PathBuf {
	config("XDG_STATE_HOME", ".local/state").join("local-ai-studio")
}

fn dir() -> PathBuf {
	stats::dir().join("agents")
}

fn write_atomic(path: &Path, value: &impl Serialize) {
	let Some(parent) = path.parent() else { return };
	let _ = std::fs::create_dir_all(parent);
	let temp = parent.join(format!(
		".{}.{}",
		std::process::id(),
		path.file_name().unwrap_or_default().display()
	));
	if serde_json::to_vec(value)
		.ok()
		.is_some_and(|bytes| std::fs::write(&temp, bytes).is_ok())
	{
		let _ = std::fs::rename(&temp, path);
	}
}

/// Reads every app in [`clis::ALL`] under one home directory: this machine's own (whose apps may move their folders
/// through environment variables), or a copy pulled from another machine. Only log files that changed since `cache`
/// are read.
fn read_home(home: &Path, local: bool, cache_path: &Path) -> (Vec<Row>, Vec<Source>) {
	let shown = |path: &Path| match path.strip_prefix(home) {
		Ok(rest) => format!("~/{}", rest.display()),
		Err(_) => path.display().to_string(),
	};
	let mut cache: HashMap<String, Cached> = std::fs::read(cache_path)
		.ok()
		.and_then(|bytes| serde_json::from_slice(&bytes).ok())
		.unwrap_or_default();
	let mut sources = Vec::new();
	let mut small: Vec<(String, Vec<Row>)> = Vec::new();
	for cli in clis::ALL {
		let base = if local && !cli.home_var.is_empty() {
			config(cli.home_var, cli.home)
		} else {
			home.join(cli.home)
		};
		for log in cli.logs {
			match *log {
				Log::Files(dir, keep, read) => {
					let folder = base.join(dir);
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
					let path = base.join(file);
					if path.is_file() {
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
	write_atomic(cache_path, &cache);
	// Files an agent has since deleted keep counting: Claude Code prunes transcripts after a month.
	let mut sums: HashMap<(&str, String, u8, String, String), Row> = HashMap::new();
	let parts = cache
		.values()
		.flat_map(|c| c.rows.iter().map(move |r| (c.agent.as_str(), r)))
		.chain(
			small
				.iter()
				.flat_map(|(agent, rows)| rows.iter().map(move |r| (agent.as_str(), r))),
		);
	for (agent, row) in parts {
		let key = (agent, row.day.clone(), row.hour, row.model.clone(), row.project.clone());
		sums.entry(key)
			.or_insert_with(|| Row {
				agent: agent.to_string(),
				day: row.day.clone(),
				hour: row.hour,
				model: row.model.clone(),
				project: row.project.clone(),
				..Default::default()
			})
			.add(row);
	}
	(sums.into_values().collect(), sources)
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
	for summary in all {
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

fn publish(host: &str, mut mine: Vec<Summary>) -> Vec<Summary> {
	// Machines this one fetched before stay in its file even while they are out of reach.
	for known in load() {
		if !known.pulled_by.is_empty() && !mine.iter().any(|m| m.host == known.host) {
			mine.push(known);
		}
	}
	write_atomic(&dir().join(format!("{host}.json")), &mine);
	load()
}

fn now() -> i64 {
	chrono::Utc::now().timestamp()
}

/// Reads this machine's agent logs, publishes its sums, and returns every machine's.
pub fn scan(host: &str) -> Vec<Summary> {
	let (mut rows, sources) = read_home(&home(), true, &state().join("agent-logs.json"));
	rows.iter_mut().for_each(|r| r.host = host.to_string());
	publish(
		host,
		vec![Summary {
			host: host.to_string(),
			pulled_by: String::new(),
			scanned: now(),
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
			let at = format!("{}/{path}", cli.home);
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
	let (mut rows, sources) = read_home(&copy, false, &state().join(format!("agent-logs-{machine}.json")));
	rows.iter_mut().for_each(|r| r.host = machine.clone());
	Some(Summary {
		host: machine,
		pulled_by: host.to_string(),
		scanned: now(),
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
	let mut mine: Vec<Summary> = known.iter().filter(|s| s.host == host).cloned().collect();
	let before = mine.len();
	let lower_host = host.to_lowercase();
	let fetched: Vec<Summary> = std::thread::scope(|scope| {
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
	mine.extend(fetched.into_iter().filter(|s| s.host != host));
	(mine.len() > before).then(|| publish(host, mine))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn file(name: &str, text: &str) -> PathBuf {
		let dir = std::env::temp_dir().join(format!("las-agentstats-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		let path = dir.join(name);
		std::fs::write(&path, text).unwrap();
		path
	}

	fn total(rows: &[Row]) -> Row {
		let mut sum = Row::default();
		rows.iter().for_each(|r| sum.add(r));
		Row { last: 0, ..sum }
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
			r#"{"type":"user","message":{"content":"hi"}}"#.into(),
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
	fn history_counts_prompts_and_new_sessions() {
		let text = r#"{"timestamp":1793327964896,"sessionId":"x"}
{"timestamp":1793327965896,"sessionId":"x"}
not json
{"timestamp":1793327966896,"sessionId":"y"}"#;
		let sum = total(&history(
			&file("history.jsonl", text),
			"timestamp",
			true,
			"sessionId",
			|_| String::new(),
		));
		assert_eq!((sum.prompts, sum.sessions), (3, 2));
	}

	#[test]
	fn newest_read_of_each_machine_wins() {
		let dir = std::env::temp_dir().join(format!("las-agentstats-load-{}", std::process::id()));
		let summary = |host: &str, scanned: i64| Summary {
			host: host.into(),
			scanned,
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
		let got: Vec<(String, i64)> = load_from(&dir.join("agents"))
			.into_iter()
			.map(|s| (s.host, s.scanned))
			.collect();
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
		let rows = antigravity_log(&file("transcript.jsonl", &text));
		let sum = total(&rows);
		assert_eq!(
			(
				sum.sessions,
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
				sum.sessions,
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
		let text = r#"{"type":"user","cwd":"/work/a","message":{"content":"hi"}}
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
		let sum = total(&cursor_log(&file("cursor.jsonl", text)));
		assert_eq!((sum.sessions, sum.prompts, sum.requests), (1, 2, 0));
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
		let sum = total(&chat_db(&path));
		let _ = std::fs::remove_file(&path);
		assert_eq!(
			(sum.sessions, sum.prompts, sum.requests, sum.input, sum.output),
			(1, 2, 2, 7, 3)
		);
		assert_eq!(sum.written, 2 + 3);
	}
}
