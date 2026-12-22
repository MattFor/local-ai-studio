//! ai-hub: the menu behind a bare `ai`. One place to switch Ollama and optional configured services on and off,
//! open Local AI Studio and installed coding agent CLIs, and watch services, models, stats, todos and logs.
//! Nothing animates; keys act at once. Every action goes through ai-cli (or the program itself), so the shell and
//! the hub share one implementation.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use chrono::{Local, TimeZone};
use local_ai_studio::clis::{self, Cli};
use local_ai_studio::config::{self, Config};
use local_ai_studio::explorer::{self, Live, Stats};
use local_ai_studio::{agentstats, http, stats, statsview, usage};
use ratatui::DefaultTerminal;
use ratatui::Frame;
use ratatui::crossterm::event::{
	self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
	MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::layout::{Alignment, Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, BorderType, Clear, Padding, Paragraph, Wrap};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const BLUE: Color = Color::Rgb(86, 156, 214);
const TEAL: Color = Color::Rgb(78, 201, 176);
const YELLOW: Color = Color::Rgb(220, 220, 170);
const ORANGE: Color = Color::Rgb(206, 145, 120);
const GREEN: Color = Color::Rgb(106, 200, 120);
const PURPLE: Color = Color::Rgb(197, 134, 192);
const RED: Color = Color::Rgb(244, 71, 71);
const TEXT: Color = Color::Rgb(212, 212, 212);
const GRAY: Color = Color::Rgb(128, 128, 128);
const DIM: Color = Color::Rgb(70, 70, 70);
const WHITE: Color = Color::Rgb(255, 255, 255);
const SELECT_BG: Color = Color::Rgb(40, 40, 52);
const CHIP_BG: Color = Color::Rgb(44, 44, 56);
const KEY_BG: Color = Color::Rgb(70, 70, 92);
const TRACK: Color = Color::Rgb(45, 45, 50);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Panel {
	Status,
	Stats,
	Models,
	Todos,
	Logs,
	Help,
}

#[derive(Clone)]
enum Action {
	Toggle,
	/// A program that takes over the terminal; the hub comes back when it exits.
	Run(String, Vec<String>),
	/// Run a command and keep its output in the hub's styled terminal view.
	RunView(String, Vec<String>),
	/// Run a command and keep its output on screen until Enter.
	RunPaused(String, Vec<String>),
	/// Fire and forget (popups, browser tabs).
	Detach(String, Vec<String>),
	Show(Panel),
}

/// What an item needs before it can work, checked live on its card.
#[derive(Clone)]
enum Need {
	Service(String),
	Program(String),
}

#[derive(Clone)]
struct Item {
	key: char,
	title: String,
	about: String,
	action: Action,
	needs: Vec<Need>,
	/// The AI app it starts, whose plan limits its card shows.
	cli: Option<&'static Cli>,
	/// The first item of a group gets a rule above it.
	group: bool,
	/// Tag identifying special card renderers (`studio`, `local`, `webapp`, `remote`).
	kind: &'static str,
}

fn item(
	key: char,
	title: impl Into<String>,
	about: impl Into<String>,
	action: Action,
	needs: Vec<Need>,
	kind: &'static str,
) -> Item {
	Item {
		key,
		title: title.into(),
		about: about.into(),
		action,
		needs,
		cli: None,
		group: false,
		kind,
	}
}

fn sv(args: &[&str]) -> Vec<String> {
	args.iter().map(|s| (*s).to_string()).collect()
}

/// The menu: core local AI items, every installed coding agent CLI, optional configured items, and panels.
fn items(cfg: &Config) -> Vec<Item> {
	let toggle_about = if cfg.compose.is_some() || cfg.web_app.is_some() {
		"Start or stop Ollama and the configured local AI services together."
	} else {
		"Start or stop Ollama."
	};
	let mut items = vec![
		item('o', "AI on / off", toggle_about, Action::Toggle, vec![], ""),
		Item {
			group: true,
			..item(
				'w',
				"Studio popup",
				"Local AI Studio in its popup window: chat, tools, agents and stats.",
				Action::Detach("ai-cli".into(), sv(&["studio"])),
				vec![Need::Program("local-ai-studio".into()), Need::Service("ollama".into())],
				"studio",
			)
		},
		item(
			'c',
			"Studio here",
			"Local AI Studio inside this terminal. Ctrl+Q brings you back here.",
			Action::Run("local-ai-studio".into(), vec![]),
			vec![Need::Program("local-ai-studio".into()), Need::Service("ollama".into())],
			"studio",
		),
	];
	if on_path("interpreter") {
		items.push(item(
			'a',
			"Local agent",
			"Open Interpreter on the local model: it runs code on this computer, each block after your OK.",
			Action::Run("ai-cli".into(), sv(&["local"])),
			vec![Need::Service("ollama".into()), Need::Program("interpreter".into())],
			"local",
		));
	}
	items.push(item(
		'h',
		"Model chat",
		"Plain chat with a local model (ollama run).",
		Action::Run("ai-cli".into(), sv(&["chat"])),
		vec![Need::Service("ollama".into())],
		"local",
	));
	if on_path("whatisit") {
		items.push(item(
			'x',
			"Shell command",
			"Describe a shell command in plain English and get it (whatisit).",
			Action::RunView("ai-cli".into(), sv(&["shell"])),
			vec![Need::Service("ollama".into()), Need::Program("whatisit".into())],
			"local",
		));
	}
	for (n, (cli, _)) in clis::installed().into_iter().enumerate() {
		items.push(Item {
			key: char::from_digit(n as u32 + 1, 10).filter(|_| n < 9).unwrap_or(' '),
			title: cli.name.into(),
			about: cli.about.into(),
			action: Action::Run("ai-cli".into(), vec![cli.id.into()]),
			needs: vec![],
			cli: Some(cli),
			group: n == 0,
			kind: "",
		});
	}
	let mut custom_group = true;
	for custom in &cfg.menu_items {
		let Some((program, rest)) = custom.command.split_first() else {
			continue;
		};
		let args = rest.to_vec();
		let action = match custom.mode.as_deref() {
			Some("paused") => Action::RunPaused(program.clone(), args),
			Some("detach") => Action::Detach(program.clone(), args),
			_ => Action::Run(program.clone(), args),
		};
		let mut entry = item(
			custom.key.unwrap_or(' '),
			custom.title.clone(),
			custom.about.clone(),
			action,
			vec![Need::Program(program.clone())],
			"",
		);
		if custom_group {
			entry.group = true;
			custom_group = false;
		}
		items.push(entry);
	}
	let mut extras_group = true;
	if let Some(app) = &cfg.web_app {
		let mut entry = item(
			'd',
			app.name.clone(),
			format!("Open {} in the browser.", app.name),
			Action::Detach("ai-cli".into(), sv(&["webapp"])),
			vec![Need::Service("webapp".into())],
			"webapp",
		);
		entry.group = extras_group;
		extras_group = false;
		items.push(entry);
	}
	if on_path("tailscale") {
		let mut entry = item(
			'r',
			"Remote PC",
			"Chat with the models on another Tailscale machine.",
			Action::Run("ai-cli".into(), sv(&["remote"])),
			vec![Need::Service("tailscale".into())],
			"remote",
		);
		entry.group = extras_group;
		items.push(entry);
	}
	items.push(Item {
		group: true,
		..item('s', "Stats", "", Action::Show(Panel::Stats), vec![], "")
	});
	items.push(item('m', "Models", "", Action::Show(Panel::Models), vec![], ""));
	if cfg.todo_command.is_some() || on_path("tracker") {
		items.push(item('t', "Todos", "", Action::Show(Panel::Todos), vec![], ""));
	}
	items.push(item('l', "Logs", "", Action::Show(Panel::Logs), vec![], ""));
	items.push(item('?', "Keys", "", Action::Show(Panel::Help), vec![], ""));
	items
}

fn log_sources(cfg: &Config) -> Vec<String> {
	let mut sources = vec!["ollama".to_string()];
	if let Some(app) = cfg.web_app.as_ref().filter(|a| !a.command.is_empty()) {
		sources.push(app.log_stem());
	}
	sources
}

#[derive(Default, Clone)]
struct Snapshot {
	ollama: bool,
	webapp: bool,
	searxng: bool,
	docker: bool,
	docker_writable: bool,
	tailscale: bool,
	/// Other Tailscale machines and whether they are online.
	peers: Vec<(String, bool)>,
	models: Vec<(String, u64)>,
	loaded: Vec<(String, u64, u64)>,
}

impl Snapshot {
	fn on(&self, managed_webapp: bool) -> bool {
		self.ollama && (!managed_webapp || self.webapp)
	}

	fn up(&self, service: &str) -> bool {
		match service {
			"ollama" => self.ollama,
			"webapp" => self.webapp,
			"searxng" => self.searxng,
			"docker" => self.docker,
			_ => self.tailscale,
		}
	}
}

enum Msg {
	Snapshot(Snapshot),
	Line(String),
	Done(bool),
	Flash(String),
	Usage(Vec<usage::Row>),
	Agents(Vec<agentstats::Summary>),
	ShellResult(String, String, bool),
	Text(Panel, usize, Vec<String>),
}

enum ShellView {
	Input(String),
	Running,
	Result(String, String, bool),
}

#[derive(PartialEq)]
enum Busy {
	Idle,
	Starting,
	Stopping,
}

struct Hub {
	cfg: Config,
	items: Vec<Item>,
	log_sources: Vec<String>,
	selected: usize,
	selected_model: Option<String>,
	snapshot: Snapshot,
	busy: Busy,
	activity: Vec<String>,
	log_source: usize,
	text: HashMap<(Panel, usize), Vec<String>>,
	text_asked: Option<(Panel, usize, Instant)>,
	records: Option<(Instant, Vec<stats::Record>)>,
	usage: Option<Vec<usage::Row>>,
	usage_asked: Option<Instant>,
	stats: Stats,
	/// The keys go to the stats instead of the menu.
	inside: bool,
	/// As last drawn: the menu's items, and the panel beside them.
	menu: Vec<(Rect, usize)>,
	panel_area: Rect,
	hover: Option<usize>,
	agents: Option<Vec<agentstats::Summary>>,
	agents_asked: Option<Instant>,
	flash: Option<(String, Instant)>,
	shell: Option<ShellView>,
	host: String,
	quit: bool,
	tx: Sender<Msg>,
	rx: Receiver<Msg>,
}

/// A bare connect, not an HTTP probe: every poll would otherwise add a line to the service's own log.
fn listening(port: u16) -> bool {
	TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(300)).is_ok()
}

fn json(url: &str) -> Value {
	http::json(http::within(Duration::from_secs(10)).get(url).call()).unwrap_or_default()
}

fn quiet_output(program: &str, args: &[String]) -> Option<String> {
	// Some tools wrap output at $COLUMNS; a wide value keeps one entry per line.
	let out = Command::new(program)
		.args(args)
		.env("COLUMNS", "100000")
		.stdin(Stdio::null())
		.stderr(Stdio::null())
		.output()
		.ok()?;
	out.status
		.success()
		.then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

fn on_path(program: &str) -> bool {
	std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

fn installed(ollama_url: &str) -> Vec<(String, u64)> {
	json(&format!("{ollama_url}/api/tags"))["models"]
		.as_array()
		.map(|m| {
			m.iter()
				.filter_map(|m| Some((m["name"].as_str()?.to_string(), m["size"].as_u64().unwrap_or(0))))
				.collect()
		})
		.unwrap_or_default()
}

fn snapshot(cfg: &Config) -> Snapshot {
	let ollama_url = cfg.ollama_url();
	let ollama = listening(config::url_port(&ollama_url));
	let ps = if ollama {
		json(&format!("{ollama_url}/api/ps"))
	} else {
		Value::Null
	};
	let loaded = ps["models"]
		.as_array()
		.map(|m| {
			m.iter()
				.filter_map(|m| {
					Some((
						m["name"].as_str()?.to_string(),
						m["size"].as_u64()?,
						m["size_vram"].as_u64().unwrap_or(0),
					))
				})
				.collect()
		})
		.unwrap_or_default();
	let tailscale = if on_path("tailscale") {
		quiet_output("tailscale", &sv(&["status", "--json"]))
			.and_then(|t| serde_json::from_str::<Value>(&t).ok())
			.filter(|v| v["BackendState"] == "Running")
	} else {
		None
	};
	let peers = tailscale
		.as_ref()
		.and_then(|v| v["Peer"].as_object())
		.map(|p| {
			p.values()
				.filter_map(|p| Some((p["HostName"].as_str()?.to_string(), p["Online"] == true)))
				.collect()
		})
		.unwrap_or_default();
	let (docker, docker_writable) = if cfg.compose.is_some() {
		let writable = UnixStream::connect("/var/run/docker.sock").is_ok();
		let running = writable || quiet_output("pgrep", &sv(&["-x", "dockerd"])).is_some();
		(running, writable)
	} else {
		(false, false)
	};
	let webapp = cfg
		.web_app
		.as_ref()
		.is_some_and(|app| listening(config::url_port(&app.url)));
	let searxng = cfg.search_url().is_some_and(|url| listening(config::url_port(&url)));
	Snapshot {
		ollama,
		webapp,
		searxng,
		docker,
		docker_writable,
		tailscale: tailscale.is_some(),
		peers,
		models: Vec::new(),
		loaded,
	}
}

fn keycap(key: &str) -> Span<'static> {
	Span::styled(
		format!(" {key} "),
		Style::new().fg(WHITE).bg(KEY_BG).add_modifier(Modifier::BOLD),
	)
}

fn chip(text: &str, color: Color) -> Span<'static> {
	Span::styled(format!(" {text} "), Style::new().fg(color).bg(CHIP_BG))
}

/// A labelled row on a card: the label in a fixed dim column, then the value.
fn field(label: &str, mut value: Vec<Span<'static>>) -> Line<'static> {
	value.insert(
		0,
		Span::styled(
			format!("{label:<10}"),
			Style::new().fg(GRAY).add_modifier(Modifier::BOLD),
		),
	);
	Line::from(value)
}

/// A section title with a note on the right edge.
fn section(title: &str, note: String, width: usize, color: Color) -> Line<'static> {
	let pad = width.saturating_sub(UnicodeWidthStr::width(title) + UnicodeWidthStr::width(note.as_str()));
	Line::from(vec![
		Span::styled(title.to_string(), Style::new().fg(color).add_modifier(Modifier::BOLD)),
		Span::raw(" ".repeat(pad)),
		Span::styled(note, Style::new().fg(GRAY)),
	])
}

/// A horizontal bar `cells` wide, drawn in eighths so small values still show.
fn bar(ratio: f64, cells: usize, color: Color) -> Vec<Span<'static>> {
	let eighths = (ratio.clamp(0.0, 1.0) * cells as f64 * 8.0).round() as usize;
	let (full, part) = (eighths / 8, eighths % 8);
	let mut filled = "█".repeat(full);
	if part > 0 {
		filled.push([' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'][part]);
	}
	let used = full + usize::from(part > 0);
	vec![
		Span::styled(filled, Style::new().fg(color).bg(TRACK)),
		Span::styled(" ".repeat(cells.saturating_sub(used)), Style::new().bg(TRACK)),
	]
}

fn usage_color(percent: f64) -> Color {
	if percent >= 90.0 {
		RED
	} else if percent >= 70.0 {
		YELLOW
	} else {
		GREEN
	}
}

impl Hub {
	fn new() -> Self {
		let cfg = config::load();
		let (tx, rx) = channel();
		let poll = tx.clone();
		let poll_cfg = cfg.clone();
		std::thread::spawn(move || {
			let ollama_url = poll_cfg.ollama_url();
			// The installed list barely changes, so it is fetched every tenth round.
			let mut models = Vec::new();
			for round in 0u32.. {
				let mut s = snapshot(&poll_cfg);
				if s.ollama && (round % 10 == 0 || models.is_empty()) {
					models = installed(&ollama_url);
				}
				s.models = models.clone();
				if poll.send(Msg::Snapshot(s)).is_err() {
					break;
				}
				std::thread::sleep(Duration::from_secs(2));
			}
		});
		let menu = items(&cfg);
		let logs = log_sources(&cfg);
		Hub {
			cfg,
			items: menu,
			log_sources: logs,
			selected: 0,
			selected_model: None,
			snapshot: Snapshot::default(),
			busy: Busy::Idle,
			activity: Vec::new(),
			log_source: 0,
			text: HashMap::new(),
			text_asked: None,
			records: None,
			usage: None,
			usage_asked: None,
			stats: Stats::default(),
			inside: false,
			menu: Vec::new(),
			panel_area: Rect::default(),
			hover: None,
			agents: None,
			agents_asked: None,
			flash: None,
			shell: None,
			host: hostname(),
			quit: false,
			tx,
			rx,
		}
	}

	fn has_managed_webapp(&self) -> bool {
		self.cfg.web_app.as_ref().is_some_and(|w| !w.command.is_empty())
	}

	fn run(mut self, terminal: &mut DefaultTerminal) -> std::io::Result<()> {
		let mut dirty = true;
		let mut drawn = Instant::now();
		while !self.quit {
			// Redraw on input or news, and once a second for the clock.
			if dirty || drawn.elapsed() >= Duration::from_secs(1) {
				terminal.draw(|frame| self.draw(frame))?;
				drawn = Instant::now();
				dirty = false;
			}
			// Everything that waits is handled before the next draw: a moving pointer sends far more than screens.
			let mut wait = Duration::from_millis(50);
			while event::poll(wait)? {
				wait = Duration::ZERO;
				let job = match event::read()? {
					Event::Key(key) if key.kind == KeyEventKind::Press => {
						dirty = true;
						self.key(key.code, key.modifiers)
					}
					Event::Mouse(mouse) => {
						let (changed, job) = self.mouse(mouse);
						dirty |= changed;
						job
					}
					Event::Resize(..) => {
						dirty = true;
						None
					}
					_ => None,
				};
				if let Some(job) = job {
					close_terminal();
					job();
					*terminal = open_terminal();
					terminal.clear()?;
					dirty = true;
				}
				if self.quit {
					break;
				}
			}
			while let Ok(msg) = self.rx.try_recv() {
				dirty = true;
				match msg {
					Msg::Snapshot(s) => self.snapshot = s,
					Msg::Line(line) => {
						self.activity.push(line);
						let excess = self.activity.len().saturating_sub(200);
						self.activity.drain(..excess);
					}
					Msg::Flash(text) => self.flash = Some((text, Instant::now())),
					Msg::Usage(rows) => self.usage = Some(rows),
					Msg::Agents(rows) => {
						self.agents = Some(rows);
						self.records = None;
					}
					Msg::ShellResult(stdout, stderr, ok) => {
						self.shell = Some(ShellView::Result(stdout, stderr, ok));
					}
					Msg::Text(panel, source, lines) => {
						self.text.insert((panel, source), lines);
					}
					Msg::Done(ok) => {
						let what = if self.busy == Busy::Starting {
							"AI is on"
						} else {
							"AI is off"
						};
						self.busy = Busy::Idle;
						self.flash = Some((
							if ok {
								what.to_string()
							} else {
								"something failed: see the activity log".into()
							},
							Instant::now(),
						));
					}
				}
			}
		}
		Ok(())
	}

	fn panel(&self) -> Option<Panel> {
		match self.items[self.selected].action {
			Action::Toggle => Some(Panel::Status),
			Action::Show(panel) => Some(panel),
			_ => None,
		}
	}

	fn toggle(&mut self) -> Option<Box<dyn FnOnce()>> {
		if self.busy != Busy::Idle {
			return None;
		}
		let on = self.snapshot.on(self.has_managed_webapp());
		// When Docker Compose is configured and docker.sock is not writable (or dockerd is down), run in the terminal so sudo can prompt.
		if self.cfg.compose.is_some()
			&& ((!on && (!self.snapshot.docker || !self.snapshot.docker_writable))
				|| (on && self.snapshot.docker && !self.snapshot.docker_writable))
		{
			return Some(run_owned_terminal(
				"ai-cli".into(),
				vec![if on { "stop" } else { "on" }.into()],
			));
		}
		self.busy = if on { Busy::Stopping } else { Busy::Starting };
		self.activity.clear();
		let arg = if on { "stop" } else { "on" };
		let tx = self.tx.clone();
		std::thread::spawn(move || {
			let child = Command::new("ai-cli")
				.arg(arg)
				.stdin(Stdio::null())
				.stdout(Stdio::piped())
				.stderr(Stdio::piped())
				.spawn();
			let Ok(mut child) = child else {
				let _ = tx.send(Msg::Line("ai-cli is not installed".into()));
				let _ = tx.send(Msg::Done(false));
				return;
			};
			let err = child.stderr.take();
			let err_tx = tx.clone();
			let errors = std::thread::spawn(move || {
				for line in BufReader::new(err.unwrap()).lines().map_while(Result::ok) {
					let _ = err_tx.send(Msg::Line(format!("! {line}")));
				}
			});
			for line in BufReader::new(child.stdout.take().unwrap())
				.lines()
				.map_while(Result::ok)
			{
				let _ = tx.send(Msg::Line(line));
			}
			let _ = errors.join();
			let ok = child.wait().is_ok_and(|s| s.success());
			let _ = tx.send(Msg::Done(ok));
		});
		None
	}

	/// Plan usage of the cloud agents, asked in the background at most every two minutes.
	fn want_usage(&mut self) {
		if self
			.usage_asked
			.is_none_or(|at| at.elapsed() > Duration::from_secs(120))
		{
			self.usage_asked = Some(Instant::now());
			let tx = self.tx.clone();
			std::thread::spawn(move || {
				let _ = tx.send(Msg::Usage(usage::fetch()));
			});
		}
	}

	/// The agents' own logs, read in the background at most once a minute; what every machine last wrote shows first.
	fn want_agents(&mut self) {
		if self
			.agents_asked
			.is_none_or(|at| at.elapsed() > Duration::from_secs(60))
		{
			self.agents_asked = Some(Instant::now());
			let (tx, host, first) = (self.tx.clone(), self.host.clone(), self.agents.is_none());
			std::thread::spawn(move || {
				let saved = agentstats::load();
				if first && !saved.is_empty() {
					let _ = tx.send(Msg::Agents(saved));
				}
				let _ = tx.send(Msg::Agents(agentstats::scan(&host)));
				if let Some(all) = agentstats::pull(&host) {
					let _ = tx.send(Msg::Agents(all));
				}
			});
		}
	}

	fn records(&mut self) -> &[stats::Record] {
		if self
			.records
			.as_ref()
			.is_none_or(|(at, _)| at.elapsed() > Duration::from_secs(10))
		{
			let records = stats::load();
			self.stats.refresh(self.agents.as_deref(), &records);
			self.records = Some((Instant::now(), records));
		}
		&self.records.as_ref().unwrap().1
	}

	fn select(&mut self, item: usize) {
		self.selected = item;
		self.text_asked = None;
		self.inside = false;
	}

	/// The pointer: whether the screen changed, and what to run in the terminal.
	fn mouse(&mut self, event: MouseEvent) -> (bool, Option<Box<dyn FnOnce()>>) {
		if self.shell.is_some() {
			return (false, None);
		}
		let at = Position::new(event.column, event.row);
		let n = self.items.len();
		let down = event.kind == MouseEventKind::ScrollDown;
		let wheel = down || event.kind == MouseEventKind::ScrollUp;
		// A stretch marked in the chart may end anywhere on the screen.
		let marking = matches!(
			event.kind,
			MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left)
		);
		if marking && self.panel() == Some(Panel::Stats) {
			return (self.stats.mouse(event), None);
		}
		if self.panel_area.contains(at) {
			let left = self.hover.take().is_some();
			match self.panel() {
				Some(Panel::Stats) => {
					self.inside |= matches!(event.kind, MouseEventKind::Down(_));
					return (self.stats.mouse(event) || left, None);
				}
				Some(Panel::Models) if wheel => self.move_model_selection(if down { 1 } else { -1 }),
				Some(Panel::Logs) if wheel => self.next_log(down),
				_ => return (left, None),
			}
			return (true, None);
		}
		let over = self.menu.iter().find(|(area, _)| area.contains(at)).map(|(_, i)| *i);
		match event.kind {
			MouseEventKind::Moved => {
				let changed = over != self.hover;
				self.hover = over;
				// Leaving the stats clears what was lit there.
				return (self.stats.mouse(event) || changed, None);
			}
			MouseEventKind::Down(MouseButton::Left) => match over {
				// The first click shows what an item does, the second one does it; a panel opens at once.
				Some(i) => {
					let open = i == self.selected || matches!(self.items[i].action, Action::Show(_));
					self.select(i);
					return (true, open.then(|| self.activate(i)).flatten());
				}
				// The menu may be hidden: the lines above and below the stats lead back to it.
				None => self.inside = false,
			},
			_ if wheel && !self.inside => self.select((self.selected + if down { 1 } else { n - 1 }) % n),
			_ => return (false, None),
		}
		(true, None)
	}

	fn next_log(&mut self, forward: bool) {
		let n = self.log_sources.len().max(1);
		self.log_source = (self.log_source + if forward { 1 } else { n - 1 }) % n;
	}

	fn stats_key(&mut self, code: KeyCode) {
		match code {
			KeyCode::Esc => self.inside = false,
			KeyCode::Char('q') => self.quit = true,
			KeyCode::Char('r') => (self.agents_asked, self.usage_asked) = (None, None),
			KeyCode::Tab => _ = self.stats.key(KeyCode::Char('p')),
			KeyCode::Char('?') => {
				let keys = |item: &Item| matches!(item.action, Action::Show(Panel::Help));
				self.select(self.items.iter().position(keys).unwrap_or(self.selected));
			}
			_ => _ = self.stats.key(code),
		}
	}

	fn key(&mut self, code: KeyCode, mods: KeyModifiers) -> Option<Box<dyn FnOnce()>> {
		if self.shell.is_some() {
			self.shell_key(code);
			return None;
		}
		self.hover = None;
		let panel = self.panel();
		match code {
			KeyCode::Char('c') if mods.contains(KeyModifiers::CONTROL) => self.quit = true,
			_ if self.inside && panel == Some(Panel::Stats) => self.stats_key(code),
			KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
			// Models picks with ←→ like Logs, so ↑↓ always move the menu.
			KeyCode::Left if panel == Some(Panel::Models) => self.move_model_selection(-1),
			KeyCode::Right if panel == Some(Panel::Models) => self.move_model_selection(1),
			KeyCode::Up | KeyCode::Char('k') => self.select((self.selected + self.items.len() - 1) % self.items.len()),
			KeyCode::Down | KeyCode::Char('j') => self.select((self.selected + 1) % self.items.len()),
			KeyCode::Left | KeyCode::Right if panel == Some(Panel::Logs) => self.next_log(code == KeyCode::Right),
			KeyCode::Right | KeyCode::Tab if panel == Some(Panel::Stats) => self.inside = true,
			KeyCode::Enter if panel == Some(Panel::Models) => {
				return self
					.current_model()
					.map(|model| run_owned_terminal("ai-cli".into(), vec!["chat".into(), model]));
			}
			KeyCode::Enter | KeyCode::Char(' ') => return self.activate(self.selected),
			KeyCode::Char(c) if c != ' ' => {
				if let Some(i) = self.items.iter().position(|it| it.key == c) {
					self.select(i);
					return self.activate(i);
				}
			}
			_ => {}
		}
		None
	}

	fn activate(&mut self, i: usize) -> Option<Box<dyn FnOnce()>> {
		let action = self.items[i].action.clone();
		match action {
			Action::Toggle => self.toggle(),
			Action::Show(panel) => {
				self.inside = panel == Panel::Stats;
				None
			}
			// These detach their own windows and return within a second or two; the thread keeps the menu moving.
			Action::Detach(program, args) => {
				let (tx, title) = (self.tx.clone(), self.items[i].title.clone());
				self.flash = Some((format!("opening {title}…"), Instant::now()));
				std::thread::spawn(move || {
					let out = Command::new(&program).args(&args).stdin(Stdio::null()).output();
					let text = match out {
						Ok(o) if o.status.success() => format!("opened {title}"),
						Ok(o) => String::from_utf8_lossy(&o.stderr).trim().to_string(),
						Err(_) => format!("{program} is not installed"),
					};
					let _ = tx.send(Msg::Flash(text));
				});
				None
			}
			Action::Run(program, args) => Some(run_owned_terminal(program, args)),
			Action::RunPaused(program, args) => Some(run_terminal_paused(program, args)),
			Action::RunView(program, args)
				if program == "ai-cli" && args.first().map(String::as_str) == Some("shell") =>
			{
				self.shell = Some(ShellView::Input(String::new()));
				None
			}
			Action::RunView(program, args) => Some(run_view_in_terminal(program, args)),
		}
	}

	fn shell_key(&mut self, code: KeyCode) {
		let Some(view) = self.shell.take() else { return };
		match view {
			ShellView::Input(mut request) => match code {
				KeyCode::Esc => {}
				KeyCode::Enter if request.trim().is_empty() => self.shell = Some(ShellView::Input(request)),
				KeyCode::Enter => {
					let tx = self.tx.clone();
					let args: Vec<String> = request.split_whitespace().map(str::to_string).collect();
					self.shell = Some(ShellView::Running);
					std::thread::spawn(move || {
						let result = Command::new("ai-cli").arg("shell").args(args).output();
						let (stdout, stderr, ok) = match result {
							Ok(out) => (
								String::from_utf8_lossy(&out.stdout).into_owned(),
								String::from_utf8_lossy(&out.stderr).into_owned(),
								out.status.success(),
							),
							Err(error) => (String::new(), error.to_string(), false),
						};
						let _ = tx.send(Msg::ShellResult(stdout, stderr, ok));
					});
				}
				KeyCode::Backspace => {
					request.pop();
					self.shell = Some(ShellView::Input(request));
				}
				KeyCode::Char(c) => {
					request.push(c);
					self.shell = Some(ShellView::Input(request));
				}
				_ => self.shell = Some(ShellView::Input(request)),
			},
			ShellView::Running => self.shell = Some(ShellView::Running),
			ShellView::Result(stdout, stderr, ok) => match code {
				KeyCode::Esc => {}
				KeyCode::Enter => match copy_to_clipboard(stdout.trim_end()) {
					Ok(()) => {
						self.shell = None;
						self.flash = Some(("Command copied to clipboard".into(), Instant::now()));
					}
					Err(error) => {
						let stderr = if stderr.is_empty() {
							error
						} else {
							format!("{stderr}\n{error}")
						};
						self.shell = Some(ShellView::Result(stdout, stderr, ok));
					}
				},
				_ => self.shell = Some(ShellView::Result(stdout, stderr, ok)),
			},
		}
	}

	/// Text from slow commands, fetched in the background every few seconds so keys never wait on it; the last answer
	/// per panel and source shows meanwhile, `None` before the first.
	fn cached(
		&mut self,
		panel: Panel,
		source: usize,
		make: impl FnOnce() -> Vec<String> + Send + 'static,
	) -> Option<Vec<String>> {
		if self
			.text_asked
			.is_none_or(|(p, s, at)| (p, s) != (panel, source) || at.elapsed() > Duration::from_secs(3))
		{
			self.text_asked = Some((panel, source, Instant::now()));
			let tx = self.tx.clone();
			std::thread::spawn(move || {
				let _ = tx.send(Msg::Text(panel, source, make()));
			});
		}
		self.text.get(&(panel, source)).cloned()
	}

	fn draw(&mut self, frame: &mut Frame) {
		let area = frame.area();
		let [header, body, footer] =
			Layout::vertical([Constraint::Length(1), Constraint::Min(5), Constraint::Length(1)]).areas(area);
		self.draw_header(frame, header);
		// On a narrow screen the stats take the menu's place while the keys are theirs.
		let inside = self.inside && self.panel() == Some(Panel::Stats);
		let menu_width = if inside && area.width < 130 { 0 } else { 24 };
		let [menu, panel] = Layout::horizontal([Constraint::Length(menu_width), Constraint::Min(20)]).areas(body);
		self.panel_area = panel;
		self.draw_menu(frame, menu);
		self.draw_panel(frame, panel);
		let hint = match &self.flash {
			Some((text, at)) if at.elapsed() < Duration::from_secs(4) => {
				Span::styled(text.clone(), Style::new().fg(GREEN))
			}
			_ => Span::styled(
				if self.panel() == Some(Panel::Models) && !self.snapshot.ollama {
					"Ollama is off · o starts AI · ↑↓ move · q quits"
				} else if self.panel() == Some(Panel::Models) && self.snapshot.models.is_empty() {
					"No installed models · ↑↓ move · q quits"
				} else if self.panel() == Some(Panel::Models) {
					"←→ select model · Enter chat · ↑↓ move · q quits"
				} else if inside {
					"Esc or a click here: menu · right click goes back · ? keys"
				} else if self.panel() == Some(Panel::Stats) {
					"Enter or a click goes into the stats · ↑↓ move · q quits"
				} else {
					"↑↓ or click to choose · Enter or a second click opens · letters jump · q quits"
				},
				Style::new().fg(DIM),
			),
		};
		frame.render_widget(Paragraph::new(hint).alignment(Alignment::Center), footer);
		self.draw_shell(frame);
	}

	fn draw_shell(&self, frame: &mut Frame) {
		let Some(view) = &self.shell else { return };
		let area = frame.area();
		let (title, color, body, footer) = match view {
			ShellView::Input(request) => (
				"Describe a shell command".to_string(),
				BLUE,
				Text::from(vec![
					Line::from(Span::styled("What should I do?", Style::new().fg(DIM))),
					Line::from(Span::styled(format!("› {request}▏"), Style::new().fg(TEXT))),
				]),
				"Enter run · Esc cancel",
			),
			ShellView::Running => (
				"Working".to_string(),
				YELLOW,
				Text::from(Line::from(Span::styled("Generating command…", Style::new().fg(YELLOW)))),
				"Please wait",
			),
			ShellView::Result(stdout, stderr, ok) => (
				if *ok { "Command ready" } else { "Command failed" }.to_string(),
				if *ok { GREEN } else { RED },
				{
					let mut lines: Vec<Line> = stdout
						.lines()
						.map(|line| {
							Line::from(Span::styled(
								line.to_string(),
								Style::new().fg(TEAL).add_modifier(Modifier::BOLD),
							))
						})
						.collect();
					lines.extend(stderr.lines().map(|line| {
						let color = if line.contains("DANGER") || line.starts_with("whatisit:") {
							RED
						} else if line.contains("caution") || line.contains("!  ") {
							YELLOW
						} else {
							DIM
						};
						Line::from(Span::styled(line.to_string(), Style::new().fg(color)))
					}));
					if lines.is_empty() {
						lines.push(Line::from(Span::styled("(no output)", Style::new().fg(DIM))));
					}
					Text::from(lines)
				},
				"Enter copy · Esc close",
			),
		};
		let body_width = body
			.lines
			.iter()
			.map(|line| UnicodeWidthStr::width(line.to_string().as_str()))
			.max()
			.unwrap_or(0);
		let wanted_width = body_width
			.max(UnicodeWidthStr::width(title.as_str()))
			.max(UnicodeWidthStr::width(footer))
			.saturating_add(4)
			.clamp(36, 70);
		let width = area.width.saturating_sub(4).min(wanted_width as u16);
		let inner_width = width.saturating_sub(4).max(1) as usize;
		let body_rows: usize = body
			.lines
			.iter()
			.map(|line| {
				UnicodeWidthStr::width(line.to_string().as_str())
					.max(1)
					.div_ceil(inner_width)
			})
			.sum();
		let height = area
			.height
			.saturating_sub(4)
			.min((body_rows + 4).min(u16::MAX as usize) as u16);
		let rect = Rect::new(
			area.x + area.width.saturating_sub(width) / 2,
			area.y + area.height.saturating_sub(height) / 2,
			width,
			height,
		);
		frame.render_widget(Clear, rect);
		let mut text = body;
		text.lines.push(Line::default());
		text.lines.push(Line::from(Span::styled(footer, Style::new().fg(DIM))));
		frame.render_widget(
			Paragraph::new(text).wrap(Wrap { trim: false }).block(
				Block::bordered()
					.border_type(BorderType::Rounded)
					.border_style(Style::new().fg(color))
					.padding(Padding::new(1, 1, 0, 0))
					.title(Span::styled(
						format!(" {title} "),
						Style::new().fg(color).add_modifier(Modifier::BOLD),
					)),
			),
			rect,
		);
	}

	fn draw_header(&self, frame: &mut Frame, area: Rect) {
		let (state, color) = match (&self.busy, self.snapshot.on(self.has_managed_webapp())) {
			(Busy::Starting, _) => ("starting…", YELLOW),
			(Busy::Stopping, _) => ("stopping…", YELLOW),
			(Busy::Idle, true) => ("running", GREEN),
			(Busy::Idle, false) => ("off", GRAY),
		};
		let line = Line::from(vec![
			Span::styled(" AI hub", Style::new().fg(BLUE).add_modifier(Modifier::BOLD)),
			Span::styled(
				format!("  {}  {}  AI ", self.host, Local::now().format("%a %H:%M")),
				Style::new().fg(GRAY),
			),
			Span::styled(state, Style::new().fg(color).add_modifier(Modifier::BOLD)),
		]);
		frame.render_widget(Paragraph::new(line), area);
	}

	fn draw_menu(&mut self, frame: &mut Frame, area: Rect) {
		let mut lines = Vec::new();
		let mut selected_row = 0;
		let mut rows = Vec::new();
		for (i, item) in self.items.iter().enumerate() {
			if item.group {
				lines.push(Line::from(Span::styled(
					"─".repeat(area.width.saturating_sub(2) as usize),
					Style::new().fg(DIM),
				)));
			}
			let (style, key) = if i == self.selected {
				selected_row = lines.len();
				let style = Style::new().fg(WHITE).bg(SELECT_BG).add_modifier(Modifier::BOLD);
				(style, style)
			} else if self.hover == Some(i) {
				(Style::new().fg(TEXT).bg(CHIP_BG), Style::new().fg(GRAY).bg(CHIP_BG))
			} else {
				(Style::new().fg(TEXT), Style::new().fg(DIM))
			};
			rows.push((lines.len(), i));
			let pad = (area.width as usize).saturating_sub(item.title.chars().count() + 5);
			lines.push(Line::from(vec![
				Span::styled(format!(" {}{}", item.title, " ".repeat(pad)), style),
				Span::styled(format!("{} ", item.key), key),
			]));
		}
		// A short terminal scrolls the menu so the selection stays in view.
		let scroll = (selected_row + 1).saturating_sub(area.height.saturating_sub(2) as usize) as u16;
		let inner = Block::bordered().inner(area);
		self.menu = rows
			.into_iter()
			.filter_map(|(row, item)| {
				let y = (row as u16).checked_sub(scroll).filter(|y| *y < inner.height)?;
				let spot = Rect {
					y: inner.y + y,
					height: 1,
					..inner
				};
				(inner.width > 0).then_some((spot, item))
			})
			.collect();
		frame.render_widget(
			Paragraph::new(lines).scroll((scroll, 0)).block(
				Block::bordered()
					.border_type(BorderType::Rounded)
					.border_style(Style::new().fg(DIM)),
			),
			area,
		);
	}

	fn draw_panel(&mut self, frame: &mut Frame, area: Rect) {
		if self.panel() == Some(Panel::Stats) {
			return self.draw_stats(frame, area);
		}
		let width = area.width.saturating_sub(4) as usize;
		let height = area.height.saturating_sub(2) as usize;
		let (title, lines) = match self.panel() {
			Some(Panel::Status) => ("Status".to_string(), self.status_lines(width)),
			Some(Panel::Models) => ("Models".to_string(), self.model_lines(width)),
			Some(Panel::Todos) => ("Todos".to_string(), self.todo_lines(width, height)),
			Some(Panel::Logs) => ("Logs".to_string(), self.log_lines(width, height)),
			Some(_) => ("Keys".to_string(), help_lines()),
			None => (self.items[self.selected].title.clone(), self.card_lines()),
		};
		frame.render_widget(
			Paragraph::new(lines)
				.wrap(Wrap { trim: false })
				.block(statsview::panel(&title).padding(Padding::horizontal(1))),
			area,
		);
	}

	/// The same screen as the Studio's Stats tab, read straight from the shared stats files.
	fn draw_stats(&mut self, frame: &mut Frame, area: Rect) {
		self.records();
		self.want_agents();
		if self.stats.wants_limits() {
			self.want_usage();
		}
		let live = Live {
			summaries: self.agents.as_deref(),
			records: self.records.as_ref().map_or(&[][..], |(_, r)| r),
			loaded: &self.snapshot.loaded,
			limits: self.usage.as_deref(),
			host: &self.host,
			via: &self.host,
		};
		self.stats.draw(frame, area, &live);
	}

	/// The card for anything that opens a program: what it does and runs, whether it can, and live context.
	fn card_lines(&mut self) -> Vec<Line<'static>> {
		let item = self.items[self.selected].clone();
		let mut lines = vec![
			Line::from(Span::styled(item.about.clone(), Style::new().fg(TEXT))),
			Line::default(),
		];
		let command = match &item.action {
			Action::Run(p, args) | Action::RunView(p, args) | Action::Detach(p, args) if p == "ai-cli" => {
				format!("ai {}", args.join(" "))
			}
			Action::Run(program, args)
			| Action::RunView(program, args)
			| Action::RunPaused(program, args)
			| Action::Detach(program, args) => std::iter::once(program.as_str())
				.chain(args.iter().map(String::as_str))
				.collect::<Vec<_>>()
				.join(" "),
			_ => String::new(),
		};
		lines.push(field("RUNS", vec![chip(&command, YELLOW)]));
		let mut needs = Vec::new();
		let program = item.cli.and_then(clis::program).map(|p| Need::Program(p.into()));
		for need in item.needs.iter().chain(program.as_ref()) {
			let (ok, label) = match need {
				Need::Service(name) => {
					let up = self.snapshot.up(name);
					let display = if name == "webapp" {
						self.cfg.web_app.as_ref().map_or("webapp", |a| a.name.as_str())
					} else {
						name.as_str()
					};
					(up, format!("{display} {}", if up { "running" } else { "stopped" }))
				}
				Need::Program(name) => {
					let found = on_path(name);
					(
						found,
						if found {
							name.clone()
						} else {
							format!("{name} not installed")
						},
					)
				}
			};
			needs.push(Span::styled(
				if ok { "✓ " } else { "✗ " },
				Style::new().fg(if ok { GREEN } else { RED }),
			));
			needs.push(Span::styled(label, Style::new().fg(if ok { TEXT } else { RED })));
			needs.push(Span::raw("    "));
		}
		if !needs.is_empty() {
			lines.push(field("NEEDS", needs));
		}
		match item.kind {
			"studio" => {
				let today = Local::now().date_naive();
				let chats: Vec<(i64, u64)> = self
					.records()
					.iter()
					.filter(|r| r.is_chat())
					.map(|r| (r.ts, r.total_ms))
					.collect();
				let on_day = |ts: i64| Local.timestamp_opt(ts, 0).single().map(|d| d.date_naive());
				let count = chats.len();
				let today_count = chats.iter().filter(|(ts, _)| on_day(*ts) == Some(today)).count();
				let average = chats.iter().map(|(_, ms)| *ms).sum::<u64>() as f64 / count.max(1) as f64 / 1000.0;
				lines.push(field(
					"HISTORY",
					vec![
						Span::styled(count.to_string(), Style::new().fg(YELLOW).add_modifier(Modifier::BOLD)),
						Span::styled(" replies  ·  ", Style::new().fg(GRAY)),
						Span::styled(
							today_count.to_string(),
							Style::new().fg(YELLOW).add_modifier(Modifier::BOLD),
						),
						Span::styled(" today  ·  ", Style::new().fg(GRAY)),
						Span::styled(
							format!("{average:.1} s"),
							Style::new().fg(YELLOW).add_modifier(Modifier::BOLD),
						),
						Span::styled(" per reply on average", Style::new().fg(GRAY)),
					],
				));
				lines.extend(self.loaded_field());
			}
			"local" => lines.extend(self.loaded_field()),
			"webapp" => {
				if let Some(app) = &self.cfg.web_app {
					lines.push(field(
						"OPENS",
						vec![Span::styled(
							app.url.clone(),
							Style::new().fg(BLUE).add_modifier(Modifier::UNDERLINED),
						)],
					));
				}
			}
			"remote" => {
				let mut peers = Vec::new();
				for (name, online) in &self.snapshot.peers {
					peers.push(Span::styled(
						if *online { "● " } else { "○ " },
						Style::new().fg(if *online { GREEN } else { DIM }),
					));
					peers.push(Span::styled(
						format!("{name} {}    ", if *online { "online" } else { "offline" }),
						Style::new().fg(if *online { TEXT } else { GRAY }),
					));
				}
				if peers.is_empty() {
					peers.push(Span::styled("no other machines", Style::new().fg(GRAY)));
				}
				lines.push(field("MACHINES", peers));
			}
			_ if item.cli.is_some() => {
				self.want_usage();
				let service = item.cli.map_or("", |c| c.name);
				match &self.usage {
					None => lines.push(field("USAGE", vec![Span::styled("asking…", Style::new().fg(GRAY))])),
					Some(rows) => {
						for (n, row) in rows.iter().filter(|r| r.service == service).enumerate() {
							let mut value = vec![Span::styled(
								format!("{:<19}", clip(&row.label, 18)),
								Style::new().fg(TEXT),
							)];
							if let Some(p) = row.percent {
								value.extend(bar(p / 100.0, 20, usage_color(p)));
								value.push(Span::styled(
									format!(" {:>4}  ", statsview::percent(p)),
									Style::new().fg(usage_color(p)).add_modifier(Modifier::BOLD),
								));
							}
							value.push(Span::styled(row.detail.clone(), Style::new().fg(GRAY)));
							lines.push(field(if n == 0 { "USAGE" } else { "" }, value));
							if !row.pace.is_empty() {
								lines.push(field(
									"",
									vec![Span::styled(format!("{:19}{}", "", row.pace), Style::new().fg(TEXT))],
								));
							}
						}
					}
				}
			}
			_ => {}
		}
		lines.push(Line::default());
		let mut controls = vec![keycap("Enter"), Span::styled(" start", Style::new().fg(GRAY))];
		if item.key != ' ' {
			controls.extend([
				Span::raw("     "),
				keycap(&item.key.to_string()),
				Span::styled(" starts it from anywhere in the menu", Style::new().fg(GRAY)),
			]);
		}
		lines.push(Line::from(controls));
		lines
	}

	fn loaded_field(&self) -> Vec<Line<'static>> {
		let Some((name, size, vram)) = self.snapshot.loaded.first() else {
			let text = if self.snapshot.ollama {
				"nothing yet; the first request loads the model"
			} else {
				"Ollama is off"
			};
			return vec![field("LOADED", vec![Span::styled(text, Style::new().fg(GRAY))])];
		};
		let gpu = statsview::gpu_share(*size, *vram);
		let mut value = vec![
			Span::styled(name.clone(), Style::new().fg(PURPLE).add_modifier(Modifier::BOLD)),
			Span::styled(format!("  {}  ", statsview::bytes(*size)), Style::new().fg(TEXT)),
		];
		value.extend(bar(gpu as f64 / 100.0, 12, GREEN));
		value.push(Span::styled(format!(" {gpu}% on GPU"), Style::new().fg(GRAY)));
		vec![field("LOADED", value)]
	}

	fn sorted_models(&self) -> Vec<(String, u64)> {
		let mut models = self.snapshot.models.clone();
		models.sort_by_key(|model| std::cmp::Reverse(model.1));
		models
	}

	fn current_model(&self) -> Option<String> {
		if !self.snapshot.ollama {
			return None;
		}
		let models = self.sorted_models();
		self.selected_model
			.as_ref()
			.filter(|selected| models.iter().any(|(name, _)| name == *selected))
			.cloned()
			.or_else(|| models.first().map(|(name, _)| name.clone()))
	}

	fn move_model_selection(&mut self, delta: isize) {
		if !self.snapshot.ollama {
			return;
		}
		let models = self.sorted_models();
		if models.is_empty() {
			return;
		}
		let current = self
			.selected_model
			.as_deref()
			.and_then(|selected| models.iter().position(|(name, _)| name == selected))
			.unwrap_or(0);
		let next = (current as isize + delta).rem_euclid(models.len() as isize) as usize;
		self.selected_model = Some(models[next].0.clone());
	}

	fn service_row(&self, name: &str, up: bool, detail: &str) -> Line<'static> {
		let starting = self.busy == Busy::Starting && !up;
		let (dot, color, badge, badge_bg) = if up {
			("●", GREEN, " running  ", Color::Rgb(28, 52, 34))
		} else if starting {
			("●", YELLOW, " starting ", Color::Rgb(56, 52, 26))
		} else {
			("○", RED, " stopped  ", Color::Rgb(60, 28, 28))
		};
		Line::from(vec![
			Span::styled(format!("{dot} "), Style::new().fg(color)),
			Span::styled(
				format!("{name:<12}"),
				Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
			),
			Span::styled(badge, Style::new().fg(color).bg(badge_bg)),
			Span::styled(format!("  {detail}"), Style::new().fg(GRAY)),
		])
	}

	fn status_lines(&self, width: usize) -> Vec<Line<'static>> {
		let s = &self.snapshot;
		let mut services = vec![(
			"Ollama".to_string(),
			s.ollama,
			format!("{} · runs local models", self.cfg.ollama_url()),
		)];
		if let Some(app) = &self.cfg.web_app {
			services.push((app.name.clone(), s.webapp, format!("{} · web UI", app.url)));
		}
		if let Some(search_url) = self.cfg.search_url()
			&& (s.searxng || self.cfg.search_url.is_some())
		{
			services.push(("SearXNG".into(), s.searxng, format!("{search_url} · web search")));
		}
		if self.cfg.compose.is_some() {
			services.push((
				"Docker".into(),
				s.docker,
				"containers for configured compose stack".into(),
			));
		}
		if on_path("tailscale") {
			services.push((
				"Tailscale".into(),
				s.tailscale,
				format!(
					"{} of {} other machine(s) online",
					s.peers.iter().filter(|p| p.1).count(),
					s.peers.len()
				),
			));
		}
		let up = services.iter().filter(|s| s.1).count();
		let mut lines = vec![
			section("SERVICES", format!("{up} of {} running", services.len()), width, GREEN),
			Line::default(),
		];
		for (name, on, detail) in &services {
			lines.push(self.service_row(name, *on, detail));
		}
		lines.push(Line::default());
		lines.push(section("LOADED MODEL", "unloads when idle".into(), width, PURPLE));
		lines.push(Line::default());
		match s.loaded.first() {
			Some((name, size, vram)) => {
				let gpu = statsview::gpu_share(*size, *vram);
				lines.push(Line::from(vec![
					Span::styled(name.clone(), Style::new().fg(PURPLE).add_modifier(Modifier::BOLD)),
					Span::styled(format!("  {}", statsview::bytes(*size)), Style::new().fg(TEXT)),
				]));
				let mut split = vec![Span::styled("GPU ", Style::new().fg(GRAY))];
				split.extend(bar(gpu as f64 / 100.0, 24, GREEN));
				split.push(Span::styled(
					format!(" {gpu}% in video memory, the rest in system RAM"),
					Style::new().fg(GRAY),
				));
				lines.push(Line::from(split));
			}
			None => lines.push(Line::from(Span::styled(
				if s.ollama {
					"nothing loaded; the first request loads a model"
				} else {
					"Ollama is off"
				},
				Style::new().fg(GRAY),
			))),
		}
		if !self.activity.is_empty() {
			lines.push(Line::default());
			lines.push(section("ACTIVITY", String::new(), width, YELLOW));
			for line in self.activity.iter().rev().take(12).rev() {
				let color = if line.starts_with('!') || line.contains("FAIL") {
					RED
				} else if line.contains("OK") || line.contains("Started") || line.contains("Stopped") {
					GREEN
				} else {
					GRAY
				};
				lines.push(Line::from(Span::styled(format!("  {line}"), Style::new().fg(color))));
			}
		}
		lines
	}

	fn model_lines(&self, width: usize) -> Vec<Line<'static>> {
		let s = &self.snapshot;
		if !s.ollama || s.models.is_empty() {
			return vec![Line::from(Span::styled(
				"Ollama is off or has no models.",
				Style::new().fg(GRAY),
			))];
		}
		let models = self.sorted_models();
		let total: u64 = models.iter().map(|m| m.1).sum();
		let biggest = models.first().map_or(1, |m| m.1.max(1));
		let name_width = models
			.iter()
			.map(|m| UnicodeWidthStr::width(m.0.as_str()))
			.max()
			.unwrap_or(0)
			.min(32)
			.min(width.saturating_sub(50).max(16));
		let mut lines = vec![
			Line::from(vec![
				Span::styled(
					models.len().to_string(),
					Style::new().fg(YELLOW).add_modifier(Modifier::BOLD),
				),
				Span::styled(" models  ·  ", Style::new().fg(GRAY)),
				Span::styled(
					statsview::bytes(total),
					Style::new().fg(YELLOW).add_modifier(Modifier::BOLD),
				),
				Span::styled(" on disk  ·  ", Style::new().fg(GRAY)),
				Span::styled(
					s.loaded.len().to_string(),
					Style::new().fg(GREEN).add_modifier(Modifier::BOLD),
				),
				Span::styled(" loaded", Style::new().fg(GRAY)),
			]),
			Line::default(),
		];
		let selected_model = self.current_model();
		for (name, size) in &models {
			let loaded = s.loaded.iter().find(|(n, _, _)| n == name);
			let selected = selected_model.as_deref() == Some(name);
			let row_style = if selected {
				Style::new().bg(SELECT_BG)
			} else {
				Style::new()
			};
			let mut row = vec![
				Span::styled(
					if selected {
						"▶ "
					} else if loaded.is_some() {
						"● "
					} else {
						"  "
					},
					row_style.fg(if selected { BLUE } else { GREEN }),
				),
				Span::styled(
					format!("{:<name_width$}  ", clip(name, name_width)),
					row_style.fg(PURPLE),
				),
			];
			row.extend(bar(*size as f64 / biggest as f64, 14, BLUE));
			row.push(Span::styled(
				format!("{:>9}  ", statsview::bytes(*size)),
				Style::new().fg(TEXT),
			));
			if let Some((_, size, vram)) = loaded {
				row.push(chip(
					&format!("loaded · {}% GPU", statsview::gpu_share(*size, *vram)),
					GREEN,
				));
			}
			if models.iter().filter(|m| m.0 == *name).count() > 1 {
				row.push(chip("duplicate", RED));
			}
			lines.push(Line::from(row));
		}
		lines
	}

	fn todo_lines(&mut self, width: usize, height: usize) -> Vec<Line<'static>> {
		let cmd = self
			.cfg
			.todo_command
			.clone()
			.filter(|c| !c.is_empty())
			.unwrap_or_else(|| sv(&["tracker", "todo"]));
		let hint = if self.cfg.todo_command.is_some() {
			cmd.join(" ")
		} else {
			"tracker todo add <what> adds one".into()
		};
		let Some(raw) = self.cached(Panel::Todos, 0, move || {
			quiet_output(&cmd[0], &cmd[1..]).map_or(vec![], |t| t.lines().map(String::from).collect())
		}) else {
			return vec![Line::from(Span::styled("loading…", Style::new().fg(GRAY)))];
		};
		if raw.is_empty() {
			return vec![Line::from(Span::styled(
				"No todos, or the todo command returned nothing.",
				Style::new().fg(GRAY),
			))];
		}
		let todos: Vec<Todo> = raw.iter().map(|l| parse_todo(l)).collect();
		let mut lines = vec![
			section(&format!("{} TODOS", todos.len()), hint, width, TEAL),
			Line::default(),
		];
		// Breathing room between todos while everything still fits.
		let spaced = todos.len() * 3 + 2 <= height;
		for todo in todos {
			let badge = format!(" {} ", todo.number);
			let age = if todo.age.is_empty() {
				String::new()
			} else {
				format!("{} ago", todo.age)
			};
			let used = UnicodeWidthStr::width(badge.as_str())
				+ 2
				+ UnicodeWidthStr::width(todo.name.as_str())
				+ UnicodeWidthStr::width(age.as_str());
			let pad = width.saturating_sub(used);
			lines.push(Line::from(vec![
				Span::styled(
					badge,
					Style::new()
						.fg(WHITE)
						.bg(Color::Rgb(30, 70, 66))
						.add_modifier(Modifier::BOLD),
				),
				Span::raw("  "),
				Span::styled(todo.name.clone(), Style::new().fg(TEXT).add_modifier(Modifier::BOLD)),
				Span::raw(" ".repeat(pad)),
				Span::styled(age, Style::new().fg(DIM)),
			]));
			if !todo.note.is_empty() {
				let mut note = vec![Span::raw("     ")];
				for (n, part) in todo.note.split(" | ").enumerate() {
					if n > 0 {
						note.push(Span::styled("  •  ", Style::new().fg(DIM)));
					}
					for word in part.split_inclusive(' ') {
						let color = if word.starts_with('@') { TEAL } else { GRAY };
						note.push(Span::styled(word.to_string(), Style::new().fg(color)));
					}
				}
				lines.push(Line::from(note));
			}
			if spaced {
				lines.push(Line::default());
			}
		}
		lines
	}

	fn log_lines(&mut self, width: usize, height: usize) -> Vec<Line<'static>> {
		let source = self.log_source.min(self.log_sources.len().saturating_sub(1));
		let source_name = self.log_sources[source].clone();
		let log = self.cached(Panel::Logs, source, move || {
			// Far enough back that the polling of the last minutes cannot hide everything else.
			quiet_output("ai-cli", &["logs".into(), source_name, "4000".into()]).map_or(vec![], |t| {
				t.lines()
					.filter(|l| !is_poll(l) && !l.starts_with("==> "))
					.map(|l| l.replace('\t', "    "))
					.collect()
			})
		});
		let mut tabs = Vec::new();
		for (i, name) in self.log_sources.iter().enumerate() {
			tabs.push(if i == source {
				Span::styled(
					format!(" {name} "),
					Style::new().fg(Color::Black).bg(YELLOW).add_modifier(Modifier::BOLD),
				)
			} else {
				Span::styled(format!(" {name} "), Style::new().fg(GRAY).bg(CHIP_BG))
			});
			tabs.push(Span::raw(" "));
		}
		if self.log_sources.len() > 1 {
			let used: usize = tabs
				.iter()
				.map(|span| UnicodeWidthStr::width(span.content.as_ref()))
				.sum();
			tabs.push(Span::raw(" ".repeat(width.saturating_sub(used + 13))));
			tabs.push(Span::styled("← → switches", Style::new().fg(DIM)));
		}
		let mut lines = vec![Line::from(tabs), Line::default()];
		let Some(log) = log else {
			lines.push(Line::from(Span::styled("loading…", Style::new().fg(GRAY))));
			return lines;
		};
		if log.is_empty() {
			lines.push(Line::from(Span::styled(
				"Nothing but routine requests and health checks lately.",
				Style::new().fg(GRAY),
			)));
			return lines;
		}
		let tail = log.len().saturating_sub(height.saturating_sub(2));
		lines.extend(log[tail..].iter().map(|l| log_line(l)));
		lines
	}
}

fn copy_to_clipboard(text: &str) -> Result<(), String> {
	if text.is_empty() {
		return Err("No command to copy".into());
	}
	let candidates: [(&str, &[&str]); 3] = [
		("wl-copy", &[]),
		("xclip", &["-selection", "clipboard"]),
		("xsel", &["--clipboard", "--input"]),
	];
	let mut last_error = None;
	for (program, args) in candidates {
		let mut child = match Command::new(program)
			.args(args)
			.stdin(Stdio::piped())
			.stdout(Stdio::null())
			.stderr(Stdio::null())
			.spawn()
		{
			Ok(child) => child,
			Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
			Err(error) => {
				last_error = Some(error.to_string());
				continue;
			}
		};
		let write_result = child.stdin.take().unwrap().write_all(text.as_bytes());
		let status = child.wait();
		if write_result.is_ok() && status.is_ok_and(|status| status.success()) {
			return Ok(());
		}
		last_error = Some("clipboard utility failed".into());
	}
	Err(last_error.unwrap_or_else(|| "No clipboard utility found (install wl-clipboard, xclip, or xsel)".into()))
}

struct Todo {
	number: String,
	name: String,
	age: String,
	note: String,
}

/// One line of `tracker todo` piped: number, the name padded to a column, the age ("3w ago"), then the note.
fn parse_todo(line: &str) -> Todo {
	let (number, rest) = line.trim_start().split_once(' ').unwrap_or(("", line));
	let rest = format!("{rest} ");
	match rest.find(" ago ") {
		Some(at) => {
			let (name, age) = rest[..at].rsplit_once(' ').unwrap_or((&rest[..at], ""));
			Todo {
				number: number.into(),
				name: name.trim_end().into(),
				age: age.trim().into(),
				note: rest[at + 5..].trim().into(),
			}
		}
		None => Todo {
			number: number.into(),
			name: rest.trim().into(),
			age: String::new(),
			note: String::new(),
		},
	}
}

/// Colours a service log line word by word: levels, HTTP methods and statuses, paths, timestamps.
fn log_line(line: &str) -> Line<'static> {
	let spans: Vec<Span> = line
		.split_inclusive(' ')
		.map(|word| {
			let w = word.trim().trim_matches('"');
			let level = w
				.trim_start_matches("level=")
				.trim_end_matches(':')
				.to_ascii_uppercase();
			let mut style = Style::new().fg(TEXT);
			if level.starts_with("ERR") || level.starts_with("FATAL") || level.starts_with("PANIC") || w == "FAIL" {
				style = style.fg(RED).add_modifier(Modifier::BOLD);
			} else if level.starts_with("WARN") {
				style = style.fg(YELLOW).add_modifier(Modifier::BOLD);
			} else if level == "INFO" {
				style = style.fg(TEAL);
			} else if level == "DEBUG" {
				style = style.fg(DIM);
			} else if w.len() == 3 && w.chars().all(|c| c.is_ascii_digit()) {
				style = style.fg(match w.as_bytes()[0] {
					b'2' | b'3' => GREEN,
					b'4' => YELLOW,
					_ => RED,
				});
			} else if ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"].contains(&w) {
				style = style.fg(BLUE).add_modifier(Modifier::BOLD);
			} else if w.starts_with('/') {
				style = style.fg(ORANGE);
			} else if w.starts_with(|c: char| c.is_ascii_digit()) || w == "|" || w.starts_with('[') {
				style = style.fg(DIM);
			}
			Span::styled(word.to_string(), style)
		})
		.collect();
	Line::from(spans)
}

/// Successful reads (model lists, health checks, polling) bury what matters.
fn is_poll(line: &str) -> bool {
	let get = line.contains("\"GET ") || line.contains("| GET ");
	let ok = line.contains(" 200 ") || line.contains(" 304 ");
	get && ok || line.trim().is_empty()
}

fn clip(text: &str, max: usize) -> String {
	if UnicodeWidthStr::width(text) <= max {
		text.into()
	} else {
		if max == 0 {
			return String::new();
		}
		let limit = max - 1;
		let mut clipped = String::new();
		let mut used = 0;
		for grapheme in text.graphemes(true) {
			let cells = UnicodeWidthStr::width(grapheme);
			if used + cells > limit {
				break;
			}
			clipped.push_str(grapheme);
			used += cells;
		}
		clipped.push('…');
		clipped
	}
}

fn run_terminal_paused(program: String, args: Vec<String>) -> Box<dyn FnOnce()> {
	Box::new(move || {
		let _ = Command::new(program).args(args).status();
		print!("\n  \x1b[2mpress Enter to go back to the AI hub\x1b[0m");
		let _ = std::io::stdout().flush();
		let _ = std::io::stdin().lock().read_line(&mut String::new());
	})
}

fn run_owned_terminal(program: String, args: Vec<String>) -> Box<dyn FnOnce()> {
	Box::new(move || {
		let status = Command::new(program).args(args).status();
		if !status.is_ok_and(|s| s.success()) {
			print!("\n  \x1b[2mpress Enter to go back to the AI hub\x1b[0m");
			let _ = std::io::stdout().flush();
			let _ = std::io::stdin().lock().read_line(&mut String::new());
		}
	})
}

/// Keep one-shot command output visible, then return to the hub on an explicit key press.
fn run_view_in_terminal(program: String, args: Vec<String>) -> Box<dyn FnOnce()> {
	Box::new(move || {
		let result = Command::new(program).args(args).output();
		let (title, body, ok) = match result {
			Ok(output) => (
				"Shell command".to_string(),
				if output.status.success() {
					String::from_utf8_lossy(&output.stdout).to_string()
				} else {
					String::from_utf8_lossy(&output.stderr).to_string()
				},
				output.status.success(),
			),
			Err(error) => ("Shell command failed".into(), error.to_string(), false),
		};
		let color = if ok { "32" } else { "31" };
		println!("\x1b[1;36m╭─ {title} ─────────────────────────────────────────────╮\x1b[0m");
		println!("\x1b[{color}m{}\x1b[0m", if ok { "✓ complete" } else { "✗ failed" });
		println!(
			"\n{}",
			if body.trim().is_empty() {
				"(no output)"
			} else {
				body.trim_end()
			}
		);
		print!("\n\x1b[2mPress Enter to return to the AI hub\x1b[0m");
		let _ = std::io::stdout().flush();
		let _ = std::io::stdin().lock().read_line(&mut String::new());
	})
}

fn help_lines() -> Vec<Line<'static>> {
	let row = |keys: &[&str], what: &str| {
		let mut spans = Vec::new();
		let mut used = 0;
		for k in keys {
			spans.push(keycap(k));
			spans.push(Span::raw(" "));
			used += k.chars().count() + 3;
		}
		spans.push(Span::raw(" ".repeat(18usize.saturating_sub(used))));
		spans.push(Span::styled(what.to_string(), Style::new().fg(TEXT)));
		Line::from(spans)
	};
	vec![
		section("IN THE MENU", String::new(), 0, YELLOW),
		Line::default(),
		row(&["↑", "↓"], "move (j and k work too)"),
		row(&["Enter"], "open the selected item"),
		row(&["click"], "select an item; click it again to open it"),
		row(
			&["a…z", "1…9"],
			"jump to an item and open it: each one's letter is on the menu's right edge",
		),
		row(&["o"], "switch local AI services on or off"),
		row(&["←", "→", "wheel"], "switch logs in Logs, the model in Models"),
		row(&["q", "Esc"], "quit"),
		Line::default(),
		section("IN THE STATS", String::new(), 0, YELLOW),
		Line::default(),
		row(&["Enter", "click"], "go in; Esc comes back to the menu"),
		row(
			&["click"],
			"a number or a column to measure by it, a row to narrow everything to it",
		),
		row(
			&["drag"],
			"over the bars to pick a stretch of time; a click picks one bar",
		),
		row(&["wheel"], "scroll a table, or move the chart through time"),
		row(&["right click"], "undo the last step (Backspace too)"),
		row(&["1…4"], "usage, plans, local replies, sources"),
		row(&["f", "[", "]"], "the range, the one before, the one after"),
		row(&["m", "b"], "what is measured, and how much time one bar covers"),
		row(&["p", "←", "→", "s"], "next pane, what a table lists, how it is sorted"),
		row(&["x", "r"], "clear the filters, read everything again"),
		Line::default(),
		section("FROM A SHELL", String::new(), 0, YELLOW),
		Line::default(),
		Line::from(vec![
			chip("ai", YELLOW),
			Span::styled("  opens this menu", Style::new().fg(TEXT)),
		]),
		Line::from(vec![
			chip("ai <command>", YELLOW),
			Span::styled("  runs a command directly; ", Style::new().fg(TEXT)),
			chip("ai help", YELLOW),
			Span::styled(" lists them", Style::new().fg(TEXT)),
		]),
	]
}

fn shell_quote(text: &str) -> String {
	format!("'{}'", text.replace('\'', "'\\''"))
}

/// Emits shell-quoted `LAS_CFG_*` variables from `config.json` for `ai-cli` and `local-ai-studio-toggle`.
fn format_config_env(cfg: &Config) -> String {
	let mut out = String::new();
	let ollama_url = cfg.ollama_url();
	let ollama_port = config::url_port(&ollama_url);
	out += &format!("LAS_CFG_OLLAMA_URL={}\n", shell_quote(&ollama_url));
	out += &format!("LAS_CFG_OLLAMA_PORT={}\n", shell_quote(&ollama_port.to_string()));
	out += &format!(
		"LAS_CFG_DEFAULT_MODEL={}\n",
		shell_quote(cfg.default_model.as_deref().unwrap_or(""))
	);
	out += &format!("LAS_CFG_CTX={}\n", shell_quote(&cfg.fast_ctx().to_string()));
	out += &format!(
		"LAS_CFG_TERMINAL={}\n",
		shell_quote(cfg.terminal.as_deref().unwrap_or(""))
	);
	if let Some(compose) = &cfg.compose {
		let file = config::expand_tilde(&compose.file);
		let specs: Vec<String> = compose
			.services
			.iter()
			.map(|s| match s.port {
				Some(p) => format!("{}:{p}", s.name),
				None => format!("{}:", s.name),
			})
			.collect();
		out += &format!("LAS_CFG_COMPOSE_FILE={}\n", shell_quote(&file.to_string_lossy()));
		out += &format!("LAS_CFG_COMPOSE_SERVICES={}\n", shell_quote(&specs.join(" ")));
	}
	if let Some(app) = &cfg.web_app {
		let dir = app
			.dir
			.as_deref()
			.map(config::expand_tilde)
			.map(|p| p.to_string_lossy().into_owned())
			.unwrap_or_default();
		let cmd: Vec<String> = app.command.iter().map(|a| shell_quote(a)).collect();
		out += &format!("LAS_CFG_WEBAPP_NAME={}\n", shell_quote(&app.name));
		out += &format!("LAS_CFG_WEBAPP_URL={}\n", shell_quote(&app.url));
		out += &format!(
			"LAS_CFG_WEBAPP_PORT={}\n",
			shell_quote(&config::url_port(&app.url).to_string())
		);
		out += &format!("LAS_CFG_WEBAPP_HEALTH={}\n", shell_quote(&app.health_url()));
		out += &format!("LAS_CFG_WEBAPP_DIR={}\n", shell_quote(&dir));
		out += &format!("LAS_CFG_WEBAPP_LOG={}\n", shell_quote(&app.log_stem()));
		out += &format!(
			"LAS_CFG_WEBAPP_MATCH={}\n",
			shell_quote(app.match_cmdline.as_deref().unwrap_or(""))
		);
		out += &format!("LAS_CFG_WEBAPP_CMD=({})\n", cmd.join(" "));
	}
	out
}

fn hostname() -> String {
	std::fs::read_to_string("/proc/sys/kernel/hostname")
		.map(|h| h.trim().to_string())
		.unwrap_or_default()
}

fn open_terminal() -> DefaultTerminal {
	let terminal = ratatui::init();
	let _ = execute!(std::io::stdout(), EnableMouseCapture);
	terminal
}

fn close_terminal() {
	let _ = execute!(std::io::stdout(), DisableMouseCapture);
	ratatui::restore();
}

fn main() -> std::io::Result<()> {
	let args: Vec<String> = std::env::args().skip(1).collect();
	match args.first().map(String::as_str) {
		Some("--help" | "-h") => {
			println!(
				"ai-hub {}: terminal menu for local AI services and coding agent CLIs.",
				env!("CARGO_PKG_VERSION")
			);
			println!(
				"  ai-hub agents [--all]   AI CLIs installed here (--all: every known one): id, program, installed, aliases"
			);
			println!("  ai-hub --scan           read this machine's agent logs, save and print its summary as JSON");
			println!("  ai-hub stats            print the usage of every app on every machine (stats --help)");
			println!("  ai-hub config-env       print shell-quoted configuration for ai-cli and toggle");
			println!("  ai-hub --version        print version");
			return Ok(());
		}
		Some("--version" | "-V") => {
			println!("ai-hub {}", env!("CARGO_PKG_VERSION"));
			return Ok(());
		}
		// ai-cli's agent commands read the table from here.
		Some("agents") => {
			// A reader that stops early (awk on the first match) closes the pipe; that is not an error here.
			let mut out = std::io::stdout().lock();
			for cli in clis::ALL.iter().filter(|c| !c.id.is_empty()) {
				let found = clis::program(cli);
				if found.is_some() || args.get(1).is_some_and(|a| a == "--all") {
					let program = found.unwrap_or(cli.bins[0]);
					let _ = writeln!(
						out,
						"{}\t{program}\t{}\t{}",
						cli.id,
						u8::from(found.is_some()),
						cli.aliases.join(",")
					);
				}
			}
			return Ok(());
		}
		// Another machine asks this one for its summary rather than copying its logs.
		Some("--scan") => {
			let host = hostname();
			let mine: Vec<_> = agentstats::scan(&host).into_iter().filter(|s| s.host == host).collect();
			println!("{}", serde_json::to_string(&mine).unwrap_or_default());
			return Ok(());
		}
		Some("stats") => {
			if args.iter().any(|a| a == "--help" || a == "-h") {
				println!("{}", explorer::REPORT_HELP);
				return Ok(());
			}
			let rows = agentstats::all_rows(&agentstats::scan(&hostname()), &stats::load());
			match explorer::report(rows, &args[1..], Local::now().naive_local()) {
				Ok(text) => _ = writeln!(std::io::stdout(), "{text}"),
				Err(why) => {
					eprintln!("{why}\n{}", explorer::REPORT_HELP);
					std::process::exit(2);
				}
			}
			return Ok(());
		}
		Some("config-env") => {
			print!("{}", format_config_env(&config::load()));
			return Ok(());
		}
		Some(other) => {
			eprintln!("Unknown argument: {other} (run ai-hub --help)");
			std::process::exit(2);
		}
		None => {}
	}
	// A crash must not leave the terminal reporting the mouse.
	let hook = std::panic::take_hook();
	std::panic::set_hook(Box::new(move |info| {
		let _ = execute!(std::io::stdout(), DisableMouseCapture);
		hook(info);
	}));
	let mut terminal = open_terminal();
	let mut hub = Hub::new();
	// Every opening refreshes this machine's summary, so synced stats stay current.
	hub.want_agents();
	let result = hub.run(&mut terminal);
	close_terminal();
	result
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn todo_columns() {
		let todo = parse_todo("2 rotate api tokens 3w ago check before release");
		assert_eq!(
			[todo.number, todo.name, todo.age, todo.note],
			["2", "rotate api tokens", "3w", "check before release"]
		);
		let bare = parse_todo("5 docs-cleanup        3d ago");
		assert_eq!([bare.name, bare.age, bare.note], ["docs-cleanup", "3d", ""]);
	}

	#[test]
	fn routine_lines_are_hidden() {
		assert!(is_poll(
			"[GIN] 2026/10/11 - 03:05:21 | 200 |  5.98ms | 127.0.0.1 | GET      \"/api/tags\""
		));
		assert!(is_poll(
			"INFO:     127.0.0.1:36840 - \"GET /api/research/active HTTP/1.1\" 200 OK"
		));
		assert!(!is_poll(
			"[GIN] 2026/10/11 - 03:05:21 | 200 |  5.98ms | 127.0.0.1 | POST     \"/api/chat\""
		));
		assert!(!is_poll(
			"INFO:     127.0.0.1:36840 - \"GET /api/notes HTTP/1.1\" 500 Internal Server Error"
		));
		assert_eq!(clip("abcdef", 4), "abc…");
	}

	#[test]
	fn bars_fill_in_eighths() {
		let text = |r: f64| {
			bar(r, 4, GREEN)
				.iter()
				.map(|s| s.content.to_string())
				.collect::<String>()
		};
		assert_eq!(text(0.0), "    ");
		assert_eq!(text(1.0), "████");
		assert_eq!(text(0.5), "██  ");
		assert_eq!(text(1.0 / 32.0), "▏   ");
	}

	#[test]
	fn clip_keeps_display_cells_and_graphemes_intact() {
		assert_eq!(clip("界abc", 3), "界…");
		assert_eq!(clip("👨‍👩‍👧‍👦abc", 3), "👨‍👩‍👧‍👦…");
		assert_eq!(clip("anything", 0), "");
	}

	#[test]
	fn config_env_quotes_values_safely() {
		let cfg = Config {
			default_model: Some("qwen2.5:7b".into()),
			web_app: Some(config::WebApp {
				name: "Open WebUI".into(),
				url: "http://127.0.0.1:8088".into(),
				command: vec!["python3".into(), "-m".into(), "http.server".into()],
				..Default::default()
			}),
			..Default::default()
		};
		let env = format_config_env(&cfg);
		assert!(env.contains("LAS_CFG_DEFAULT_MODEL='qwen2.5:7b'"));
		assert!(env.contains("LAS_CFG_WEBAPP_PORT='8088'"));
		assert!(env.contains("LAS_CFG_WEBAPP_CMD=('python3' '-m' 'http.server')"));
	}

	#[test]
	fn default_menu_includes_core_items_without_config() {
		let menu = items(&Config::default());
		let titles: Vec<&str> = menu.iter().map(|i| i.title.as_str()).collect();
		assert!(titles.contains(&"AI on / off"));
		assert!(titles.contains(&"Studio popup"));
		assert!(titles.contains(&"Stats"));
		assert!(titles.contains(&"Models"));
		assert!(titles.contains(&"Logs"));
	}
}
