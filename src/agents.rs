//! Background agents for long file tasks. They only read, then propose moves; the user applies (and can undo) them.
//! Everything here runs on the machine the app runs on, even when the model is served by the peer.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::AppEvent;
use crate::context::{self, Output};

const MAX_STEPS: usize = 80;
const MAX_LISTED: usize = 400;

#[derive(Clone)]
pub struct Move {
	pub from: PathBuf,
	pub to: PathBuf,
}

#[derive(Clone, PartialEq)]
pub enum Status {
	Working,
	Review,
	Applied(usize),
	Undone,
	Done,
	Discarded,
	Stopped,
	Failed(String),
}

pub struct Agent {
	pub id: usize,
	pub model: String,
	pub task: String,
	pub root: PathBuf,
	pub status: Status,
	pub log: Vec<String>,
	pub plan: Vec<Move>,
	pub summary: String,
	pub started: Instant,
	pub finished: Option<Instant>,
	cancel: Arc<AtomicBool>,
	applied: Vec<Move>,
	created: Vec<PathBuf>,
}

pub type Agents = Arc<Mutex<Vec<Agent>>>;

fn home() -> PathBuf {
	PathBuf::from(std::env::var("HOME").unwrap_or_default())
}

/// A folder the user owns under $HOME, not $HOME itself and not a hidden config tree.
fn checked_root(dir: &str) -> Result<PathBuf, String> {
	let expanded = match dir.strip_prefix("~") {
		Some(rest) => home().join(rest.trim_start_matches('/')),
		None => PathBuf::from(dir),
	};
	let root = expanded
		.canonicalize()
		.map_err(|_| format!("{dir} does not exist on this machine."))?;
	let home = home().canonicalize().unwrap_or_else(|_| home());
	let inside = root
		.strip_prefix(&home)
		.map_err(|_| format!("{dir} is outside the home folder."))?;
	if inside.as_os_str().is_empty() {
		return Err("Pick a folder inside the home folder, not the home folder itself.".into());
	}
	if inside
		.components()
		.any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
	{
		return Err("Hidden folders are off limits.".into());
	}
	if !root.is_dir() {
		return Err(format!("{dir} is not a folder."));
	}
	Ok(root)
}

/// Resolves a model-supplied relative path, refusing anything that would leave the root.
fn inside(root: &Path, rel: &str) -> Option<PathBuf> {
	let rel = Path::new(rel.trim_start_matches("./"));
	if rel.is_absolute() {
		return rel
			.strip_prefix(root)
			.ok()
			.and_then(|r| inside(root, &r.to_string_lossy()));
	}
	let mut path = root.to_path_buf();
	for component in rel.components() {
		match component {
			Component::Normal(part) => path.push(part),
			Component::CurDir => {}
			_ => return None,
		}
	}
	Some(path)
}

pub fn spawn(
	agents: &Agents,
	base: String,
	model: String,
	vision: bool,
	task: String,
	dir: &str,
	tx: Sender<AppEvent>,
) -> Result<usize, String> {
	let root = checked_root(dir)?;
	let cancel = Arc::new(AtomicBool::new(false));
	let id = {
		let mut list = agents.lock().unwrap();
		let id = list.len() + 1;
		list.push(Agent {
			id,
			model: model.clone(),
			task: task.clone(),
			root: root.clone(),
			status: Status::Working,
			log: vec![format!("started in {}", root.display())],
			plan: Vec::new(),
			summary: String::new(),
			started: Instant::now(),
			finished: None,
			cancel: cancel.clone(),
			applied: Vec::new(),
			created: Vec::new(),
		});
		id
	};
	let agents = agents.clone();
	std::thread::spawn(move || {
		let result = run(&agents, id, &base, &model, vision, &task, &root, &cancel);
		let mut list = agents.lock().unwrap();
		let agent = &mut list[id - 1];
		agent.finished = Some(Instant::now());
		match result {
			Err(_) if cancel.load(Ordering::Relaxed) => agent.status = Status::Stopped,
			Err(why) => agent.status = Status::Failed(why),
			Ok(()) if agent.status == Status::Working => agent.status = Status::Done,
			Ok(()) => {}
		}
		let _ = tx.send(AppEvent::AgentFinished(id));
	});
	Ok(id)
}

fn log(agents: &Agents, id: usize, line: String) {
	agents.lock().unwrap()[id - 1].log.push(line);
}

fn tools(vision: bool) -> Value {
	let mut list = vec![
		json!({ "type": "function", "function": {
			"name": "list_dir",
			"description": "List a folder. Each line is a path relative to the root followed by (kind, size); folders end with /.",
			"parameters": { "type": "object", "properties": {
				"path": { "type": "string" },
				"depth": { "type": "integer", "description": "1-3, default 1" }
			} }
		} }),
		json!({ "type": "function", "function": {
			"name": "read_text",
			"description": "Read the start of a text, code or PDF file to see what it is about.",
			"parameters": { "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }
		} }),
		json!({ "type": "function", "function": {
			"name": "run_command",
			"description": "Run a read-only bash command (find, du, file, rg, grep, ...) to look things up. Commands that would change anything are refused.",
			"parameters": { "type": "object", "properties": { "command": { "type": "string" } }, "required": ["command"] }
		} }),
		json!({ "type": "function", "function": {
			"name": "propose_moves",
			"description": "Finish by proposing every file move at once. Paths are relative to the root; new folders are created automatically. The user reviews and applies them.",
			"parameters": { "type": "object", "properties": {
				"moves": { "type": "array", "items": { "type": "object", "properties": {
					"from": { "type": "string" }, "to": { "type": "string" }
				}, "required": ["from", "to"] } },
				"summary": { "type": "string", "description": "one short paragraph explaining the new layout" }
			}, "required": ["moves", "summary"] }
		} }),
		json!({ "type": "function", "function": {
			"name": "finish",
			"description": "Finish with a written report when the task needs no file changes.",
			"parameters": { "type": "object", "properties": { "report": { "type": "string" } }, "required": ["report"] }
		} }),
	];
	if vision {
		list.push(json!({ "type": "function", "function": {
			"name": "view_image",
			"description": "Look at an image file to see what it shows.",
			"parameters": { "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }
		} }));
	}
	Value::Array(list)
}

fn kind(path: &Path) -> &'static str {
	let ext = path
		.extension()
		.map(|e| e.to_string_lossy().to_lowercase())
		.unwrap_or_default();
	match ext.as_str() {
		"png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "heic" | "tif" | "tiff" => "image",
		"mp4" | "mkv" | "webm" | "mov" | "avi" => "video",
		"mp3" | "flac" | "ogg" | "wav" | "m4a" | "opus" => "audio",
		"pdf" | "doc" | "docx" | "odt" | "rtf" | "epub" => "document",
		"xls" | "xlsx" | "ods" | "csv" => "spreadsheet",
		"zip" | "tar" | "gz" | "xz" | "zst" | "7z" | "rar" => "archive",
		"txt" | "md" | "log" | "json" | "yaml" | "yml" | "toml" | "ini" | "xml" | "html" => "text",
		"rs" | "py" | "c" | "cpp" | "h" | "hpp" | "js" | "ts" | "sh" | "java" | "go" | "lua" => "code",
		"deb" | "rpm" | "appimage" | "exe" | "msi" | "iso" => "installer",
		_ => "file",
	}
}

fn size(bytes: u64) -> String {
	match bytes {
		0..1024 => format!("{bytes}B"),
		1024..1_048_576 => format!("{}K", bytes / 1024),
		_ => format!("{:.1}M", bytes as f64 / 1_048_576.0),
	}
}

fn list_dir(root: &Path, path: &Path, depth: usize, out: &mut Vec<String>) {
	let Ok(entries) = std::fs::read_dir(path) else {
		return;
	};
	let mut entries: Vec<_> = entries
		.flatten()
		.filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
		.collect();
	entries.sort_by_key(|e| e.file_name());
	for entry in entries {
		if out.len() >= MAX_LISTED {
			return;
		}
		let rel = entry
			.path()
			.strip_prefix(root)
			.unwrap_or(&entry.path())
			.to_string_lossy()
			.to_string();
		let meta = entry.metadata().ok();
		if meta.as_ref().is_some_and(|m| m.is_dir()) {
			out.push(format!("{rel}/  (folder)"));
			if depth > 1 {
				list_dir(root, &entry.path(), depth - 1, out);
			}
		} else {
			// Path first: a leading kind column ("image  18K  a.png") gets read as a folder name.
			out.push(format!(
				"{rel}  ({}, {})",
				kind(&entry.path()),
				size(meta.map_or(0, |m| m.len()))
			));
		}
	}
}

fn read_text(path: &Path) -> String {
	if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")) {
		return std::process::Command::new("pdftotext")
			.args(["-l", "2"])
			.arg(path)
			.arg("-")
			.output()
			.ok()
			.map(|o| String::from_utf8_lossy(&o.stdout).chars().take(2000).collect())
			.filter(|t: &String| !t.trim().is_empty())
			.unwrap_or_else(|| "Could not read text from this PDF.".into());
	}
	let Ok(bytes) = std::fs::read(path).map(|b| b.into_iter().take(8000).collect::<Vec<u8>>()) else {
		return "Cannot read this file.".into();
	};
	if bytes.contains(&0) {
		return "This is a binary file.".into();
	}
	String::from_utf8_lossy(&bytes).chars().take(2000).collect()
}

/// Validates the proposal: sources must exist, everything stays inside the root, nothing is overwritten.
fn plan(root: &Path, moves: &[Value]) -> (Vec<Move>, Vec<String>) {
	let mut plan = Vec::new();
	let mut problems = Vec::new();
	let mut targets = BTreeSet::new();
	for m in moves {
		let (from, to) = (m["from"].as_str().unwrap_or(""), m["to"].as_str().unwrap_or(""));
		match (inside(root, from), inside(root, to)) {
			(Some(f), Some(mut t)) if f.exists() && f != root => {
				if t.is_dir() && !to.ends_with('/') && t != f {
					t = t.join(f.file_name().unwrap_or_default());
				}
				if to.ends_with('/') {
					t = t.join(f.file_name().unwrap_or_default());
				}
				if t == f {
					continue;
				}
				if t.exists() || !targets.insert(t.clone()) {
					problems.push(format!("{to} already exists"));
				} else if t.starts_with(&f) {
					problems.push(format!("cannot move {from} into itself"));
				} else {
					plan.push(Move { from: f, to: t });
				}
			}
			(Some(_), Some(_)) => problems.push(format!("{from} does not exist")),
			_ => problems.push(format!("{from} -> {to} leaves the folder")),
		}
	}
	(plan, problems)
}

#[allow(clippy::too_many_arguments)]
fn run(
	agents: &Agents,
	id: usize,
	base: &str,
	model: &str,
	vision: bool,
	task: &str,
	root: &Path,
	cancel: &AtomicBool,
) -> Result<(), String> {
	let host = crate::ollama::hostname();
	let mut messages = vec![
		json!({ "role": "system", "content": format!(
			"You are a careful file agent on the computer {host}. You work only inside the folder {root} (\"the root\") on {host}; \
			all paths you use are relative to it. Explore with list_dir and look inside files with read_text{images} to learn what they \
			contain. You cannot change anything yourself. When the task asks to reorganise, finish with ONE propose_moves call listing every \
			move; group files by what they contain (not only by extension) when asked, use short clear folder names, leave files you are \
			unsure about where they are, and never touch hidden files. When the task only needs an answer, finish with finish(report). \
			Be efficient: sample a few files of each kind instead of opening every one when there are many similar files.",
			root = root.display(),
			images = if vision { " and view_image" } else { "" }
		) }),
		json!({ "role": "user", "content": task }),
	];
	let client = ureq::AgentBuilder::new()
		.timeout_connect(Duration::from_secs(3))
		.timeout_read(Duration::from_secs(900))
		.build();
	for _ in 0..MAX_STEPS {
		if cancel.load(Ordering::Relaxed) {
			return Err("stopped".into());
		}
		let body =
			json!({ "model": model, "messages": messages, "stream": false, "think": false, "tools": tools(vision) });
		let reply: Value = client
			.post(&format!("{base}/api/chat"))
			.send_json(body)
			.map_err(|e| format!("Ollama: {e}"))?
			.into_json()
			.map_err(|e| e.to_string())?;
		let message = reply["message"].clone();
		let calls = message["tool_calls"].as_array().cloned().unwrap_or_default();
		if let Some(text) = message["content"].as_str().filter(|t| !t.trim().is_empty()) {
			log(agents, id, format!("› {}", text.trim().lines().next().unwrap_or("")));
		}
		messages.push(message);
		if calls.is_empty() {
			messages.push(
				json!({ "role": "user", "content": "Continue with the tools, and finish with propose_moves or finish." }),
			);
			continue;
		}
		for call in calls {
			let args = &call["function"]["arguments"];
			let name = call["function"]["name"].as_str().unwrap_or("");
			let path = args["path"].as_str().unwrap_or(".");
			let output = match name {
				"list_dir" => match inside(root, path) {
					Some(dir) => {
						let mut lines = Vec::new();
						list_dir(
							root,
							&dir,
							args["depth"].as_u64().unwrap_or(1).clamp(1, 3) as usize,
							&mut lines,
						);
						let more = if lines.len() >= MAX_LISTED {
							"\n(listing truncated)"
						} else {
							""
						};
						Output::text(format!("list {path}"), format!("{}{more}", lines.join("\n")))
					}
					None => Output::text("refused a path outside the folder", "That path is outside the root."),
				},
				"read_text" => match inside(root, path) {
					Some(file) => Output::text(format!("read {path}"), read_text(&file)),
					None => Output::text("refused a path outside the folder", "That path is outside the root."),
				},
				"run_command" => {
					let command = args["command"].as_str().unwrap_or("").trim();
					if crate::exec::classify(command) == crate::exec::Act::Observe {
						crate::exec::run_command(command, false)
					} else {
						Output::text(format!("refused {command}"), "Agents may only run read-only commands.")
					}
				}
				"view_image" => match inside(root, path).and_then(|f| context::png(&[&f.to_string_lossy()], 768)) {
					Some(image) => Output {
						text: format!("{path}, attached."),
						images: vec![image],
						label: format!("looked at {path}"),
					},
					None => Output::text(format!("could not open {path}"), "That image could not be read."),
				},
				"propose_moves" => {
					let (moves, problems) = plan(root, args["moves"].as_array().map_or(&[][..], |v| v.as_slice()));
					let mut list = agents.lock().unwrap();
					let agent = &mut list[id - 1];
					agent.log.push(format!("proposed {} moves", moves.len()));
					agent
						.log
						.extend(problems.iter().take(20).map(|p| format!("  skipped: {p}")));
					agent.summary = args["summary"].as_str().unwrap_or("").to_string();
					agent.status = if moves.is_empty() { Status::Done } else { Status::Review };
					agent.plan = moves;
					return Ok(());
				}
				"finish" => {
					let mut list = agents.lock().unwrap();
					list[id - 1].summary = args["report"].as_str().unwrap_or("").to_string();
					list[id - 1].log.push("finished".into());
					return Ok(());
				}
				other => Output::text(format!("unknown tool {other}"), "Unknown tool."),
			};
			log(agents, id, output.label.clone());
			let mut result = json!({ "role": "tool", "tool_name": name, "content": output.text });
			if !output.images.is_empty() {
				result["images"] = json!(output.images);
			}
			messages.push(result);
		}
	}
	Err(format!("gave up after {MAX_STEPS} steps"))
}

/// Applies a reviewed plan: creates folders, renames, never overwrites; records everything for undo.
pub fn apply(agents: &Agents, id: usize) -> String {
	let mut list = agents.lock().unwrap();
	let Some(agent) = list.get_mut(id - 1).filter(|a| a.status == Status::Review) else {
		return "Nothing to apply.".into();
	};
	let mut done = 0;
	let mut failed = 0;
	for m in agent.plan.clone() {
		if let Some(parent) = m.to.parent().filter(|p| !p.exists()) {
			let mut missing = Vec::new();
			let mut dir = parent.to_path_buf();
			while !dir.exists() {
				missing.push(dir.clone());
				dir = dir.parent().map(Path::to_path_buf).unwrap_or_default();
			}
			if std::fs::create_dir_all(parent).is_ok() {
				agent.created.extend(missing.into_iter().rev());
			}
		}
		if !m.to.exists() && std::fs::rename(&m.from, &m.to).is_ok() {
			agent.applied.push(m);
			done += 1;
		} else {
			failed += 1;
		}
	}
	agent.status = Status::Applied(done);
	let journal: Vec<Value> = agent
		.applied
		.iter()
		.map(|m| json!({ "from": m.from, "to": m.to }))
		.collect();
	let _ = std::fs::write(
		crate::state_dir().join(format!("agent-{id}-moves.json")),
		serde_json::to_string_pretty(&journal).unwrap_or_default(),
	);
	if failed > 0 {
		format!("Moved {done} files; {failed} could not be moved.")
	} else {
		format!("Moved {done} files.")
	}
}

/// Moves everything back in reverse order and removes the folders the plan created, if they are empty again.
pub fn undo(agents: &Agents, id: usize) -> String {
	let mut list = agents.lock().unwrap();
	let Some(agent) = list.get_mut(id - 1).filter(|a| matches!(a.status, Status::Applied(_))) else {
		return "Nothing to undo.".into();
	};
	let mut back = 0;
	for m in agent.applied.iter().rev() {
		if !m.from.exists() && std::fs::rename(&m.to, &m.from).is_ok() {
			back += 1;
		}
	}
	for dir in agent.created.iter().rev() {
		let _ = std::fs::remove_dir(dir);
	}
	agent.applied.clear();
	agent.created.clear();
	agent.status = Status::Undone;
	format!("Moved {back} files back.")
}

pub fn discard(agents: &Agents, id: usize) {
	if let Some(agent) = agents
		.lock()
		.unwrap()
		.get_mut(id - 1)
		.filter(|a| a.status == Status::Review)
	{
		agent.status = Status::Discarded;
	}
}

pub fn stop(agents: &Agents, id: usize) {
	if let Some(agent) = agents.lock().unwrap().get(id - 1) {
		agent.cancel.store(true, Ordering::Relaxed);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn paths_cannot_escape_the_root() {
		let root = Path::new("/srv/u/downloads");
		assert_eq!(inside(root, "a/b.txt"), Some(root.join("a/b.txt")));
		assert_eq!(inside(root, "./a"), Some(root.join("a")));
		assert_eq!(inside(root, "../x"), None);
		assert_eq!(inside(root, "a/../../x"), None);
		assert_eq!(inside(root, "/etc/passwd"), None);
		assert_eq!(inside(root, "/srv/u/downloads/c"), Some(root.join("c")));
	}

	#[test]
	fn plan_apply_undo_round_trip() {
		let dir = std::env::temp_dir().join(format!("las-agent-test-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		std::fs::create_dir_all(dir.join("keep")).unwrap();
		for f in ["a.jpg", "b.txt", "keep/c.md", "taken.txt"] {
			std::fs::write(dir.join(f), f).unwrap();
		}
		std::fs::create_dir_all(dir.join("Notes")).unwrap();
		std::fs::write(dir.join("Notes/taken.txt"), "x").unwrap();
		let moves = json!([
			{ "from": "a.jpg", "to": "Images/a.jpg" },
			{ "from": "b.txt", "to": "Notes/" },
			{ "from": "taken.txt", "to": "Notes/taken.txt" },
			{ "from": "missing.txt", "to": "Notes/" },
			{ "from": "keep", "to": "keep/inner" },
			{ "from": "../escape", "to": "x" }
		]);
		let (plan, problems) = plan(&dir, moves.as_array().unwrap());
		assert_eq!(plan.len(), 2, "{problems:?}");
		assert_eq!(problems.len(), 4);
		let agents: Agents = Arc::new(Mutex::new(vec![Agent {
			id: 1,
			model: String::new(),
			task: String::new(),
			root: dir.clone(),
			status: Status::Review,
			log: Vec::new(),
			plan,
			summary: String::new(),
			started: Instant::now(),
			finished: None,
			cancel: Arc::new(AtomicBool::new(false)),
			applied: Vec::new(),
			created: Vec::new(),
		}]));
		assert_eq!(apply(&agents, 1), "Moved 2 files.");
		assert!(dir.join("Images/a.jpg").exists() && dir.join("Notes/b.txt").exists() && !dir.join("a.jpg").exists());
		assert_eq!(undo(&agents, 1), "Moved 2 files back.");
		assert!(dir.join("a.jpg").exists() && dir.join("b.txt").exists() && !dir.join("Images").exists());
		assert!(
			dir.join("Notes/taken.txt").exists(),
			"pre-existing folders and files are untouched"
		);
		let _ = std::fs::remove_dir_all(&dir);
	}
}
