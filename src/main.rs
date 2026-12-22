//! Local AI Studio: a popup assistant for local Ollama models. It acts on this computer through tools
//! (shell, code, files, terminals, windows, screen), routes each request to a fitting model, runs background
//! agents for long file jobs, and keeps usage stats.
//! Inference may run on an optional configured peer, while every tool runs on the local machine.

mod agents;
mod chat;
mod context;
mod desktop;
mod exec;
mod ollama;
mod settings;
mod tools;
mod ui;

use local_ai_studio::explorer::Stats;
use local_ai_studio::{agentstats, config, md, stats, statsview, usage};

use flate2::Compression;
use flate2::write::GzEncoder;
use jiff::Timestamp;
use std::fs::{self, OpenOptions};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
	self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste, EnableFocusChange,
	EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::layout::{Position, Rect};
use serde_json::{Value, json};

use agents::{Agents, Status};
use chat::Gen;
use ollama::{Endpoint, Session, Tier, Tunnel};
use settings::{Mode, Settings};
use tools::Toolbox;

pub enum AppEvent {
	Status(String),
	Approval(String),
	Tunnel(Tunnel),
	Resolved(Result<Endpoint, String>),
	Models(Vec<String>),
	Loaded(Vec<(String, u64, u64)>),
	AgentFinished(usize),
	/// A tool wants the user's yes: (generation, question, answer channel).
	Confirm(u64, String, Sender<bool>),
	/// An interactive command needs the terminal; Local AI Studio pauses the TUI until it exits.
	TerminalRun(u64, String, Sender<context::Output>),
	Usage(Vec<usage::Row>),
	AgentUsage(Vec<agentstats::Summary>),
	/// What a reply cost, finished or stopped; it outlives the reply's generation.
	Spent(Box<stats::Record>),
	Gen(u64, Gen),
}

pub enum Role {
	User,
	Assistant,
	Notice,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phase {
	Waiting,
	Thinking,
	Working,
	Writing,
}

pub struct Meta {
	pub first_token: Option<f64>,
	pub think_secs: Option<f64>,
	pub total: f64,
	pub tok_s: f64,
}

pub struct Message {
	pub role: Role,
	pub phase: Phase,
	pub text: String,
	pub thinking: String,
	pub model: String,
	pub tier: Option<Tier>,
	pub routed: bool,
	pub capped: bool,
	pub via: String,
	pub started: Instant,
	pub tools: Vec<String>,
	pub meta: Option<Meta>,
	pub error: Option<String>,
	pub expanded: bool,
}

impl Message {
	fn new(role: Role, text: &str) -> Self {
		Message {
			role,
			phase: Phase::Waiting,
			text: text.to_string(),
			thinking: String::new(),
			model: String::new(),
			tier: None,
			routed: false,
			capped: false,
			via: String::new(),
			started: Instant::now(),
			tools: Vec::new(),
			meta: None,
			error: None,
			expanded: false,
		}
	}
}

pub enum Link {
	Connecting,
	Ready,
	Unavailable,
}

pub struct App {
	pub tab: usize,
	pub messages: Vec<Message>,
	history: Vec<Value>,
	archive_history: Vec<Value>,
	chat_id: Option<String>,
	chat_started: Option<String>,
	chat_saved_at: Option<Instant>,
	pub input: String,
	pub cursor: usize,
	pub scroll_up: u16,
	pub link: Link,
	pub status: String,
	pub approval: Option<String>,
	endpoint: Option<Endpoint>,
	session: Arc<Mutex<Session>>,
	pub models: Vec<String>,
	pub settings: Settings,
	busy: Option<Arc<AtomicBool>>,
	/// Notes typed while a reply runs, waiting for the model's next step.
	pub inbox: Arc<Mutex<Vec<String>>>,
	generation: u64,
	pub agents: Agents,
	pub agent_sel: usize,
	pub agent_scroll: u16,
	pub flash: Option<(String, Instant)>,
	/// A short animated banner (title, detail, when) after switching mode, model or thinking.
	pub announce: Option<(String, String, Instant)>,
	pub ctx_tokens: u64,
	pub pending: Option<(String, Sender<bool>)>,
	terminal_run: Option<(String, Sender<context::Output>)>,
	pub records: Vec<stats::Record>,
	pub loaded: Vec<(String, u64, u64)>,
	loaded_at: Option<Instant>,
	pub stats: Stats,
	/// As last drawn: where each tab's name is.
	pub tab_spots: [Rect; 3],
	pub agent_usage: Option<Vec<agentstats::Summary>>,
	agent_usage_asked: Option<Instant>,
	pub usage: Option<Vec<usage::Row>>,
	usage_asked: Option<Instant>,
	pub host: String,
	sent: Vec<String>,
	recall: Option<usize>,
	focused: bool,
	focused_once: bool,
	/// When focus went away; whether to hide is decided a moment later (see `settle_blur`).
	blurred_at: Option<Instant>,
	/// The last time the window changed size; a resize in progress is never a reason to hide.
	resized_at: Option<Instant>,
	redraw: bool,
	edit_instructions: bool,
	dirty: bool,
	prewarmed: Option<Instant>,
	tray: Option<Child>,
	quit: bool,
	tx: Sender<AppEvent>,
	rx: Receiver<AppEvent>,
}

pub fn state_dir() -> PathBuf {
	let base = std::env::var_os("XDG_STATE_HOME")
		// The tests must not write into the user's own state.
		.or_else(|| cfg!(test).then(|| std::env::temp_dir().join("las-test-state").into()))
		.map(PathBuf::from)
		.unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".local/state"));
	let dir = base.join("local-ai-studio");
	let _ = std::fs::create_dir_all(&dir);
	dir
}

impl Drop for App {
	fn drop(&mut self) {
		let _ = self.save_chat(true);
		if let Some(tray) = self.tray.as_mut() {
			let _ = tray.kill();
			let _ = tray.wait();
		}
		let _ = std::fs::remove_file(context::runtime_dir().join("local-ai-studio-busy"));
		self.session.lock().unwrap_or_else(PoisonError::into_inner).close();
	}
}

impl App {
	fn new() -> Self {
		let (tx, rx) = channel();
		let mut app = App {
			tab: 0,
			messages: Vec::new(),
			history: Vec::new(),
			archive_history: Vec::new(),
			chat_id: None,
			chat_started: None,
			chat_saved_at: None,
			input: String::new(),
			cursor: 0,
			scroll_up: 0,
			link: Link::Connecting,
			status: "Looking for a local model…".into(),
			approval: None,
			endpoint: None,
			session: Arc::default(),
			models: Vec::new(),
			settings: settings::load(),
			busy: None,
			inbox: Arc::default(),
			generation: 0,
			agents: Agents::default(),
			agent_sel: 0,
			agent_scroll: 0,
			flash: None,
			announce: None,
			ctx_tokens: 0,
			pending: None,
			terminal_run: None,
			records: stats::load(),
			loaded: Vec::new(),
			loaded_at: None,
			stats: Stats::default(),
			tab_spots: [Rect::default(); 3],
			agent_usage: None,
			agent_usage_asked: None,
			usage: None,
			usage_asked: None,
			host: ollama::hostname(),
			sent: Vec::new(),
			recall: None,
			focused: true,
			focused_once: false,
			blurred_at: None,
			resized_at: None,
			redraw: false,
			edit_instructions: false,
			dirty: true,
			prewarmed: None,
			tray: None,
			quit: false,
			tx,
			rx,
		};
		// Tray quit (SIGTERM) and a closed window (SIGHUP) never reach Drop: crossterm spins on a hung-up tty.
		let session = app.session.clone();
		if let Ok(mut signals) =
			signal_hook::iterator::Signals::new([signal_hook::consts::SIGTERM, signal_hook::consts::SIGHUP])
		{
			std::thread::spawn(move || {
				if let Some(sig) = signals.forever().next() {
					let _ = std::fs::remove_file(context::runtime_dir().join("local-ai-studio-busy"));
					session.lock().unwrap_or_else(PoisonError::into_inner).close();
					if sig == signal_hook::consts::SIGTERM && std::io::IsTerminal::is_terminal(&std::io::stdout()) {
						Self::disable_terminal_modes();
						ratatui::restore();
					}
					std::process::exit(0);
				}
			});
		}
		settings::instructions();
		app.connect();
		app.dock();
		app
	}

	/// Off the taskbar and pager, with an optional GTK tray icon instead.
	fn dock(&mut self) {
		if let Some(id) = desktop::own_window() {
			desktop::quiet("wmctrl", &["-ir", &id.to_string(), "-b", "add,skip_taskbar,skip_pager"]);
		}
		if !config::load().tray_enabled() {
			return;
		}
		if let Some(tray) = tools::find_program("local-ai-studio-tray") {
			self.tray = Command::new("python3")
				.arg(tray)
				.arg(std::process::id().to_string())
				.stdin(Stdio::null())
				.stdout(Stdio::null())
				.stderr(Stdio::null())
				.spawn()
				.ok();
		}
	}

	fn connect(&self) {
		let tx = self.tx.clone();
		std::thread::spawn(move || ollama::resolve(tx));
	}

	pub fn busy(&self) -> bool {
		self.busy.is_some()
	}

	pub fn via(&self) -> &str {
		self.endpoint.as_ref().map_or("", |e| e.via.as_str())
	}

	pub fn has_search(&self) -> bool {
		self.endpoint.as_ref().is_some_and(|e| e.search.is_some())
	}

	fn set_busy(&mut self, busy: Option<Arc<AtomicBool>>) {
		let marker = context::runtime_dir().join("local-ai-studio-busy");
		if busy.is_some() {
			let _ = std::fs::write(&marker, "");
		} else {
			let _ = std::fs::remove_file(&marker);
		}
		self.busy = busy;
	}

	fn enable_terminal_modes() -> std::io::Result<()> {
		execute!(
			std::io::stdout(),
			EnableBracketedPaste,
			EnableMouseCapture,
			EnableFocusChange
		)
	}

	fn disable_terminal_modes() {
		let _ = execute!(
			std::io::stdout(),
			DisableBracketedPaste,
			DisableMouseCapture,
			DisableFocusChange
		);
	}

	fn resume_terminal(&mut self, terminal: &mut DefaultTerminal) -> std::io::Result<()> {
		*terminal = ratatui::init();
		Self::enable_terminal_modes()?;
		while event::poll(Duration::ZERO)? {
			let _ = event::read()?;
		}
		self.focused = true;
		self.focused_once = true;
		self.blurred_at = None;
		self.resized_at = None;
		self.redraw = true;
		Ok(())
	}

	fn run(mut self, terminal: &mut DefaultTerminal) -> std::io::Result<()> {
		while !self.quit {
			if self.redraw {
				terminal.clear()?;
				self.redraw = false;
			}
			if let Some((command, answer)) = self.terminal_run.take() {
				if let Some(own) = desktop::own_window() {
					desktop::quiet("wmctrl", &["-ia", &format!("0x{own:08x}")]);
				}
				Self::disable_terminal_modes();
				ratatui::restore();
				let _ = answer.send(Self::run_terminal(&command));
				self.resume_terminal(terminal)?;
			}
			if self.edit_instructions {
				self.edit_instructions = false;
				Self::disable_terminal_modes();
				ratatui::restore();
				let editor = std::env::var("VISUAL")
					.or_else(|_| std::env::var("EDITOR"))
					.ok()
					.filter(|v| !v.trim().is_empty())
					.or_else(|| {
						["nano", "vim", "nvim", "vi"]
							.into_iter()
							.find(|e| tools::has_program(e))
							.map(str::to_string)
					})
					.unwrap_or_else(|| "vi".into());
				let _ = Command::new(editor).arg(settings::instructions_path()).status();
				self.resume_terminal(terminal)?;
				self.flash("instructions saved; they apply from the next message");
			}
			if self.chat_id.is_some()
				&& self
					.chat_saved_at
					.is_none_or(|at| at.elapsed() >= Duration::from_secs(30))
				&& let Err(error) = self.save_chat(false)
			{
				self.flash(format!("Could not save chat history: {error}"));
			}
			if self.tab == 2 {
				self.want_agent_usage();
				if self.stats.wants_limits() {
					self.want_usage();
				}
			}
			// Redraw only when something changed or moves; an idle popup costs next to nothing.
			let animating = self.busy()
				|| self
					.announce
					.as_ref()
					.is_some_and(|(_, _, at)| at.elapsed() < Duration::from_millis(1600))
				|| self
					.flash
					.as_ref()
					.is_some_and(|(_, at)| at.elapsed() < Duration::from_secs(5))
				|| self.agents.lock().unwrap().iter().any(|a| a.status == Status::Working);
			if self.dirty || animating {
				terminal.draw(|frame| ui::draw(frame, &mut self))?;
				self.dirty = false;
			}
			self.settle_blur();
			let wait = if self.blurred_at.is_some() {
				40
			} else if animating {
				80
			} else {
				400
			};
			let mut wait = Duration::from_millis(wait);
			while event::poll(wait)? {
				// A moving pointer sends far more than screens: everything that waits comes before the next draw.
				wait = Duration::ZERO;
				let event = event::read()?;
				if let Event::Mouse(mouse) = event {
					self.dirty |= self.mouse(mouse);
					continue;
				}
				self.dirty = true;
				match event {
					Event::Key(key) if key.kind == KeyEventKind::Press => self.key(key),
					Event::Paste(text) => self.insert(&text.replace("\r\n", "\n").replace('\r', "\n")),
					Event::FocusGained => {
						self.focused = true;
						self.focused_once = true;
						self.blurred_at = None;
						self.prewarm();
						// Anything that ever slipped onto the terminal is painted over.
						self.redraw = true;
					}
					Event::FocusLost => {
						self.focused = false;
						if self.settings.hide_on_blur && self.focused_once {
							self.blurred_at = Some(Instant::now());
						}
					}
					Event::Resize(..) => self.resized_at = Some(Instant::now()),
					_ => {}
				}
			}
			while let Ok(event) = self.rx.try_recv() {
				self.handle(event);
				self.dirty = true;
			}
			if self.tab == 2 && self.loaded_at.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
				self.refresh_loaded();
			}
		}
		Ok(())
	}

	/// Handles the pointer; true when the screen changed.
	fn mouse(&mut self, mouse: MouseEvent) -> bool {
		let at = Position::new(mouse.column, mouse.row);
		if mouse.kind == MouseEventKind::Down(MouseButton::Left)
			&& let Some(tab) = self.tab_spots.iter().position(|spot| spot.contains(at))
		{
			self.open_tab(tab);
			return true;
		}
		match mouse.kind {
			_ if self.tab == 2 => return self.stats.mouse(mouse),
			MouseEventKind::ScrollUp => self.scroll(3),
			MouseEventKind::ScrollDown => self.scroll(-3),
			_ => return false,
		}
		true
	}

	fn open_tab(&mut self, tab: usize) {
		self.tab = tab;
		if tab == 2 {
			self.records = stats::load();
			self.stats.refresh(self.agent_usage.as_deref(), &self.records);
			self.refresh_loaded();
		}
	}

	/// Positive scrolls back in time (up), negative toward the newest output.
	fn scroll(&mut self, lines: i32) {
		let up = |v: u16| v.saturating_add(lines.unsigned_abs() as u16);
		let down = |v: u16| v.saturating_sub(lines.unsigned_abs() as u16);
		match self.tab {
			0 => {
				self.scroll_up = if lines > 0 {
					up(self.scroll_up)
				} else {
					down(self.scroll_up)
				}
			}
			1 => {
				self.agent_scroll = if lines > 0 {
					down(self.agent_scroll)
				} else {
					up(self.agent_scroll)
				}
			}
			_ => {}
		}
	}

	/// While the user is still typing: load the model and cache the system prompt and tools in Ollama, so the
	/// first token of the real question comes from a warm cache. At most every five minutes.
	fn prewarm(&mut self) {
		let Some(endpoint) = self.endpoint.clone() else {
			return;
		};
		if self.busy()
			|| self.models.is_empty()
			|| self.prewarmed.is_some_and(|t| t.elapsed() < Duration::from_secs(300))
		{
			return;
		}
		self.prewarmed = Some(Instant::now());
		let model = if self.settings.model == "auto" {
			ollama::route(&self.models, "").0
		} else {
			self.settings.model.clone()
		};
		let system = json!({ "role": "system", "content": self.system_prompt() });
		let mut toolbox = self.toolbox(&endpoint);
		std::thread::spawn(move || {
			let skills = ollama::skills(&endpoint.base, &model);
			if !skills.tools {
				return;
			}
			toolbox.vision = skills.vision;
			chat::prewarm(&endpoint.base, &model, system, &toolbox);
		});
	}

	fn toolbox(&self, endpoint: &Endpoint) -> Toolbox {
		Toolbox {
			generation: self.generation,
			mode: self.settings.mode,
			base: endpoint.base.clone(),
			model: String::new(),
			search: endpoint.search.clone(),
			vision: false,
			agents: self.agents.clone(),
			tx: self.tx.clone(),
		}
	}

	/// Long conversations keep their shape but drop the bulk of old tool output, so the context stays fast.
	fn compact(&mut self) {
		let keep = self.history.len().saturating_sub(8);
		let mut trimmed = 0;
		for message in self.history.iter_mut().take(keep) {
			let limit = if message["role"] == "tool" { 300 } else { 1500 };
			let content = message["content"].as_str().unwrap_or("");
			if content.chars().count() > limit {
				let short: String = content.chars().take(limit).collect();
				message["content"] = json!(format!("{short} … (trimmed)"));
				trimmed += 1;
			}
		}
		if trimmed > 0 {
			self.messages.push(Message::new(
				Role::Notice,
				"Long conversation: older tool output was trimmed to keep replies fast.",
			));
		}
	}

	/// Runs a command in its own PTY with the TUI out of the way for passwords, SSH auth and keyboard input.
	fn run_terminal(command: &str) -> context::Output {
		use std::io::{BufRead, Write};
		let preview = terminal_command_preview(command);
		let mut out = std::io::stdout();
		let _ = write!(
			out,
			"\n  \x1b[1;36mLocal AI Studio · interactive command\x1b[0m\n\n    \x1b[1m{preview}\x1b[0m\n\n  Use this terminal for SSH authentication, passwords or other input. Ctrl+C cancels.\n\n"
		);
		let _ = out.flush();
		let shell_command = format!("bash -c {}", exec::shell_quote(command));
		let status = Command::new("script")
			.args(["-q", "-e", "-c", &shell_command, "/dev/null"])
			.current_dir(exec::home())
			.status();
		let status = match status {
			Ok(status) => Some(status),
			Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
				let _ = writeln!(out, "\n  `script` is unavailable; running directly in this terminal.");
				let _ = out.flush();
				Command::new("bash")
					.args(["-c", command])
					.current_dir(exec::home())
					.status()
					.ok()
			}
			Err(error) => {
				let _ = writeln!(out, "\n  Could not start the interactive command: {error}");
				None
			}
		};
		let code = status
			.and_then(|s| s.code())
			.map_or("interrupted".to_string(), |c| format!("exit {c}"));
		let _ = write!(out, "\n  \x1b[2m{code} · press Enter to go back to the chat\x1b[0m");
		let _ = out.flush();
		let _ = std::io::stdin().lock().read_line(&mut String::new());
		let result =
			format!("({code})\nThe command's output stayed in the terminal and was not sent back to the assistant.");
		context::Output::text(format!("ran interactively: {preview}"), result)
	}

	fn refresh_loaded(&mut self) {
		self.loaded_at = Some(Instant::now());
		if let Some(base) = self.endpoint.as_ref().map(|e| e.base.clone()) {
			let tx = self.tx.clone();
			std::thread::spawn(move || {
				let _ = tx.send(AppEvent::Loaded(ollama::loaded(&base)));
			});
		}
	}

	fn want_usage(&mut self) {
		if self
			.usage_asked
			.is_none_or(|at| at.elapsed() > Duration::from_secs(120))
		{
			self.usage_asked = Some(Instant::now());
			let tx = self.tx.clone();
			std::thread::spawn(move || {
				let _ = tx.send(AppEvent::Usage(usage::fetch()));
			});
		}
	}

	/// The agents' own logs, read in the background at most once a minute; what every machine last wrote shows first.
	fn want_agent_usage(&mut self) {
		if self
			.agent_usage_asked
			.is_none_or(|at| at.elapsed() > Duration::from_secs(60))
		{
			self.agent_usage_asked = Some(Instant::now());
			let (tx, host, first) = (self.tx.clone(), self.host.clone(), self.agent_usage.is_none());
			std::thread::spawn(move || {
				let saved = agentstats::load();
				if first && !saved.is_empty() {
					let _ = tx.send(AppEvent::AgentUsage(saved));
				}
				let _ = tx.send(AppEvent::AgentUsage(agentstats::scan(&host)));
				if let Some(all) = agentstats::pull(&host) {
					let _ = tx.send(AppEvent::AgentUsage(all));
				}
			});
		}
	}

	fn handle(&mut self, event: AppEvent) {
		match event {
			AppEvent::Status(text) => self.status = text,
			AppEvent::Approval(url) => {
				self.status = "Tailscale wants this connection approved: press Ctrl+A to open the link".into();
				self.approval = Some(url);
			}
			AppEvent::Tunnel(tunnel) => self.session.lock().unwrap().tunnel = Some(tunnel),
			AppEvent::Resolved(Ok(endpoint)) => {
				self.link = Link::Ready;
				self.approval = None;
				self.status = if endpoint.via == "local" {
					"Using this machine's Ollama".into()
				} else {
					format!("Using the models on {}", endpoint.via)
				};
				let (tx, base) = (self.tx.clone(), endpoint.base.clone());
				std::thread::spawn(move || {
					let _ = tx.send(AppEvent::Models(ollama::models(&base)));
				});
				self.session.lock().unwrap().base = Some(endpoint.base.clone());
				self.endpoint = Some(endpoint);
			}
			AppEvent::Resolved(Err(why)) => {
				self.link = Link::Unavailable;
				self.status = why;
			}
			AppEvent::Models(models) => {
				if self.settings.model != "auto" && !models.contains(&self.settings.model) {
					self.settings.model = "auto".into();
				}
				self.models = models;
				self.prewarm();
			}
			AppEvent::Loaded(loaded) => self.loaded = loaded,
			AppEvent::Usage(rows) => self.usage = Some(rows),
			AppEvent::AgentUsage(rows) => {
				self.stats.refresh(Some(&rows), &self.records);
				self.agent_usage = Some(rows);
			}
			AppEvent::Spent(record) => self.record(*record),
			AppEvent::AgentFinished(id) => self.agent_finished(id),
			AppEvent::Confirm(id, question, answer) if id == self.generation => {
				if !self.focused {
					context::notify("Local AI Studio needs your OK", &question);
				}
				self.pending = Some((question, answer));
			}
			AppEvent::Confirm(..) => {}
			AppEvent::TerminalRun(id, command, answer) if id == self.generation => {
				self.terminal_run = Some((command, answer));
			}
			AppEvent::TerminalRun(..) => {}
			AppEvent::Gen(id, event) if id == self.generation => self.generated(event),
			AppEvent::Gen(..) => {}
		}
	}

	fn generated(&mut self, event: Gen) {
		let Some(message) = self.messages.last_mut() else {
			return;
		};
		match event {
			Gen::Routed(model, tier) => {
				message.model = model;
				message.tier = Some(tier);
			}
			Gen::Thinking(text) => {
				message.phase = Phase::Thinking;
				message.thinking.push_str(&text);
			}
			Gen::Capped => message.capped = true,
			Gen::Content(text) => {
				message.phase = Phase::Writing;
				message.text.push_str(&text);
				message.text = chat::after_think(&message.text).to_string();
			}
			Gen::Tool(label) => {
				message.phase = Phase::Working;
				message.tools.push(label);
			}
			Gen::Steered(notes) => {
				let mut next = Message::new(Role::Assistant, "");
				next.model = message.model.clone();
				next.tier = message.tier;
				next.routed = message.routed;
				next.via = message.via.clone();
				self.messages
					.extend(notes.iter().map(|note| Message::new(Role::User, note)));
				self.messages.push(next);
			}
			Gen::Failed(why) => {
				message.error = Some(why);
				self.set_busy(None);
				// Notes the reply never got to go back into the input, so nothing typed is lost.
				let unread = std::mem::take(&mut *self.inbox.lock().unwrap());
				if !unread.is_empty() {
					let mut text = unread.join("\n");
					if !self.input.is_empty() {
						text = format!("{text}\n{}", self.input);
					}
					self.input = text;
					self.cursor = self.input.len();
				}
				// The unanswered prompt leaves the history so the next turn does not see two user messages in a row.
				if self.history.last().is_some_and(|m| m["role"] == "user") {
					self.history.pop();
				}
				if let Err(error) = self.save_chat(false) {
					self.flash(format!("Could not save chat history: {error}"));
				}
			}
			Gen::Done(done) => {
				let done = *done;
				let tok_s = if done.eval_secs > 0.0 {
					done.output_tokens as f64 / done.eval_secs
				} else {
					0.0
				};
				message.meta = Some(Meta {
					first_token: done.first_token,
					think_secs: done.think_secs,
					total: done.total,
					tok_s,
				});
				let summary = done
					.reply
					.lines()
					.find(|l| !l.trim().is_empty())
					.unwrap_or("")
					.to_string();
				self.archive_history.extend(done.history.iter().cloned());
				self.history.extend(done.history);
				self.ctx_tokens = done.prompt_tokens + done.output_tokens;
				self.set_busy(None);
				if !self.focused {
					context::notify("Local AI Studio: reply ready", &summary);
				}
				if let Err(error) = self.save_chat(false) {
					self.flash(format!("Could not save chat history: {error}"));
				}
				// A note that arrived as the reply finished becomes the next question.
				let unread = std::mem::take(&mut *self.inbox.lock().unwrap());
				if !unread.is_empty() {
					self.submit(unread.join("\n"));
				}
			}
		}
	}

	fn start_chat_archive(&mut self) {
		if self.chat_id.is_some() {
			return;
		}
		let now = Timestamp::now();
		let host: String = self
			.host
			.chars()
			.map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' })
			.collect();
		self.chat_id = Some(format!(
			"{}-{}-{}",
			host,
			now.strftime("%Y%m%dT%H%M%S%.9fZ"),
			std::process::id()
		));
		self.chat_started = Some(now.to_string());
		self.chat_saved_at = None;
	}

	/// Atomically update this conversation's compressed snapshot in the history directory.
	fn save_chat(&mut self, complete: bool) -> std::io::Result<()> {
		let Some(id) = self.chat_id.clone() else { return Ok(()) };
		if self.messages.is_empty() {
			return Ok(());
		}
		// Throttle retries after filesystem errors too; the next periodic checkpoint retries in 30 seconds.
		self.chat_saved_at = Some(Instant::now());
		let dir = settings::history_dir();
		fs::create_dir_all(&dir)?;
		#[cfg(unix)]
		{
			use std::os::unix::fs::PermissionsExt;
			fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
		}
		let path = dir.join(format!("{id}.json.gz"));
		let temp = dir.join(format!(".{id}.{}.tmp", std::process::id()));
		let mut options = OpenOptions::new();
		options.write(true).create(true).truncate(true);
		#[cfg(unix)]
		{
			use std::os::unix::fs::OpenOptionsExt;
			options.mode(0o600);
		}
		let file = options.open(&temp)?;
		let messages: Vec<Value> = self
			.messages
			.iter()
			.map(|message| {
				let role = match message.role {
					Role::User => "user",
					Role::Assistant => "assistant",
					Role::Notice => "notice",
				};
				let tier = message.tier.map(|tier| match tier {
					Tier::Fast => "fast",
					Tier::Deep => "deep",
				});
				json!({
					"role": role,
					"text": message.text,
					"thinking": message.thinking,
					"model": message.model,
					"tier": tier,
					"routed": message.routed,
					"capped": message.capped,
					"via": message.via,
					"tools": message.tools,
					"error": message.error,
					"elapsed_ms": message.started.elapsed().as_millis(),
					"metrics": message.meta.as_ref().map(|meta| json!({
						"first_token_seconds": meta.first_token,
						"thinking_seconds": meta.think_secs,
						"total_seconds": meta.total,
						"tokens_per_second": meta.tok_s,
					})),
				})
			})
			.collect();
		let archive = json!({
			"format": "local-ai-studio-chat-v1",
			"chat_id": id,
			"host": self.host,
			"created_at": self.chat_started,
			"updated_at": Timestamp::now().to_string(),
			"complete": complete,
			"settings": {
				"model": self.settings.model,
				"mode": self.settings.mode.name(),
				"thinking_enabled": self.settings.think,
			},
			"messages": messages,
			"model_history": self.archive_history,
		});
		let mut encoder = GzEncoder::new(file, Compression::default());
		serde_json::to_writer(&mut encoder, &archive).map_err(std::io::Error::other)?;
		let file = encoder.finish()?;
		file.sync_all()?;
		fs::rename(temp, path)?;
		self.chat_saved_at = Some(Instant::now());
		Ok(())
	}

	fn record(&mut self, mut record: stats::Record) {
		record.ts = Timestamp::now().as_second();
		record.host = self.host.clone();
		if let Err(e) = stats::append(&record) {
			self.messages
				.push(Message::new(Role::Notice, &format!("Could not save stats: {e}")));
		}
		self.records.push(record);
		self.stats.refresh(self.agent_usage.as_deref(), &self.records);
	}

	fn agent_finished(&mut self, id: usize) {
		let (line, record, review) = {
			let list = self.agents.lock().unwrap();
			let Some(agent) = list.get(id - 1) else {
				return;
			};
			let line = match &agent.status {
				Status::Review => format!(
					"Agent #{id} has a plan with {} moves ready (Agents tab).",
					agent.plan.len()
				),
				Status::Done => format!("Agent #{id} finished: its report is in the Agents tab."),
				Status::Stopped => format!("Agent #{id} was stopped."),
				Status::Failed(why) => format!("Agent #{id} failed: {why}"),
				_ => return,
			};
			let record = stats::Record {
				kind: "agent".into(),
				model: agent.model.clone(),
				via: self.via().to_string(),
				total_ms: agent
					.finished
					.unwrap_or_else(Instant::now)
					.duration_since(agent.started)
					.as_millis() as u64,
				steps: agent.log.len() as u64,
				..Default::default()
			};
			(line, record, agent.status == Status::Review)
		};
		self.messages.push(Message::new(Role::Notice, &line));
		if !self.focused {
			context::notify("Local AI Studio: agent finished", &line);
		}
		self.record(record);
		// Automatic mode applies plans itself; they stay undoable with u in the Agents tab.
		if review && matches!(self.settings.mode, Mode::Auto | Mode::FreeForAll) {
			self.apply_agent(id);
		}
	}

	fn apply_agent(&mut self, id: usize) {
		if self.settings.mode == Mode::Sandbox {
			self.flash("sandbox mode: plans can be read but not applied");
			return;
		}
		let result = agents::apply(&self.agents, id);
		let moved = match self.agents.lock().unwrap().get(id - 1).map(|a| a.status.clone()) {
			Some(Status::Applied(n)) => n as u64,
			_ => 0,
		};
		if moved > 0 {
			self.record(stats::Record {
				kind: "apply".into(),
				files_moved: moved,
				..Default::default()
			});
			self.messages.push(Message::new(
				Role::Notice,
				&format!("Agent #{id}: {result} (u in the Agents tab undoes it)"),
			));
		}
		self.flash(result);
	}

	fn announce(&mut self, title: impl Into<String>, detail: impl Into<String>) {
		self.announce = Some((title.into(), detail.into(), Instant::now()));
	}

	fn flash(&mut self, text: impl Into<String>) {
		self.flash = Some((text.into(), Instant::now()));
	}

	fn transcript(&self) -> String {
		let mut out = String::new();
		for m in &self.messages {
			match m.role {
				Role::User => out += &format!("> {}\n\n", m.text),
				Role::Assistant => out += &format!("[{}]\n{}\n\n", m.model, m.text),
				Role::Notice => out += &format!("({})\n\n", m.text),
			}
		}
		out
	}

	/// The last reply's last code block, else the whole reply; with `all`, the whole conversation.
	fn copy_last(&mut self, all: bool) {
		if all {
			let ok = context::copy(&self.transcript());
			self.flash(if ok {
				"copied the whole conversation"
			} else {
				"copying failed (is xclip installed?)"
			});
			return;
		}
		let Some(text) = self
			.messages
			.iter()
			.rev()
			.find(|m| matches!(m.role, Role::Assistant))
			.map(|m| m.text.clone())
		else {
			return;
		};
		let parts: Vec<&str> = text.split("```").collect();
		// Text splits into prose, code, prose, code, ...: the last code part is the last odd index.
		let code = (parts.len() >= 3).then(|| {
			let last_odd = if parts.len().is_multiple_of(2) {
				parts.len() - 3
			} else {
				parts.len() - 2
			};
			let inner = parts[last_odd];
			inner
				.split_once('\n')
				.map_or(inner, |(_, body)| body)
				.trim_end()
				.to_string()
		});
		let what = if code.is_some() { "code block" } else { "reply" };
		if context::copy(code.as_deref().unwrap_or(&text)) {
			self.flash(format!("copied the last {what}"));
		} else {
			self.flash("copying failed (is xclip installed?)");
		}
	}

	fn system_prompt(&self) -> String {
		// Day precision only: a prompt that changes every minute would defeat Ollama's prompt cache.
		let date = jiff::ZonedDateTime::now().strftime("%A %Y-%m-%d");
		let host = &self.host;
		let env_desc = detect_environment();
		let cfg = config::load();
		let mode = match self.settings.mode {
			Mode::Manual => "Manual mode: actions that change something wait for the user's OK, so propose them through your tools anyway.".to_string(),
			Mode::Auto => "Automatic mode: act freely and do what is asked; only dangerous actions (deleting, sudo, killing processes, closing windows, reading secrets) ask the user first.".to_string(),
			Mode::FreeForAll => "Free for all mode: do what the user asks without asking for approval, including risky changes. Sudo still prompts the user for the operating-system password in the terminal.".to_string(),
			Mode::Sandbox => format!(
				"Sandbox mode: your commands and code run isolated, with the real files read-only and no network; only {} is writable. Nothing you do can change the real system.",
				exec::scratch().display()
			),
		};
		let web = if self.has_search() {
			"web_search finds pages, fetch_page reads one in full."
		} else {
			"There is no web search right now; fetch_page still reads pages you know the address of."
		};
		let app = if tools::has_program("app-text") {
			"read_app (the exact text in any program's window: a browser page, dialog, file manager, settings),"
		} else {
			""
		};
		let tracker = if tools::has_program("tracker") {
			"tracker (projects and todos), "
		} else {
			""
		};
		let remotes = if cfg.remote_hosts.is_empty() {
			String::new()
		} else {
			let names: Vec<&str> = cfg.remote_hosts.iter().map(|h| h.name.as_str()).collect();
			format!("run_remote for configured hosts ({}); ", names.join(", "))
		};
		let instructions = settings::instructions();
		let facts = settings::memory();
		let memory = if facts.is_empty() {
			"(nothing yet)".to_string()
		} else {
			facts.iter().map(|f| format!("- {f}")).collect::<Vec<_>>().join("\n")
		};
		format!(
			"You are Local AI Studio, an assistant with hands on the user's computer {host} ({env_desc}). Today is {date}; run date for the time.\n\
			{mode}\n\
			Which tool for what (take the most specific one):\n\
			- \"This\", their screen or what they are doing: view_screen (the window they were in when they opened this chat, with OCR text), \
			read_selection (highlighted or copied text), {app} read_terminal (any tmux pane, minimized too; list_terminals first).\n\
			- Files: find_files by name, search_text by content, read_file (text and PDFs), view_image; write_file and edit_file change them, with a backup.\n\
			- Doing things on {host}: run_command (bash), run_code (python, bash, node, lua) for logic and data, launch (apps, files, URLs), \
			window (focus, maximize, snap, move between monitors; list_windows first), gui (keys, typing and clicks in apps without a command line), \
			type_in_terminal.\n\
			- Quick answers: calculate for any arithmetic, percentages or date maths (never compute in your head); dictionary for word meanings \
			and Japanese words (readings, JLPT level); system_status for speed, memory, disk space, temperatures and battery; media for what is \
			playing, pause, skip and volume.\n\
			- The web: {web} Weather: fetch_page https://wttr.in/<city>?format=3.\n\
			- Utilities: {tracker}remind (a notification later: timers, \"remind me at\"), set_clipboard (text for them to paste), \
			remember and forget (your memory).\n\
			- Other machines: {remotes}ssh -o BatchMode=yes user@host 'command' through run_command.\n\
			- start_agent only for long jobs over many files.\n\
			How to work:\n\
			- Do the work yourself. Never tell the user to run a command, open a file or check something you can do with your tools: do it, then report.\n\
			- Keep going until the task is done. Check results; when something fails, find out why and try another way. Ask only for information only the user has.\n\
			- Independent look-ups go in the same turn; they run at the same time.\n\
			- After changing something, confirm it worked (read the file back, check the exit status, look at the window).\n\
			- When a tool fails, read its error and change the approach; never repeat the same call unchanged.\n\
			- The user can write while you work; those messages start with (Added while you were working). They are corrections or more \
			context for the current task: adjust right away, and the newest instruction wins.\n\
			- Use xdg-user-dir NAME to locate standard user directories when needed.\n\
			- Efficient commands: use rg -n for text and rg --files or fd -i NAME for filenames; avoid recursive grep/find and broad disk scans. \
			  Scope searches to the relevant folder and limit results (for example rg -n -m 3 ... | head -100). read_file reads text files and PDFs.\n\
			- Finding programs: check PATH with command -v; user-installed binaries are often in ~/.local/bin.\n\
			- Think tersely: short notes, not essays.\n\
			- Answer in terminal-friendly Markdown: short paragraphs, lists, tables, fenced code with a language tag. No LaTeX: write math with Unicode (∫ x⁻¹ dx = ln|x| + C).\n\
			\nThe user's own instructions:\n{instructions}\n\
			\nMemory guidance: remember only durable preferences and facts that will help in later conversations. Save them when the user asks, \
			or when a stable preference or fact is clearly repeated; do not save one-off task details or sensitive information. If a saved fact \
			is outdated or contradicted, remove it with forget before saving the current one. Memory is bounded and older facts are pruned first.\n\
			\nWhat you remember from earlier conversations (keep it right with remember and forget):\n{memory}"
		)
	}

	/// Enter: a new question, or while a reply runs, a note it reads at its next step.
	fn send(&mut self) {
		let prompt = self.input.trim().to_string();
		if prompt.is_empty() {
			return;
		}
		self.sent.push(prompt.clone());
		self.recall = None;
		self.input.clear();
		self.cursor = 0;
		self.scroll_up = 0;
		if self.busy() {
			self.inbox.lock().unwrap().push(prompt);
		} else {
			self.submit(prompt);
		}
	}

	fn submit(&mut self, prompt: String) {
		self.start_chat_archive();
		self.messages.push(Message::new(Role::User, &prompt));
		self.archive_history.push(json!({ "role": "user", "content": prompt }));
		let Some(endpoint) = self.endpoint.clone() else {
			let why = match self.link {
				Link::Connecting => "Still looking for a model, try again in a moment.".to_string(),
				_ => format!("{} Ctrl+R retries.", self.status),
			};
			self.messages.push(Message::new(Role::Notice, &why));
			if let Err(error) = self.save_chat(false) {
				self.flash(format!("Could not save chat history: {error}"));
			}
			return;
		};
		let mut reply = Message::new(Role::Assistant, "");
		reply.model = if self.settings.model == "auto" {
			"choosing a model".into()
		} else {
			self.settings.model.clone()
		};
		reply.routed = self.settings.model == "auto";
		reply.via = endpoint.via.clone();
		self.messages.push(reply);
		let active_model = if self.settings.model == "auto" {
			ollama::route(&self.models, &prompt).0
		} else {
			self.settings.model.clone()
		};
		if self.ctx_tokens > (ollama::ctx_limit(&active_model) * 7 / 10).min(60_000) {
			self.compact();
		}
		self.history.push(json!({ "role": "user", "content": prompt }));
		if let Err(error) = self.save_chat(false) {
			self.flash(format!("Could not save chat history: {error}"));
		}
		let mut messages = vec![json!({ "role": "system", "content": self.system_prompt() })];
		messages.extend(self.history.iter().cloned());
		let cancel = Arc::new(AtomicBool::new(false));
		self.set_busy(Some(cancel.clone()));
		self.inbox = Arc::default();
		self.generation += 1;
		let request = chat::Request {
			id: self.generation,
			endpoint: endpoint.clone(),
			model: self.settings.model.clone(),
			models: self.models.clone(),
			think: self.settings.think,
			prompt,
			messages,
			toolbox: self.toolbox(&endpoint),
			cancel,
			inbox: self.inbox.clone(),
			tx: self.tx.clone(),
		};
		std::thread::spawn(move || chat::reply(request));
	}

	/// Stops at once: the worker notices the flag at its next chunk, and its late events carry a stale id.
	fn stop(&mut self) {
		// Dropping the answer channel makes a waiting tool see "no".
		self.pending = None;
		if let Some(cancel) = &self.busy {
			cancel.store(true, Ordering::Relaxed);
		}
		self.generated(Gen::Failed("Stopped.".into()));
		self.generation += 1;
	}

	fn insert(&mut self, text: &str) {
		self.input.insert_str(self.cursor, text);
		self.cursor += text.len();
	}

	fn prev_boundary(&self) -> usize {
		previous_grapheme_boundary(&self.input, self.cursor)
	}

	fn next_boundary(&self) -> usize {
		next_grapheme_boundary(&self.input, self.cursor)
	}

	/// Focus loss is judged a moment later, because resizing looks like it too: xfwm4 grabs the keyboard while it
	/// moves or resizes a window (the window stays the active one), and Steam takes focus whenever such a grab starts.
	/// A real switch to another window hides the popup; one that came with a resize gets focus handed back.
	fn settle_blur(&mut self) {
		let Some(at) = self.blurred_at else {
			return;
		};
		let resizing = self
			.resized_at
			.is_some_and(|r| r.elapsed() < Duration::from_millis(1500));
		if self.focused || at.elapsed() < Duration::from_millis(300) || resizing {
			if self.focused {
				self.blurred_at = None;
			}
			return;
		}
		self.blurred_at = None;
		let own = desktop::own_window();
		if desktop::active_window() == own {
			return;
		}
		match own {
			Some(id) if self.resized_at.is_some_and(|r| r > at) => {
				desktop::quiet("xdotool", &["windowactivate", &id.to_string()])
			}
			_ => Self::hide(),
		}
	}

	fn hide() {
		if let Some(id) = desktop::own_window() {
			desktop::quiet("xdotool", &["windowminimize", &id.to_string()]);
		}
	}

	fn model_options(&self) -> Vec<String> {
		std::iter::once("auto".to_string())
			.chain(self.models.iter().cloned())
			.collect()
	}

	fn agent_key(&mut self, code: KeyCode) {
		let count = self.agents.lock().unwrap().len();
		let id = self.agent_sel + 1;
		match code {
			KeyCode::Up => {
				self.agent_sel = self.agent_sel.saturating_sub(1);
				self.agent_scroll = 0;
			}
			KeyCode::Down => {
				self.agent_sel = (self.agent_sel + 1).min(count.saturating_sub(1));
				self.agent_scroll = 0;
			}
			KeyCode::Enter if id <= count => self.apply_agent(id),
			KeyCode::Char('d') if id <= count => agents::discard(&self.agents, id),
			KeyCode::Char('u') if id <= count => {
				let result = agents::undo(&self.agents, id);
				self.flash(result);
			}
			KeyCode::Char('x') if id <= count => agents::stop(&self.agents, id),
			_ => {}
		}
	}

	fn key(&mut self, key: KeyEvent) {
		let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
		let alt = key.modifiers.contains(KeyModifiers::ALT);
		if let Some((question, answer)) = self.pending.take() {
			match key.code {
				KeyCode::Char('y') | KeyCode::Char('Y') => {
					let _ = answer.send(true);
				}
				KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
					let _ = answer.send(false);
				}
				_ => self.pending = Some((question, answer)),
			}
			return;
		}
		match key.code {
			KeyCode::Char('q') if ctrl => self.quit = true,
			KeyCode::Char('c') if ctrl => {
				if self.busy() {
					self.stop();
				} else {
					self.quit = true;
				}
			}
			KeyCode::Esc => {
				if self.busy() {
					self.stop();
				} else {
					Self::hide();
				}
			}
			KeyCode::Tab => self.open_tab((self.tab + 1) % 3),
			KeyCode::BackTab => self.open_tab((self.tab + 2) % 3),
			KeyCode::F(2) => {
				self.settings.mode = self.settings.mode.next();
				settings::save(&self.settings);
				let detail = match self.settings.mode {
					Mode::Manual => "asks before anything that changes your system",
					Mode::Auto => "does the work; only risky actions ask",
					Mode::FreeForAll => "runs requested actions without approval",
					Mode::Sandbox => "commands and code run jailed; your files are read-only",
				};
				self.announce(format!("{} mode", self.settings.mode.name()), detail);
			}
			KeyCode::Char('t') if ctrl => {
				self.settings.think = !self.settings.think;
				settings::save(&self.settings);
				let state = if self.settings.think {
					"thinking on"
				} else {
					"thinking off"
				};
				self.announce(
					state,
					if self.settings.think {
						"brief notes, capped per reply"
					} else {
						"answers straight away"
					},
				);
			}
			KeyCode::Char('o') if ctrl && !self.busy() => {
				let options = self.model_options();
				let next = options
					.iter()
					.position(|m| *m == self.settings.model)
					.map_or(0, |i| (i + 1) % options.len());
				self.settings.model = options[next].clone();
				settings::save(&self.settings);
				let detail = if self.settings.model == "auto" {
					"fast or deep model per request"
				} else {
					"used for every request"
				};
				self.announce(self.settings.model.clone(), detail);
			}
			KeyCode::Char('p') if ctrl => self.edit_instructions = true,
			KeyCode::Char('y') if ctrl => self.copy_last(false),
			KeyCode::Char('y') if alt => self.copy_last(true),
			KeyCode::Char('e') if ctrl => {
				if let Some(message) = self
					.messages
					.iter_mut()
					.rev()
					.find(|m| matches!(m.role, Role::Assistant))
				{
					message.expanded = !message.expanded;
				}
			}
			KeyCode::Char('l') if ctrl && !self.busy() => {
				if let Err(error) = self.save_chat(true) {
					self.flash(format!("Could not finish chat archive: {error}"));
				}
				self.messages.clear();
				self.history.clear();
				self.archive_history.clear();
				self.chat_id = None;
				self.chat_started = None;
				self.chat_saved_at = None;
				self.scroll_up = 0;
				self.ctx_tokens = 0;
			}
			KeyCode::Char('r') if ctrl && !matches!(self.link, Link::Ready) => {
				self.link = Link::Connecting;
				self.status = "Looking for a local model…".into();
				self.connect();
			}
			KeyCode::Char('a') if ctrl => {
				if let Some(url) = &self.approval {
					context::open_url(url);
				}
			}
			_ if self.tab == 2 => match key.code {
				KeyCode::Char('r') => (self.agent_usage_asked, self.usage_asked) = (None, None),
				_ if !ctrl && !alt => _ = self.stats.key(key.code),
				_ => {}
			},
			KeyCode::PageUp => self.scroll(10),
			KeyCode::PageDown => self.scroll(-10),
			_ if self.tab == 1 => self.agent_key(key.code),
			KeyCode::Enter if alt => self.insert("\n"),
			KeyCode::Enter => self.send(),
			KeyCode::Char('u') if ctrl => {
				self.input.clear();
				self.cursor = 0;
			}
			KeyCode::Char('w') if ctrl => {
				let start = self.input[..self.cursor]
					.trim_end()
					.rfind(char::is_whitespace)
					.map_or(0, |i| i + 1);
				self.input.replace_range(start..self.cursor, "");
				self.cursor = start;
			}
			KeyCode::Char(c) if !ctrl && !alt => self.insert(c.encode_utf8(&mut [0; 4])),
			KeyCode::Backspace if self.cursor > 0 => {
				let start = self.prev_boundary();
				self.input.replace_range(start..self.cursor, "");
				self.cursor = start;
			}
			KeyCode::Delete if self.cursor < self.input.len() => {
				let end = self.next_boundary();
				self.input.replace_range(self.cursor..end, "");
			}
			KeyCode::Left => self.cursor = self.prev_boundary(),
			KeyCode::Right => self.cursor = self.next_boundary(),
			KeyCode::Home => self.cursor = 0,
			KeyCode::End => self.cursor = self.input.len(),
			KeyCode::Up if (self.input.is_empty() || self.recall.is_some()) && !self.sent.is_empty() => {
				let index = self.recall.map_or(self.sent.len() - 1, |i| i.saturating_sub(1));
				self.recall = Some(index);
				self.input = self.sent[index].clone();
				self.cursor = self.input.len();
			}
			KeyCode::Down if self.recall.is_some() => {
				let index = self.recall.unwrap_or(0) + 1;
				if index < self.sent.len() {
					self.recall = Some(index);
					self.input = self.sent[index].clone();
				} else {
					self.recall = None;
					self.input.clear();
				}
				self.cursor = self.input.len();
			}
			_ => {}
		}
	}
}

/// The cursor always moves over a whole grapheme, such as a combining accent or a joined emoji.
fn previous_grapheme_boundary(text: &str, cursor: usize) -> usize {
	text[..cursor]
		.grapheme_indices(true)
		.next_back()
		.map_or(0, |(index, _)| index)
}

fn next_grapheme_boundary(text: &str, cursor: usize) -> usize {
	text[cursor..]
		.graphemes(true)
		.next()
		.map_or(cursor, |grapheme| cursor + grapheme.len())
}

fn strip_terminal_controls(text: &str) -> String {
	let mut chars = text.chars().peekable();
	let mut clean = String::with_capacity(text.len());
	while let Some(c) = chars.next() {
		if c == '\x1b' {
			match chars.next() {
				Some('[') => {
					for part in chars.by_ref() {
						if ('@'..='~').contains(&part) {
							break;
						}
					}
				}
				Some(']' | 'P' | 'X' | '^' | '_') => {
					let mut escaped = false;
					for part in chars.by_ref() {
						if part == '\x07' || (escaped && part == '\\') {
							break;
						}
						escaped = part == '\x1b';
					}
				}
				Some(_) | None => {}
			}
		} else if c == '\r' {
			if chars.peek() == Some(&'\n') {
				chars.next();
			}
			clean.push('\n');
		} else if !c.is_control() || matches!(c, '\n' | '\t') {
			clean.push(c);
		}
	}
	clean
}

fn terminal_command_preview(command: &str) -> String {
	let compact = strip_terminal_controls(command)
		.split_whitespace()
		.collect::<Vec<_>>()
		.join(" ");
	let mut chars = compact.chars();
	let preview: String = chars.by_ref().take(140).collect();
	if chars.next().is_some() {
		format!("{preview}…")
	} else if preview.is_empty() {
		"(command)".into()
	} else {
		preview
	}
}

fn detect_environment() -> String {
	let os = std::fs::read_to_string("/etc/os-release")
		.ok()
		.and_then(|text| {
			for key in ["PRETTY_NAME=", "NAME="] {
				if let Some(line) = text.lines().find(|l| l.starts_with(key)) {
					let value = line[key.len()..].trim().trim_matches('"');
					if !value.is_empty() {
						return Some(value.to_string());
					}
				}
			}
			None
		})
		.unwrap_or_else(|| "Linux".into());
	let mut parts = vec![os];
	if let Ok(desktop) = std::env::var("XDG_CURRENT_DESKTOP")
		&& !desktop.trim().is_empty()
	{
		parts.push(desktop.trim().to_string());
	}
	let shell = std::env::var("SHELL")
		.ok()
		.and_then(|s| s.rsplit('/').next().map(str::to_string))
		.filter(|s| !s.is_empty())
		.unwrap_or_else(|| "bash".into());
	parts.push(shell);
	parts.join(", ")
}

fn main() -> std::io::Result<()> {
	match std::env::args().nth(1).as_deref() {
		Some("--help" | "-h") => {
			println!("local-ai-studio {}", env!("CARGO_PKG_VERSION"));
			println!("Popup TUI assistant for local Ollama models.");
			println!();
			println!("Usage: local-ai-studio [--help | --version]");
			println!("Config: {}", config::path().display());
			return Ok(());
		}
		Some("--version" | "-V") => {
			println!("local-ai-studio {}", env!("CARGO_PKG_VERSION"));
			return Ok(());
		}
		Some(other) => {
			eprintln!("Unknown argument: {other} (run local-ai-studio --help)");
			std::process::exit(2);
		}
		None => {}
	}
	// A crash must not leave the terminal reporting the mouse.
	let hook = std::panic::take_hook();
	std::panic::set_hook(Box::new(move |info| {
		App::disable_terminal_modes();
		hook(info);
	}));
	let mut terminal = ratatui::init();
	App::enable_terminal_modes()?;
	let result = App::new().run(&mut terminal);
	App::disable_terminal_modes();
	ratatui::restore();
	result
}

#[cfg(test)]
mod tests {
	use super::{
		next_grapheme_boundary, previous_grapheme_boundary, strip_terminal_controls, terminal_command_preview,
	};

	#[test]
	fn cursor_moves_by_whole_graphemes() {
		let family = "👨‍👩‍👧‍👦";
		let text = format!("a{family}e\u{301}b");
		let after_family = 1 + family.len();
		let after_accent = after_family + "e\u{301}".len();

		assert_eq!(previous_grapheme_boundary(&text, after_family), 1);
		assert_eq!(next_grapheme_boundary(&text, 1), after_family);
		assert_eq!(previous_grapheme_boundary(&text, after_accent), after_family);
		assert_eq!(next_grapheme_boundary(&text, after_family), after_accent);
	}

	#[test]
	fn terminal_transcripts_drop_escape_sequences_and_normalize_newlines() {
		assert_eq!(
			strip_terminal_controls("\x1b[31mred\x1b[0m\r\n\x1b]0;title\x07next"),
			"red\nnext"
		);
	}

	#[test]
	fn terminal_command_preview_is_single_line_and_bounded() {
		assert_eq!(terminal_command_preview("ssh user@host\n\x1b[31m"), "ssh user@host");
		assert_eq!(terminal_command_preview(" "), "(command)");
		assert!(terminal_command_preview(&"x".repeat(200)).ends_with('…'));
	}
}
