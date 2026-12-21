//! The chat's tools and the mode policy that decides whether each call runs, asks, runs sandboxed or is refused.
//! Everything here executes on the machine the app runs on, even when the model is served by the peer.

use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::time::Duration;

use local_ai_studio::config;
use serde_json::{Value, json};

use crate::AppEvent;
use crate::agents::{self, Agents};
use crate::context::{self, Output};
use crate::desktop;
use crate::exec::{self, Act};
use crate::settings::Mode;

pub struct Toolbox {
	pub generation: u64,
	pub mode: Mode,
	pub base: String,
	pub model: String,
	pub search: Option<String>,
	pub vision: bool,
	pub agents: Agents,
	pub tx: Sender<AppEvent>,
}

#[derive(Default, Clone)]
pub struct Counts {
	pub tracker: u64,
	pub launches: u64,
	pub gui: u64,
	pub commands: u64,
	pub code_runs: u64,
	pub files_read: u64,
	pub files_written: u64,
	pub images: u64,
	pub windows: u64,
	pub terminals: u64,
	pub searches: u64,
	pub pages: u64,
	pub screens: u64,
	pub selections: u64,
	pub agents: u64,
}

impl Counts {
	pub fn add(&mut self, o: &Counts) {
		self.tracker += o.tracker;
		self.launches += o.launches;
		self.gui += o.gui;
		self.commands += o.commands;
		self.code_runs += o.code_runs;
		self.files_read += o.files_read;
		self.files_written += o.files_written;
		self.images += o.images;
		self.windows += o.windows;
		self.terminals += o.terminals;
		self.searches += o.searches;
		self.pages += o.pages;
		self.screens += o.screens;
		self.selections += o.selections;
		self.agents += o.agents;
	}
}

enum Decision {
	Run,
	Ask,
	Sandbox,
	Refuse(&'static str),
}

fn decide(mode: Mode, act: Act) -> Decision {
	match (mode, act) {
		(_, Act::Observe) => Decision::Run,
		(Mode::FreeForAll, _) => Decision::Run,
		(Mode::Sandbox, Act::Sensitive) => Decision::Refuse("Sandbox mode keeps keys and secrets out of reach."),
		(Mode::Sandbox, _) => Decision::Sandbox,
		(Mode::Manual, _) => Decision::Ask,
		(Mode::Auto, Act::Change) => Decision::Run,
		(Mode::Auto, _) => Decision::Ask,
	}
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
	json!({ "type": "function", "function": {
		"name": name,
		"description": description,
		"parameters": { "type": "object", "properties": properties, "required": required }
	} })
}

pub fn find_program(program: &str) -> Option<PathBuf> {
	if let Some(path) = std::env::var_os("PATH") {
		for dir in std::env::split_paths(&path) {
			let candidate = dir.join(program);
			if candidate.is_file() {
				return Some(candidate);
			}
		}
	}
	let local = exec::home().join(".local/bin").join(program);
	local.is_file().then_some(local)
}

pub fn has_program(program: &str) -> bool {
	find_program(program).is_some()
}

pub fn schemas(toolbox: &Toolbox) -> Value {
	let s = |d: &str| json!({ "type": "string", "description": d });
	let cfg = config::load();
	let mut list = vec![
		tool(
			"run_command",
			"Run a bash command on this computer and get its output. Use it freely to look things up and to do what \
			the user asks. Prefer efficient tools: rg for text search and file listings, fd for filename search when installed; \
			avoid recursive grep/find and searching all of / unless needed. Keep commands short and output bounded; avoid $(...). \
			Programs in ~/.local/bin are on PATH. To get output from another machine, use ssh -o BatchMode=yes user@host 'command' \
			(it runs here like any command); plain SSH-family commands are handed a real terminal automatically. Set interactive=true for any other command that may \
			ask for a password, authentication, confirmation or keyboard input; the chat UI pauses and returns after it exits. \
			Interactive output stays in the terminal; only its exit status returns to chat.",
			json!({ "command": s("the bash command"), "interactive": { "type": "boolean", "description": "true when the command needs terminal input or a live TTY" } }),
			&["command"],
		),
		tool(
			"run_code",
			"Run a program and get its output: python (with the standard library), bash, node or lua. Use it for \
			calculations, data processing, file conversions and anything easier to do in code. For commands that need \
			passwords or other user input, set interactive=true; the program takes over the terminal and returns to chat when it exits. \
			Interactive output stays in the terminal; only its exit status returns to chat.",
			json!({ "language": s("python, bash, node or lua"), "code": s("the complete program"), "interactive": { "type": "boolean", "description": "true when the program asks for input, such as input(), read, or a password" } }),
			&["language", "code"],
		),
		tool(
			"read_file",
			"Read a text file (paths may start with ~). Returns numbered lines.",
			json!({ "path": s("file path"), "offset": { "type": "integer", "description": "first line, default 1" }, "limit": { "type": "integer", "description": "lines, default 400" } }),
			&["path"],
		),
		tool(
			"find_files",
			"Fast filename search by literal fragment under a folder, using rg and skipping .git, node_modules, target and .cache. Scope it to the relevant folder instead of scanning the whole disk.",
			json!({ "query": s("literal part of the filename"), "path": s("folder to search, such as ~ or ~/Documents") }),
			&["query", "path"],
		),
		tool(
			"search_text",
			"Search file contents for exact text under a folder. This is a read-only literal search; it skips generated/vendor directories and large files.",
			json!({ "query": s("exact text to find"), "path": s("folder or file to search") }),
			&["query", "path"],
		),
		tool(
			"write_file",
			"Create or overwrite a text file; the previous version is backed up.",
			json!({ "path": s("file path"), "content": s("the whole new content") }),
			&["path", "content"],
		),
		tool(
			"edit_file",
			"Replace one exact, unique piece of text in a file; the previous version is backed up.",
			json!({ "path": s("file path"), "old_text": s("text to replace, copied exactly"), "new_text": s("replacement") }),
			&["path", "old_text", "new_text"],
		),
		tool(
			"list_terminals",
			"List running tmux panes on this computer, with the program running in each.",
			json!({}),
			&[],
		),
		tool(
			"read_terminal",
			"Read the text of a tmux pane, including scrollback, even when its window is minimized: the way to see a \
			terminal or a running program's output.",
			json!({ "target": s("pane from list_terminals, e.g. main:0.1"), "lines": { "type": "integer", "description": "scrollback lines, default 200" } }),
			&["target"],
		),
		tool(
			"type_in_terminal",
			"Type text into a tmux pane, optionally pressing Enter, and see the pane afterwards.",
			json!({ "target": s("pane"), "text": s("text to type"), "enter": { "type": "boolean" } }),
			&["target", "text"],
		),
		tool(
			"list_windows",
			"List the monitors and the open windows (id, app, title, monitor, state), including which one is the user's.",
			json!({}),
			&[],
		),
		tool(
			"window",
			"Control a window: bring it to the front (focus, also un-minimizes it), maximize, fullscreen, restore, \
			minimize, center, snap to the left or right half, move to another monitor, or close. Every action except \
			minimize and close also brings the window to the front. window: \"current\" for the window the user was in \
			(\"this window\"), else an id from list_windows or part of a title or app name. monitor: a number from \
			list_windows, or \"other\", to move it there first.",
			json!({
				"window": s("which window"),
				"action": { "type": "string", "enum": ["focus", "maximize", "fullscreen", "restore", "minimize", "center", "left_half", "right_half", "move", "close"] },
				"monitor": s("optional target monitor")
			}),
			&["window", "action"],
		),
		tool(
			"gui",
			"Operate a graphical app: focus its window and press keys (xdotool names, space separated, e.g. \"ctrl+t\" or \"Return\"), \
			type text, click at x,y inside the window, or just look. You get a screenshot of the window afterwards, so you can \
			check the result and continue. Use it for apps that have no command-line way in.",
			json!({
				"window": s("\"current\" for the user's window, else an id or part of a title"),
				"action": { "type": "string", "enum": ["keys", "type", "click", "look"] },
				"text": s("keys or text"),
				"x": { "type": "integer" },
				"y": { "type": "integer" }
			}),
			&["window", "action"],
		),
		tool(
			"launch",
			"Open a URL, a file (with its default app) or start a program in the background, detached from this chat.",
			json!({ "target": s("URL, path, or command line") }),
			&["target"],
		),
		tool(
			"set_clipboard",
			"Put text on the user's clipboard (e.g. a command they asked for), ready to paste.",
			json!({ "text": s("text to copy") }),
			&["text"],
		),
		tool(
			"read_selection",
			"Read the text the user has selected or copied (for 'this', 'the selected text', 'what I copied').",
			json!({}),
			&[],
		),
		tool(
			"fetch_page",
			"Read the text of a web page or JSON API, e.g. an article, documentation or a search result worth reading in \
			full. Weather: https://wttr.in/<city>?format=3 (one line) or ?format=j1 (forecast as JSON).",
			json!({ "url": s("http or https URL") }),
			&["url"],
		),
		tool(
			"calculate",
			"Exact math in Python: sums, percentages, conversions with factors you know, statistics, dates. Never do \
			arithmetic in your head; call this. Has math (sqrt, log, sin, pi, factorial, comb), Fraction, Decimal, \
			mean, median, stdev and datetime.",
			json!({ "expression": s("one Python expression, e.g. 0.15 * 2340 or (datetime.date(2026, 12, 25) - datetime.date.today()).days") }),
			&["expression"],
		),
		tool(
			"dictionary",
			"Look up a word. Japanese words give kana readings, meanings, JLPT level and whether they are common; an English \
			word with language=japanese finds the Japanese words for it. English words give definitions, examples and synonyms.",
			json!({
				"word": s("the word"),
				"language": { "type": "string", "enum": ["japanese", "english"], "description": "default: japanese for Japanese script, else english" }
			}),
			&["word"],
		),
		tool(
			"system_status",
			"This computer's health in one call: uptime, load, memory, disks, GPU, temperatures, battery and the busiest \
			processes right now. For 'why is it slow', 'how much space is left', 'what is using my RAM', 'is it hot'.",
			json!({}),
			&[],
		),
		tool(
			"media",
			"See and control what is playing (browser videos, Spotify, mpv: any media player) and the output volume. \
			status tells what is playing, how far in, and the volume.",
			json!({
				"action": { "type": "string", "enum": ["status", "play_pause", "play", "pause", "next", "previous", "stop", "volume", "mute"] },
				"level": s("for volume: 40, 40%, +10 or -5%"),
				"player": s("optional player name from status, e.g. firefox or spotify")
			}),
			&["action"],
		),
		tool(
			"remind",
			"Pop up a desktop notification later: 'remind me in 20 minutes', 'tell me at 18:30', a cooking timer.",
			json!({ "when": s("20m, 1h30m, 90s, 45 (minutes) or a clock time like 18:30"), "message": s("what the notification says") }),
			&["when", "message"],
		),
		tool(
			"start_agent",
			"Start a background agent for LONG jobs over many files, such as organising or summarising a whole folder. \
			It explores and proposes moves the user reviews in the Agents tab. For anything quick, use your own tools.",
			json!({ "task": s("complete instructions"), "directory": s("folder, e.g. ~/Downloads") }),
			&["task", "directory"],
		),
	];
	list.push(tool(
		"remember",
		"Save a lasting fact for future conversations: the user's preferences, names, where things live on their \
		computers, decisions they made. Save what will still matter next week, not details of this task. Never \
		passwords or keys. Facts you saved before are listed at the end of these instructions.",
		json!({ "fact": s("one short, self-contained sentence") }),
		&["fact"],
	));
	list.push(tool(
		"forget",
		"Delete remembered facts that are wrong or outdated (every fact containing the text).",
		json!({ "text": s("part of the fact to delete") }),
		&["text"],
	));
	if has_program("tracker") {
		list.push(tool(
			"tracker",
			"The user's project tracker and todo list (`tracker` CLI). Give the arguments that follow `tracker`. \
			Look: \"\" (all projects), \"list <search>\", \"<project> check\", \"todo\" (all todos), \"todo list s:todo\" (open ones), \
			\"stats\". Change: \"todo add <what to do>\", \"todo <n> done\", \"todo <n> reopen\", \"todo <n> note <text>\", \
			\"todo <n> rename <text>\", \"todo <n> status <value>\", \"todo remove <n>\", \"add <name>\", \"<project> note <text>\", \
			\"<project> status <value>\". Undo: \"todo undo\" reverts the last TODO change, \"undo\" the last PROJECT change. \
			\"help <command>\" explains any command. Show the list again after changing it.",
			json!({ "args": s("arguments after `tracker`") }),
			&["args"],
		));
	}
	if has_program("app-text") {
		list.push(tool(
			"read_app",
			"Read the text inside a running program's windows through the accessibility tree, without a screenshot and \
			without focusing or un-minimizing it: a browser's address and page text, dialogs, forms, settings, lists, a \
			file manager's files, a terminal's contents. More exact than view_screen. Electron apps (Discord, VS Code) \
			only show their titles; look at those with view_screen or gui.",
			json!({ "app": s("part of the program's name or window title, e.g. firefox, thunar, Settings") }),
			&["app"],
		));
	}
	if !cfg.remote_hosts.is_empty() {
		let names: Vec<&str> = cfg.remote_hosts.iter().map(|h| h.name.as_str()).collect();
		let summary: Vec<String> = cfg
			.remote_hosts
			.iter()
			.map(|h| {
				if h.description.is_empty() {
					h.name.clone()
				} else {
					format!("{} ({})", h.name, h.description)
				}
			})
			.collect();
		list.push(tool(
			"run_remote",
			&format!(
				"Run a bash command on one of the configured remote hosts ({}) and get its output. Set \
				interactive=true if the command needs remote keyboard input or SSH authentication; the terminal \
				is handed over and chat receives only the exit status.",
				summary.join(", ")
			),
			json!({
				"host": { "type": "string", "enum": names, "description": "configured remote host name" },
				"command": s("the bash command to run on the remote host"),
				"interactive": { "type": "boolean", "description": "true when SSH authentication or the remote command needs input" }
			}),
			&["host", "command"],
		));
	}
	if toolbox.search.is_some() {
		list.push(tool(
			"web_search",
			"Search the web for news, current events, prices, releases and anything that may have changed after your \
			training. Read the best result in full with fetch_page before answering from it, and name the source.",
			json!({ "query": s("search terms"), "news": { "type": "boolean", "description": "true for news" } }),
			&["query"],
		));
	}
	if toolbox.vision {
		list.push(tool(
			"view_screen",
			"See what the user was looking at when they opened this chat (a screenshot of their window): a video, page, \
			document, error or game. Use it whenever they mention their screen or what they are watching or doing.",
			json!({}),
			&[],
		));
		list.push(tool(
			"view_image",
			"Look at an image file (photo, screenshot, wallpaper, diagram) and describe or read it.",
			json!({ "path": s("image path") }),
			&["path"],
		));
	}
	Value::Array(list)
}

/// Asks in the chat and waits; a stopped reply or ten minutes without an answer count as no.
fn confirm(toolbox: &Toolbox, question: String) -> bool {
	let (answer, wait) = std::sync::mpsc::channel();
	if toolbox
		.tx
		.send(AppEvent::Confirm(toolbox.generation, question, answer))
		.is_err()
	{
		return false;
	}
	wait.recv_timeout(Duration::from_secs(600)).unwrap_or(false)
}

/// Runs `action` according to the mode: directly, after a yes, in the sandbox, or not at all.
fn gated(
	toolbox: &Toolbox,
	act: Act,
	question: impl FnOnce() -> String,
	action: impl FnOnce(bool) -> Output,
) -> Output {
	match decide(toolbox.mode, act) {
		Decision::Run => action(false),
		Decision::Sandbox => action(true),
		Decision::Refuse(why) => Output::text("refused in sandbox mode", why),
		Decision::Ask => {
			let mode = toolbox.mode.name();
			if confirm(toolbox, format!("{} ({mode} mode)", question())) {
				action(false)
			} else {
				Output::text(
					"you declined",
					"The user declined. Do not retry the same action; ask or try something else.",
				)
			}
		}
	}
}

fn hand_to_terminal(toolbox: &Toolbox, command: String) -> Output {
	let (answer, wait) = std::sync::mpsc::channel();
	if toolbox
		.tx
		.send(AppEvent::TerminalRun(toolbox.generation, command, answer))
		.is_err()
	{
		return Output::text("terminal unavailable", "Could not hand the command to the terminal.");
	}
	wait.recv()
		.unwrap_or_else(|_| Output::text("terminal closed", "The terminal closed before the command finished."))
}

fn interactive_code_command(language: &str, code: &str) -> Option<String> {
	let (program, flag) = match language.to_lowercase().as_str() {
		"python" | "python3" | "py" => ("python3", "-c"),
		"bash" | "shell" | "sh" => ("bash", "-c"),
		"node" | "javascript" | "js" => ("node", "-e"),
		"lua" => ("lua", "-e"),
		_ => return None,
	};
	Some(format!("{program} {flag} {}", exec::shell_quote(code)))
}

pub fn run(name: &str, args: &Value, toolbox: &Toolbox, counts: &mut Counts) -> Output {
	let host = crate::ollama::hostname();
	let text = |key: &str| args[key].as_str().unwrap_or("").to_string();
	match name {
		"run_command" => {
			counts.commands += 1;
			let command = text("command");
			let interactive = args["interactive"].as_bool() == Some(true) || exec::needs_terminal(&command);
			let terminal_command = if exec::needs_sudo(&command) {
				format!("sudo -k; {command}")
			} else {
				command.clone()
			};
			let act = exec::classify(&command);
			gated(
				toolbox,
				act,
				|| {
					if interactive {
						format!("Run interactively on {host}:  {command}")
					} else {
						format!("Run on {host}:  {command}")
					}
				},
				|sandbox| {
					if interactive {
						if toolbox.mode == Mode::Sandbox {
							Output::text(
								"interactive command unavailable in sandbox mode",
								"Sandbox mode keeps commands inside its isolated terminal, away from the live desktop and network.",
							)
						} else {
							hand_to_terminal(toolbox, terminal_command.clone())
						}
					} else {
						// read-only commands too: the check only judges the text, the sandbox is a wall
						exec::run_command(&command, sandbox || toolbox.mode == Mode::Sandbox)
					}
				},
			)
		}
		"remember" => {
			let fact = text("fact");
			match crate::settings::remember_managed(&fact) {
				Ok((true, 0)) => Output::text(format!("remembered: {fact}"), "Saved for future conversations."),
				Ok((true, pruned)) => Output::text(
					format!("remembered: {fact}"),
					format!("Saved. Pruned {pruned} oldest fact(s) to keep memory concise."),
				),
				Ok((false, _)) => Output::text("already remembered", "That is already remembered."),
				Err(e) => Output::text("could not remember", format!("Writing the memory file failed: {e}")),
			}
		}
		"forget" => {
			let query = text("text");
			match crate::settings::forget(&query) {
				Ok(gone) if gone.is_empty() => {
					Output::text("nothing to forget", "No remembered fact contains that text.")
				}
				Ok(gone) => Output::text(
					format!("forgot {} fact(s)", gone.len()),
					format!("Deleted:\n{}", gone.join("\n")),
				),
				Err(e) => Output::text("could not forget", format!("Writing the memory file failed: {e}")),
			}
		}
		"read_app" => {
			counts.gui += 1;
			let app = text("app");
			let program = find_program("app-text")
				.map(|p| p.to_string_lossy().into_owned())
				.unwrap_or_else(|| "app-text".into());
			exec::run_program(&program, std::slice::from_ref(&app), &format!("read {app}"))
		}
		"run_remote" => {
			counts.commands += 1;
			let remote_name = text("host");
			let command = text("command");
			let cfg = config::load();
			let Some(target) = cfg.remote_hosts.iter().find(|h| h.name == remote_name) else {
				return Output::text(
					format!("unknown remote host {remote_name}"),
					"No such host is configured in remote_hosts.",
				);
			};
			let interactive = args["interactive"].as_bool() == Some(true) || exec::needs_terminal(&command);
			let act = exec::classify(&command);
			let non_interactive_cmd = target.command.clone();
			let interactive_cmd = if target.interactive_command.is_empty() {
				target.command.clone()
			} else {
				target.interactive_command.clone()
			};
			gated(
				toolbox,
				act,
				|| {
					if interactive {
						format!("Run interactively on {remote_name}:  {command}")
					} else {
						format!("Run on {remote_name}:  {command}")
					}
				},
				|sandbox| {
					if sandbox || (interactive && toolbox.mode == Mode::Sandbox) {
						Output::text(
							"refused in sandbox mode",
							format!("Sandbox mode only looks at {remote_name}; it changes nothing there."),
						)
					} else if interactive {
						if interactive_cmd.is_empty() {
							return Output::text(
								format!("misconfigured remote host {remote_name}"),
								"No command is configured for this remote host.",
							);
						}
						let mut parts: Vec<String> = interactive_cmd.iter().map(|p| exec::shell_quote(p)).collect();
						parts.push(exec::shell_quote(&command));
						hand_to_terminal(toolbox, parts.join(" "))
					} else {
						let Some((program, rest)) = non_interactive_cmd.split_first() else {
							return Output::text(
								format!("misconfigured remote host {remote_name}"),
								"No command is configured for this remote host.",
							);
						};
						let mut full_args: Vec<String> = rest.to_vec();
						full_args.push(command.clone());
						exec::run_program(program, &full_args, &format!("ran on {remote_name}: {command}"))
					}
				},
			)
		}
		"run_code" => {
			counts.code_runs += 1;
			let (language, code) = (text("language"), text("code"));
			let interactive = args["interactive"].as_bool() == Some(true);
			let preview: String = code.lines().take(12).collect::<Vec<_>>().join("\n");
			gated(
				toolbox,
				Act::Change,
				|| {
					format!(
						"Run this {language}{} on {host}:\n{preview}",
						if interactive { " interactively" } else { "" }
					)
				},
				|sandbox| {
					if !interactive {
						exec::run_code(&language, &code, sandbox)
					} else if sandbox {
						Output::text(
							"interactive program unavailable in sandbox mode",
							"Sandbox mode cannot connect a program to the live terminal.",
						)
					} else if let Some(command) = interactive_code_command(&language, &code) {
						hand_to_terminal(toolbox, command)
					} else {
						exec::run_code(&language, &code, false)
					}
				},
			)
		}
		"read_file" => {
			counts.files_read += 1;
			let path = text("path");
			let offset = args["offset"].as_u64().unwrap_or(1) as usize;
			let limit = args["limit"].as_u64().unwrap_or(400) as usize;
			let act = exec::path_act(&exec::expand(&path));
			gated(
				toolbox,
				act,
				|| format!("Read {path}?"),
				|_| exec::read_file(&path, offset, limit),
			)
		}
		"find_files" | "search_text" => {
			counts.files_read += 1;
			let (query, path) = (text("query"), text("path"));
			let act = exec::path_act(&exec::expand(&path));
			gated(
				toolbox,
				act,
				|| {
					format!(
						"Search {path} for {}?",
						if name == "find_files" { "file names" } else { "text" }
					)
				},
				|sandbox| {
					if name == "find_files" {
						exec::find_files(&query, &path, sandbox)
					} else {
						exec::search_text(&query, &path, sandbox)
					}
				},
			)
		}
		"write_file" => {
			counts.files_written += 1;
			let (path, content) = (text("path"), text("content"));
			gated(
				toolbox,
				Act::Change.max(exec::path_act(&exec::expand(&path))),
				|| format!("Write {} bytes to {path} on {host}?", content.len()),
				|sandbox| exec::write_file(&path, &content, sandbox),
			)
		}
		"edit_file" => {
			counts.files_written += 1;
			let (path, old, new) = (text("path"), text("old_text"), text("new_text"));
			gated(
				toolbox,
				Act::Change.max(exec::path_act(&exec::expand(&path))),
				|| format!("Edit {path} on {host}: replace\n{old}\nwith\n{new}"),
				|sandbox| exec::edit_file(&path, &old, &new, sandbox),
			)
		}
		"list_terminals" => {
			counts.terminals += 1;
			desktop::list_terminals()
		}
		"read_terminal" => {
			counts.terminals += 1;
			desktop::read_terminal(&text("target"), args["lines"].as_u64().unwrap_or(200) as usize)
		}
		"type_in_terminal" => {
			counts.terminals += 1;
			let (target, typed, enter) = (text("target"), text("text"), args["enter"].as_bool().unwrap_or(false));
			// Enter can follow in a call of its own, so the text counts either way.
			let act = exec::classify(&typed).max(Act::Change);
			match decide(toolbox.mode, act) {
				Decision::Sandbox => Output::text(
					"refused in sandbox mode",
					"Sandbox mode cannot type into real terminals.",
				),
				_ => gated(
					toolbox,
					act,
					|| {
						format!(
							"Type into terminal {target}{}:  {typed}",
							if enter { " and press Enter" } else { "" }
						)
					},
					|_| desktop::type_in_terminal(&target, &typed, enter),
				),
			}
		}
		"list_windows" => desktop::list_windows(),
		"window" => {
			counts.windows += 1;
			let (window, action, monitor) = (
				text("window"),
				text("action"),
				args["monitor"].as_str().map(String::from),
			);
			let act = if action == "close" { Act::Risky } else { Act::Observe };
			match decide(toolbox.mode, act) {
				Decision::Sandbox => Output::text("refused in sandbox mode", "Sandbox mode does not close windows."),
				_ => gated(
					toolbox,
					act,
					|| format!("Close the window \"{window}\" on {host}?"),
					|_| desktop::window_action(&window, &action, monitor.as_deref()),
				),
			}
		}
		"gui" => {
			counts.gui += 1;
			let (window, action, typed) = (text("window"), text("action"), text("text"));
			let (x, y) = (args["x"].as_i64().unwrap_or(0), args["y"].as_i64().unwrap_or(0));
			let act = if action == "look" { Act::Observe } else { Act::Change };
			match decide(toolbox.mode, act) {
				Decision::Sandbox => {
					Output::text("refused in sandbox mode", "Sandbox mode does not operate real apps.")
				}
				_ => gated(
					toolbox,
					act,
					|| format!("Operate \"{window}\" on {host}: {action} {typed}"),
					|_| desktop::gui(&window, &action, &typed, x, y),
				),
			}
		}
		"launch" => {
			counts.launches += 1;
			let target = text("target");
			match decide(toolbox.mode, Act::Change) {
				Decision::Sandbox => Output::text(
					"refused in sandbox mode",
					"Sandbox mode does not start programs outside the sandbox.",
				),
				_ => gated(
					toolbox,
					Act::Change,
					|| format!("Open on {host}:  {target}"),
					|_| desktop::launch(&target),
				),
			}
		}
		"tracker" => {
			counts.tracker += 1;
			let line = text("args");
			let args = exec::split_args(&line);
			let shown = format!("tracker {line}");
			match exec::tracker_act(&args) {
				Act::Observe => exec::run_program("tracker", &args, &shown),
				act => match decide(toolbox.mode, act) {
					Decision::Sandbox => Output::text(
						"refused in sandbox mode",
						"Sandbox mode can read the tracker but not change it.",
					),
					_ => {
						let mut out = gated(
							toolbox,
							act,
							|| format!("Change the tracker on {host}:  tracker {line}"),
							|_| exec::run_program("tracker", &args, &shown),
						);
						let todo = args
							.first()
							.is_some_and(|a| a.starts_with("td") || a.starts_with("todo"));
						let undo = if todo { "tracker todo undo" } else { "tracker undo" };
						out.text += &format!("\n({undo} reverts this change if it was wrong.)");
						out
					}
				},
			}
		}
		"calculate" => {
			counts.code_runs += 1;
			exec::calculate(&text("expression"))
		}
		"dictionary" => {
			counts.searches += 1;
			context::dictionary(&text("word"), &text("language"))
		}
		"system_status" => {
			counts.commands += 1;
			exec::system_status()
		}
		// Like focusing a window: harmless and undone in a keypress, so no mode asks first.
		"media" => {
			counts.gui += 1;
			desktop::media(&text("action"), &text("level"), &text("player"))
		}
		"remind" => {
			counts.launches += 1;
			exec::remind(&text("when"), &text("message"))
		}
		"set_clipboard" => {
			let copied = text("text");
			if context::copy(&copied) {
				Output::text("copied to the clipboard", "Copied; the user can paste it now.")
			} else {
				Output::text("could not copy", "Copying failed (xclip missing?).")
			}
		}
		"read_selection" => {
			counts.selections += 1;
			context::read_selection()
		}
		"fetch_page" => {
			counts.pages += 1;
			context::fetch_page(&text("url"))
		}
		"web_search" => {
			counts.searches += 1;
			let query = text("query");
			let result = match &toolbox.search {
				Some(base) => crate::ollama::web_search(base, &query, args["news"].as_bool() == Some(true)),
				None => "Web search is not available.".into(),
			};
			Output::text(format!("searched {query}"), result)
		}
		"view_screen" => {
			counts.screens += 1;
			context::view_screen()
		}
		"view_image" => {
			counts.images += 1;
			let path = text("path");
			let act = exec::path_act(&exec::expand(&path));
			gated(
				toolbox,
				act,
				|| format!("Look at {path}?"),
				|_| context::view_image(&path),
			)
		}
		"start_agent" => {
			let (task, dir) = (text("task"), text("directory"));
			match agents::spawn(
				&toolbox.agents,
				toolbox.base.clone(),
				toolbox.model.clone(),
				toolbox.vision,
				task,
				&dir,
				toolbox.tx.clone(),
			) {
				Ok(id) => {
					counts.agents += 1;
					Output::text(
						format!("started agent #{id} in {dir}"),
						format!(
							"Agent #{id} is working in {dir} on {host}. Tell the user they can watch it in the Agents tab."
						),
					)
				}
				Err(why) => Output::text(format!("could not start an agent: {why}"), why),
			}
		}
		other => Output::text(format!("unknown tool {other}"), "Unknown tool."),
	}
}

#[cfg(test)]
mod tests {
	use super::interactive_code_command;

	#[test]
	fn interactive_code_is_shell_quoted_for_each_runtime() {
		assert_eq!(
			interactive_code_command("python", "print('hello')\ninput('name? ')").as_deref(),
			Some("python3 -c 'print('\\''hello'\\'')\ninput('\\''name? '\\'')'")
		);
		assert_eq!(
			interactive_code_command("js", "console.log('hi')").unwrap(),
			"node -e 'console.log('\\''hi'\\'')'"
		);
		assert!(interactive_code_command("ruby", "puts 1").is_none());
	}
}
