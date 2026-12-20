//! The desktop on this machine: windows and monitors (wmctrl, xdotool, xrandr) and tmux panes,
//! which can be read and typed into without touching any window.

use std::process::{Command, Stdio};
use std::time::Duration;

use crate::context::Output;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
	pub x: i64,
	pub y: i64,
	pub w: i64,
	pub h: i64,
}

impl Rect {
	fn contains(&self, x: i64, y: i64) -> bool {
		x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
	}
}

pub struct Monitor {
	pub area: Rect,
	pub work: Rect,
}

pub struct Window {
	pub id: u64,
	pub class: String,
	pub title: String,
	pub frame: Rect,
}

fn run(program: &str, args: &[&str]) -> Option<String> {
	let out = Command::new(program)
		.args(args)
		.env_remove("TMUX")
		.stdin(Stdio::null())
		.stderr(Stdio::null())
		.output()
		.ok()?;
	out.status
		.success()
		.then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

/// Fire and forget, with every stream detached so nothing lands in the TUI.
pub fn quiet(program: &str, args: &[&str]) {
	let _ = Command::new(program)
		.args(args)
		.env_remove("TMUX")
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.status();
}

/// Parses `xrandr --listactivemonitors` geometry fields like `1920/527x1080/296+0+0`.
fn parse_xrandr_monitors(output: &str) -> Vec<Monitor> {
	output
		.lines()
		.skip(1)
		.filter_map(|line| {
			let geom = line.split_whitespace().nth(2)?;
			let (size, rest) = geom.split_once('+')?;
			let (x, y) = rest.split_once('+')?;
			let (w_part, h_part) = size.split_once('x')?;
			let w: i64 = w_part.split('/').next()?.parse().ok()?;
			let h: i64 = h_part.split('/').next()?.parse().ok()?;
			let area = Rect {
				x: x.parse().ok()?,
				y: y.parse().ok()?,
				w,
				h,
			};
			Some(Monitor { area, work: area })
		})
		.collect()
}

/// Active monitors from `xrandr --listactivemonitors`, falling back to `xdotool getdisplaygeometry`.
pub fn monitors() -> Vec<Monitor> {
	if let Some(output) = run("xrandr", &["--listactivemonitors"]) {
		let found = parse_xrandr_monitors(&output);
		if !found.is_empty() {
			return found;
		}
	}
	let (w, h) = run("xdotool", &["getdisplaygeometry"])
		.and_then(|s| {
			let mut it = s.split_whitespace().map(|n| n.parse::<i64>().ok());
			Some((it.next()??, it.next()??))
		})
		.unwrap_or((1920, 1080));
	let area = Rect { x: 0, y: 0, w, h };
	vec![Monitor { area, work: area }]
}

pub fn windows() -> Vec<Window> {
	let Some(list) = run("wmctrl", &["-lGx"]) else {
		return Vec::new();
	};
	list.lines()
		.filter_map(|line| {
			let mut fields = line.split_whitespace();
			let id = u64::from_str_radix(fields.next()?.trim_start_matches("0x"), 16).ok()?;
			let desktop: i64 = fields.next()?.parse().ok()?;
			let nums: Vec<i64> = (0..4).filter_map(|_| fields.next()?.parse().ok()).collect();
			let class = fields.next()?.to_string();
			let _host = fields.next();
			let title = fields.collect::<Vec<_>>().join(" ");
			if desktop < 0 || nums.len() < 4 || class.contains("xfce4-panel") || class.contains("xfdesktop") {
				return None;
			}
			Some(Window {
				id,
				class,
				title,
				frame: Rect {
					x: nums[0],
					y: nums[1],
					w: nums[2],
					h: nums[3],
				},
			})
		})
		.collect()
}

fn monitor_of(rect: &Rect, monitors: &[Monitor]) -> usize {
	let (cx, cy) = (rect.x + rect.w / 2, rect.y + rect.h / 2);
	monitors.iter().position(|m| m.area.contains(cx, cy)).unwrap_or(0)
}

fn states(id: u64) -> String {
	let raw = run("xprop", &["-id", &id.to_string(), "_NET_WM_STATE"]).unwrap_or_default();
	let mut out = Vec::new();
	if raw.contains("MAXIMIZED_VERT") && raw.contains("MAXIMIZED_HORZ") {
		out.push("maximized");
	}
	if raw.contains("FULLSCREEN") {
		out.push("fullscreen");
	}
	if raw.contains("HIDDEN") {
		out.push("minimized");
	}
	out.join(", ")
}

pub fn target() -> Option<u64> {
	std::fs::read_to_string(crate::state_dir().join("target-window"))
		.ok()?
		.trim()
		.parse()
		.ok()
}

pub fn active_window() -> Option<u64> {
	run("xdotool", &["getactivewindow"])?.trim().parse().ok()
}

pub fn own_window() -> Option<u64> {
	std::env::var("WINDOWID").ok()?.parse().ok()
}

pub fn list_windows() -> Output {
	let monitors = monitors();
	let mut text = String::from("Monitors (numbered for the window tool):\n");
	for (i, m) in monitors.iter().enumerate() {
		text += &format!(
			"  monitor {}: {}x{} at {},{}\n",
			i + 1,
			m.area.w,
			m.area.h,
			m.area.x,
			m.area.y
		);
	}
	text += "Windows:\n";
	let (target, own) = (target(), own_window());
	for w in windows() {
		let mut notes = vec![format!("monitor {}", monitor_of(&w.frame, &monitors) + 1)];
		let state = states(w.id);
		if !state.is_empty() {
			notes.push(state);
		}
		if Some(w.id) == target {
			notes.push("THE USER'S WINDOW (\"this window\")".into());
		}
		if Some(w.id) == own {
			notes.push("this chat popup".into());
		}
		text += &format!(
			"  0x{:08x}  {}  \"{}\"  ({})\n",
			w.id,
			w.class,
			w.title,
			notes.join(", ")
		);
	}
	text += "If tmux is running, read terminal panes with read_terminal instead of screenshots.\n";
	Output::text("listed the windows", text)
}

/// "current"/empty means the window the user came from; otherwise a window id or part of a title or class.
fn find_window(query: &str) -> Option<Window> {
	let all = windows();
	let query = query.trim();
	let this = [
		"current",
		"this",
		"this window",
		"current window",
		"my window",
		"the window",
		"active",
		"active window",
	];
	let wanted = if query.is_empty() || this.contains(&query.to_lowercase().as_str()) {
		target()?
	} else if let Some(id) = query
		.strip_prefix("0x")
		.and_then(|h| u64::from_str_radix(h, 16).ok())
		.or_else(|| query.parse().ok())
	{
		id
	} else {
		let q = query.to_lowercase();
		let own = own_window();
		return all.into_iter().find(|w| {
			Some(w.id) != own && (w.title.to_lowercase().contains(&q) || w.class.to_lowercase().contains(&q))
		});
	};
	all.into_iter().find(|w| w.id == wanted)
}

/// _NET_FRAME_EXTENTS as (left, right, top, bottom).
fn extents(id: u64) -> (i64, i64, i64, i64) {
	let raw = run("xprop", &["-id", &id.to_string(), "_NET_FRAME_EXTENTS"]).unwrap_or_default();
	let n: Vec<i64> = raw
		.split('=')
		.nth(1)
		.unwrap_or("")
		.split(',')
		.filter_map(|v| v.trim().parse().ok())
		.collect();
	if n.len() == 4 {
		(n[0], n[1], n[2], n[3])
	} else {
		(0, 0, 0, 0)
	}
}

/// Moves a frame to `rect`; EWMH window managers take the frame position with the client size.
fn place(id: u64, rect: Rect) {
	let (l, r, t, b) = extents(id);
	let hex = format!("0x{id:08x}");
	quiet(
		"wmctrl",
		&["-ir", &hex, "-b", "remove,maximized_vert,maximized_horz,fullscreen"],
	);
	let geometry = format!(
		"0,{},{},{},{}",
		rect.x,
		rect.y,
		(rect.w - l - r).max(50),
		(rect.h - t - b).max(50)
	);
	quiet("wmctrl", &["-ir", &hex, "-e", &geometry]);
}

pub fn window_action(query: &str, action: &str, monitor: Option<&str>) -> Output {
	let action = match action.trim().to_lowercase().as_str() {
		"raise" | "front" | "activate" | "show" | "unminimize" | "bring_to_front" => "focus".to_string(),
		"maximise" | "fill" => "maximize".into(),
		"minimise" | "hide" => "minimize".into(),
		"centre" => "center".into(),
		other => other.to_string(),
	};
	let action = action.as_str();
	let Some(window) = find_window(query) else {
		return Output::text(
			"could not find that window",
			"No such window. Call list_windows to see what is open.",
		);
	};
	let monitors = monitors();
	let current = monitor_of(&window.frame, &monitors);
	let destination = match monitor.map(str::trim).filter(|m| !m.is_empty()) {
		None => current,
		Some("other" | "next") => (current + 1) % monitors.len(),
		Some(n) => match n.parse::<usize>() {
			Ok(n) if (1..=monitors.len()).contains(&n) => n - 1,
			_ => {
				return Output::text(
					"bad monitor",
					format!("There are {} monitors, numbered from 1.", monitors.len()),
				);
			}
		},
	};
	let work = monitors[destination].work;
	let hex = format!("0x{:08x}", window.id);
	// Everything but minimize and close also brings the window to the front, restoring it when it is minimized.
	if !matches!(action, "minimize" | "close") {
		quiet("wmctrl", &["-ia", &hex]);
	}
	if destination != current {
		let w = window.frame.w.min(work.w);
		let h = window.frame.h.min(work.h);
		place(
			window.id,
			Rect {
				x: work.x + (work.w - w) / 2,
				y: work.y + (work.h - h) / 2,
				w,
				h,
			},
		);
	}
	match action {
		"maximize" => quiet("wmctrl", &["-ir", &hex, "-b", "add,maximized_vert,maximized_horz"]),
		"fullscreen" => quiet("wmctrl", &["-ir", &hex, "-b", "add,fullscreen"]),
		"restore" => quiet(
			"wmctrl",
			&["-ir", &hex, "-b", "remove,maximized_vert,maximized_horz,fullscreen"],
		),
		"minimize" => quiet("xdotool", &["windowminimize", &window.id.to_string()]),
		"focus" => {}
		"center" => {
			let (w, h) = (window.frame.w.min(work.w), window.frame.h.min(work.h));
			place(
				window.id,
				Rect {
					x: work.x + (work.w - w) / 2,
					y: work.y + (work.h - h) / 2,
					w,
					h,
				},
			);
		}
		"left_half" => place(window.id, Rect { w: work.w / 2, ..work }),
		"right_half" => place(
			window.id,
			Rect {
				x: work.x + work.w / 2,
				w: work.w - work.w / 2,
				..work
			},
		),
		"move" => {}
		"close" => quiet("wmctrl", &["-ic", &hex]),
		other => return Output::text(format!("unknown window action {other}"), "Unknown action."),
	}
	std::thread::sleep(Duration::from_millis(250));
	let after = windows().into_iter().find(|w| w.id == window.id);
	let now = after.map_or("it is gone now".into(), |w| {
		format!(
			"it is now {}x{} at {},{} on monitor {}",
			w.frame.w,
			w.frame.h,
			w.frame.x,
			w.frame.y,
			monitor_of(&w.frame, &monitors) + 1
		)
	});
	let moved = if destination != current {
		format!(" on monitor {}", destination + 1)
	} else {
		String::new()
	};
	Output::text(
		format!("{action} \"{}\"{moved}", window.title),
		format!("Done: {action} on \"{}\" ({}); {now}.", window.title, window.class),
	)
}

pub fn list_terminals() -> Output {
	let format = "#{session_name}:#{window_index}.#{pane_index}\t#{pane_current_command}\t#{pane_current_path}\t#{pane_title}\t#{?pane_active,active,}";
	match run("tmux", &["list-panes", "-a", "-F", format]) {
		Some(list) if !list.trim().is_empty() => Output::text(
			"listed the terminals",
			format!("tmux panes (target, program, folder, title):\n{list}Read one with read_terminal(target)."),
		),
		_ => Output::text("no terminals found", "No tmux server is running on this machine."),
	}
}

/// The visible screen plus scrollback of a pane, even when its window is minimized.
pub fn read_terminal(target: &str, lines: usize) -> Output {
	let start = format!("-{}", lines.clamp(10, 2000));
	match run("tmux", &["capture-pane", "-p", "-J", "-t", target, "-S", &start]) {
		Some(text) => {
			let chars: Vec<char> = text.trim_end().chars().collect();
			let tail: String = chars[chars.len().saturating_sub(16_000)..].iter().collect();
			Output::text(format!("read terminal {target}"), tail)
		}
		None => Output::text(
			format!("no terminal {target}"),
			"No such tmux pane; call list_terminals.",
		),
	}
}

pub fn type_in_terminal(target: &str, text: &str, enter: bool) -> Output {
	if run("tmux", &["send-keys", "-t", target, "-l", text]).is_none() {
		return Output::text(
			format!("no terminal {target}"),
			"No such tmux pane; call list_terminals.",
		);
	}
	if enter {
		quiet("tmux", &["send-keys", "-t", target, "Enter"]);
	}
	std::thread::sleep(Duration::from_millis(600));
	let screen = read_terminal(target, 40);
	Output::text(
		format!("typed into {target}"),
		format!("Typed. The pane now shows:\n{}", screen.text),
	)
}

/// Drives a GUI app like a person would: focus its window, press keys, type or click, then look at the result.
/// Focus leaves the popup (which hides itself) and comes back afterwards.
pub fn gui(query: &str, action: &str, text: &str, x: i64, y: i64) -> Output {
	let Some(window) = find_window(query) else {
		return Output::text(
			"could not find that window",
			"No such window. Call list_windows to see what is open.",
		);
	};
	let id = window.id.to_string();
	quiet("wmctrl", &["-ia", &format!("0x{:08x}", window.id)]);
	std::thread::sleep(Duration::from_millis(350));
	let done = match action {
		"keys" => {
			let mut args = vec!["key", "--clearmodifiers", "--delay", "40"];
			args.extend(text.split_whitespace());
			quiet("xdotool", &args);
			format!("pressed {text}")
		}
		"type" => {
			quiet("xdotool", &["type", "--clearmodifiers", "--delay", "12", "--", text]);
			format!("typed {} characters", text.chars().count())
		}
		"click" => {
			quiet(
				"xdotool",
				&[
					"mousemove",
					"--window",
					&id,
					&x.to_string(),
					&y.to_string(),
					"click",
					"1",
				],
			);
			format!("clicked at {x},{y}")
		}
		"look" => "looked".into(),
		other => return Output::text(format!("unknown gui action {other}"), "Use keys, type, click or look."),
	};
	std::thread::sleep(Duration::from_millis(700));
	let shot = crate::context::png(&["-window", &id], 1600);
	if let Some(own) = own_window() {
		quiet("wmctrl", &["-ia", &format!("0x{own:08x}")]);
	}
	let label = format!("{done} in \"{}\"", window.title);
	match shot {
		Some(image) => Output {
			text: format!(
				"Done ({done}) in {} \"{}\". Screenshot of the window afterwards attached; click coordinates are relative to it.",
				window.class, window.title
			),
			images: vec![image],
			label,
		},
		None => Output::text(
			label,
			format!("Done ({done}), but the window could not be captured afterwards."),
		),
	}
}

/// wpctl's form of a volume request: "50" or "50%" sets it, "+5" or "-5%" steps it, "up" and "down" step by 5%.
fn volume_arg(level: &str) -> Option<String> {
	let level = level.trim().trim_end_matches('%').trim();
	let (sign, number) = match level {
		"up" => ("+", "5"),
		"down" => ("-", "5"),
		_ => match level.strip_prefix('+').or_else(|| level.strip_prefix('-')) {
			Some(rest) => (&level[..1], rest.trim()),
			None => ("", level),
		},
	};
	let n: f64 = number.parse().ok().filter(|n: &f64| n.is_finite() && *n >= 0.0)?;
	Some(format!("{n}%{sign}"))
}

/// What is playing (any MPRIS player: browsers, Spotify, mpv) and the output volume; with an action, controls them first.
pub fn media(action: &str, level: &str, player: &str) -> Output {
	let mut select = Vec::new();
	if !player.is_empty() {
		select.extend(["-p", player]);
	}
	let done = match action {
		"status" => None,
		"play_pause" | "play" | "pause" | "next" | "previous" | "stop" => {
			let command = if action == "play_pause" { "play-pause" } else { action };
			let mut args = select.clone();
			args.push(command);
			if run("playerctl", &args).is_none() {
				return Output::text("no media player", "No media player is running (or that player is not).");
			}
			Some(command.to_string())
		}
		"volume" => {
			let Some(arg) = volume_arg(level) else {
				return Output::text(
					format!("could not read the volume {level}"),
					"Give level like 40, 40%, +10 or -5%.",
				);
			};
			quiet("wpctl", &["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", &arg]);
			Some(format!("volume {arg}"))
		}
		"mute" => {
			quiet("wpctl", &["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"]);
			Some("mute toggled".into())
		}
		other => {
			return Output::text(
				format!("unknown media action {other}"),
				"Use status, play_pause, play, pause, next, previous, stop, volume or mute.",
			);
		}
	};
	if done.is_some() {
		std::thread::sleep(Duration::from_millis(300));
	}
	let format =
		"{{playerName}}: {{status}} · {{artist}} – {{title}} [{{duration(position)}} / {{duration(mpris:length)}}]";
	let mut args = if select.is_empty() { vec!["-a"] } else { select.clone() };
	args.extend(["metadata", "--format", format]);
	// Browsers often report no length, which would leave a half-empty "[1:23 / ]".
	let playing = run("playerctl", &args)
		.filter(|s| !s.trim().is_empty())
		.map(|s| {
			s.lines()
				.map(|l| match l.rsplit_once(" [") {
					Some((head, _)) if l.ends_with(" / ]") => format!("{head}\n"),
					_ => format!("{l}\n"),
				})
				.collect()
		})
		.unwrap_or_else(|| "Nothing is playing.\n".to_string());
	// "Volume: 0.85 [MUTED]"
	let volume = run("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"]).map_or("volume unknown".into(), |v| {
		let mut parts = v.split_whitespace().skip(1);
		let level = parts.next().and_then(|n| n.parse::<f64>().ok()).unwrap_or(0.0);
		let muted = if parts.next().is_some() { ", muted" } else { "" };
		format!("volume {:.0}%{muted}", level * 100.0)
	});
	let label = done.clone().unwrap_or_else(|| "checked what is playing".into());
	let text = match done {
		Some(done) => format!("Done: {done}.\n{playing}Output {volume}."),
		None => format!("{playing}Output {volume}."),
	};
	Output::text(label, text)
}

/// Opens a URL, file or program fully detached, so it outlives the popup and its output never reaches the TUI.
pub fn launch(target: &str) -> Output {
	let target = target.trim();
	let path = crate::exec::expand(target);
	let mut cmd = Command::new("setsid");
	if target.starts_with("http://") || target.starts_with("https://") || path.exists() {
		cmd.args(["-f", "xdg-open"]).arg(if path.exists() {
			path.to_string_lossy().to_string()
		} else {
			target.to_string()
		});
	} else {
		cmd.args(["-f", "bash", "-c", target]).current_dir(crate::exec::home());
	}
	let started = cmd
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.status()
		.is_ok_and(|s| s.success());
	if started {
		Output::text(
			format!("launched {target}"),
			format!("Started {target}. Use list_windows to find its window."),
		)
	} else {
		Output::text(format!("could not launch {target}"), "Launching failed.")
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn xrandr_monitors_parse_active_outputs() {
		let sample = "\
Monitors: 2
 0: +*DP-1 2560/597x1440/336+0+0  DP-1
 1: +HDMI-1 1920/527x1080/296+2560+180  HDMI-1
";
		let found = parse_xrandr_monitors(sample);
		assert_eq!(found.len(), 2);
		assert_eq!(
			found[0].area,
			Rect {
				x: 0,
				y: 0,
				w: 2560,
				h: 1440
			}
		);
		assert_eq!(
			found[1].area,
			Rect {
				x: 2560,
				y: 180,
				w: 1920,
				h: 1080
			}
		);
	}

	#[test]
	fn volume_requests() {
		assert_eq!(volume_arg("50").as_deref(), Some("50%"));
		assert_eq!(volume_arg("40%").as_deref(), Some("40%"));
		assert_eq!(volume_arg("+10").as_deref(), Some("10%+"));
		assert_eq!(volume_arg("-5%").as_deref(), Some("5%-"));
		assert_eq!(volume_arg("up").as_deref(), Some("5%+"));
		assert_eq!(volume_arg("loud"), None);
		assert_eq!(volume_arg("--5"), None);
	}
}
