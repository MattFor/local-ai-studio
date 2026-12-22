//! Parts of the Stats screen that only show: the local model's replies, the plan limits, and how numbers are written.

use std::collections::BTreeMap;

use chrono::{Local, NaiveDate, TimeZone};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Cell, Gauge, Paragraph, Row, Table};
use unicode_width::UnicodeWidthStr;

use crate::md::{BLUE, DIM, GRAY, GREEN, PURPLE, RED, TEAL, TEXT, YELLOW};
use crate::stats::{self, Record};
use crate::usage;

pub fn panel(title: &str) -> Block<'_> {
	Block::bordered()
		.border_type(BorderType::Rounded)
		.border_style(Style::new().fg(DIM))
		.title(Span::styled(
			format!(" {title} "),
			Style::new().fg(BLUE).add_modifier(Modifier::BOLD),
		))
}

pub fn secs(s: f64) -> String {
	if s < 60.0 {
		format!("{s:.1}s")
	} else {
		format!("{}m{:02}s", (s / 60.0) as u64, (s % 60.0) as u64)
	}
}

fn day(ts: i64) -> NaiveDate {
	Local
		.timestamp_opt(ts, 0)
		.single()
		.map_or_else(|| Local::now().date_naive(), |t| t.date_naive())
}

pub fn duration(s: f64) -> String {
	match s as u64 {
		0..60 => format!("{s:.1}s"),
		60..3600 => format!("{}m{:02}s", s as u64 / 60, s as u64 % 60),
		n => format!("{}h{:02}m", n / 3600, n % 3600 / 60),
	}
}

pub fn bytes(n: u64) -> String {
	const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
	if n < 1024 {
		return format!("{n} B");
	}

	let mut value = n as f64;
	let mut unit = 0;
	while value >= 1024.0 && unit + 1 < UNITS.len() {
		value /= 1024.0;
		unit += 1;
	}
	// Promote values that would otherwise display as 1024.0 of the current unit.
	if value >= 1023.95 && unit + 1 < UNITS.len() {
		value /= 1024.0;
		unit += 1;
	}
	format!("{value:.1} {}", UNITS[unit])
}

pub fn gpu_share(size: u64, vram: u64) -> u64 {
	if size == 0 {
		return 0;
	}
	((vram as u128 * 100) / size as u128).min(100) as u64
}

/// Output tokens over the time spent generating them, so a long reply weighs what it took.
fn speed<'a>(records: impl Iterator<Item = &'a Record>) -> f64 {
	let (tokens, secs) = records.filter(|r| r.tok_s > 0.0).fold((0.0, 0.0), |(t, s), r| {
		(t + r.output_tokens as f64, s + r.output_tokens as f64 / r.tok_s)
	});
	if secs > 0.0 { tokens / secs } else { 0.0 }
}

fn mean(values: impl Iterator<Item = f64>) -> f64 {
	let (sum, n) = values.fold((0.0, 0u32), |(s, n), v| (s + v, n + 1));
	if n == 0 { 0.0 } else { sum / n as f64 }
}

pub fn compact(n: u64) -> String {
	match n {
		0..1_000 => n.to_string(),
		1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
		1_000_000..1_000_000_000 => format!("{:.1}M", n as f64 / 1e6),
		_ => format!("{:.1}B", n as f64 / 1e9),
	}
}

/// A row of headline numbers, one bordered card each.
fn cards(frame: &mut Frame, area: Rect, values: &[(&str, String)]) {
	let columns = Layout::horizontal(vec![Constraint::Ratio(1, values.len() as u32); values.len()]).split(area);
	for ((label, value), column) in values.iter().zip(columns.iter()) {
		let text = Paragraph::new(Line::from(Span::styled(
			value.clone(),
			Style::new().fg(YELLOW).add_modifier(Modifier::BOLD),
		)))
		.alignment(Alignment::Center);
		frame.render_widget(text.block(panel(label)), *column);
	}
}

pub fn when(ts: i64) -> String {
	Local
		.timestamp_opt(ts, 0)
		.single()
		.map_or(String::new(), |t| t.format("%d %b %H:%M").to_string())
}

/// A path under this user's home written with `~`, as the screens show paths.
fn tilde(path: &std::path::Path) -> String {
	let home = std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default());
	match path.strip_prefix(&home) {
		Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
		Ok(rest) => format!("~/{}", rest.display()),
		Err(_) => path.display().to_string(),
	}
}

/// A limit's percentage: whole numbers, with one decimal under 10 so 0.75% does not read as 1%.
pub fn percent(p: f64) -> String {
	if p < 10.0 && p.fract() != 0.0 {
		format!("{p:.1}%")
	} else {
		format!("{p:.0}%")
	}
}

/// A path for a narrow column: under the home it starts with `~`, and a long one keeps its end.
pub fn place(path: &str, width: usize) -> String {
	if path.is_empty() {
		return "(not recorded)".into();
	}
	let shown = tilde(std::path::Path::new(path));
	let chars: Vec<char> = shown.chars().collect();
	if chars.len() <= width {
		shown
	} else {
		let tail: String = chars[chars.len() - width.saturating_sub(1)..].iter().collect();
		format!("…{tail}")
	}
}

/// How many lines the plan limits take, with or without the worked-out line under each.
pub fn usage_height(rows: Option<&[usage::Row]>, paced: bool) -> u16 {
	let lines = rows.map_or(1, |rows| {
		let services = rows.chunk_by(|a, b| a.service == b.service).count();
		rows.len() + services + rows.iter().filter(|r| paced && !r.pace.is_empty()).count()
	});
	lines as u16 + 2
}

/// Plan usage of the cloud agents, `None` while it is being fetched. `back` colours a limit's line; returns where each
/// one is.
pub fn draw_usage(
	frame: &mut Frame,
	area: Rect,
	rows: Option<&[usage::Row]>,
	back: impl Fn(usize, Rect) -> Option<Color>,
) -> Vec<(usize, Rect)> {
	let block = panel("Cloud agents · plan usage");
	// On a short screen every limit stays visible and the worked-out lines under them give way.
	let show_pace = usage_height(rows, true) <= area.height;
	let inner = block.inner(area);
	let mut spots = Vec::new();
	frame.render_widget(block, area);
	let Some(rows) = rows else {
		frame.render_widget(
			Paragraph::new(Span::styled(
				"  asking every installed CLI for its limits…",
				Style::new().fg(GRAY),
			)),
			inner,
		);
		return spots;
	};
	let mut y = inner.y;
	let mut last = "";
	for (i, row) in rows.iter().enumerate() {
		if y + u16::from(row.service != last) >= inner.y + inner.height {
			break;
		}
		if row.service != last {
			let title = Rect {
				x: inner.x + 1,
				y,
				width: inner.width.saturating_sub(2),
				height: 1,
			};
			let mut said = format!("  {}", row.read());
			let from = format!("  from {}", usage::source(&row.service));
			if row.service.width() + said.width() + from.width() <= title.width.into() {
				said += &from;
			}
			frame.render_widget(
				Paragraph::new(Line::from(vec![
					Span::styled(
						row.service.clone(),
						Style::new().fg(PURPLE).add_modifier(Modifier::BOLD),
					),
					Span::styled(said, Style::new().fg(GRAY)),
				])),
				title,
			);
			y += 1;
			last = &row.service;
		}
		let whole = Rect {
			x: inner.x + 1,
			y,
			width: inner.width.saturating_sub(2),
			height: (1 + u16::from(show_pace && !row.pace.is_empty())).min(inner.y + inner.height - y),
		};
		if let Some(colour) = back(i, whole) {
			frame.buffer_mut().set_style(whole, Style::new().bg(colour));
		}
		spots.push((i, whole));
		let line = Rect {
			x: inner.x + 3,
			y,
			width: inner.width.saturating_sub(4),
			height: 1,
		};
		// A narrow screen shortens the bar before the reset time.
		let bar = (line.width.saturating_sub(18) / 3).clamp(8, 30);
		let [name, gauge, detail] =
			Layout::horizontal([Constraint::Length(18), Constraint::Length(bar), Constraint::Min(10)]).areas(line);
		frame.render_widget(
			Paragraph::new(Span::styled(row.label.clone(), Style::new().fg(TEXT))),
			name,
		);
		match row.percent {
			Some(p) => {
				let color = if p >= 90.0 {
					RED
				} else if p >= 70.0 {
					// Dark enough for the white number on it.
					Color::Rgb(176, 120, 0)
				} else {
					GREEN
				};
				let gauge_widget = Gauge::default()
					.gauge_style(Style::new().fg(color).bg(Color::Rgb(40, 40, 40)))
					.label(Span::styled(
						percent(p),
						Style::new().fg(Color::White).add_modifier(Modifier::BOLD),
					))
					.ratio((p / 100.0).clamp(0.0, 1.0));
				frame.render_widget(gauge_widget, gauge);
			}
			None => frame.render_widget(Paragraph::new(Span::styled("  —", Style::new().fg(DIM))), gauge),
		}
		frame.render_widget(
			Paragraph::new(Span::styled(format!("  {}", row.detail), Style::new().fg(GRAY))),
			detail,
		);
		y += 1;
		if show_pace && !row.pace.is_empty() && y < inner.y + inner.height {
			let under = Rect {
				x: inner.x + 3 + 18,
				y,
				width: inner.width.saturating_sub(4 + 18),
				height: 1,
			};
			frame.render_widget(
				Paragraph::new(Span::styled(row.pace.clone(), Style::new().fg(TEXT))),
				under,
			);
			y += 1;
		}
	}
	spots
}

/// Everything the stats screen shows, from wherever the caller got it.
pub struct View<'a> {
	pub records: &'a [Record],
	pub loaded: &'a [(String, u64, u64)],
	pub host: &'a str,
	/// Where `loaded` was asked: this machine or the peer it borrows models from.
	pub via: &'a str,
}

/// Draws the local model's replies; `scroll` moves the list of them and is kept within it, `back` colours a line of
/// the tables. Returns where each model (true) and machine (false) stands.
pub fn draw(
	frame: &mut Frame,
	area: Rect,
	view: &View,
	scroll: &mut usize,
	back: impl Fn(Rect) -> Option<Color>,
) -> Vec<(Rect, bool, String)> {
	let mut spots = Vec::new();
	let all = view.records;
	let chats: Vec<&Record> = all.iter().filter(|r| r.is_chat()).collect();
	if all.is_empty() {
		let text = vec![
			Line::default(),
			Line::from(Span::styled(
				"The local model gave no replies in this range.",
				Style::new().fg(GRAY),
			))
			.centered(),
			Line::from(Span::styled(
				format!("Stats live in {}.", tilde(&stats::dir())),
				Style::new().fg(DIM),
			))
			.centered(),
		];
		frame.render_widget(Paragraph::new(text).block(panel("Local replies")), area);
		return spots;
	}
	let [cards_area, tables, source] =
		Layout::vertical([Constraint::Length(3), Constraint::Min(5), Constraint::Length(1)]).areas(area);
	frame.render_widget(
		Paragraph::new(Span::styled(
			format!(
				" from {}/<machine>.jsonl · loaded models from Ollama on {}",
				tilde(&stats::dir()),
				view.via
			),
			Style::new().fg(GRAY),
		)),
		source,
	);

	let today = Local::now().date_naive();
	let sum = |f: fn(&Record) -> u64| all.iter().map(&f).sum::<u64>();
	let overall = speed(all.iter());
	let first = mean(
		chats
			.iter()
			.filter(|r| r.first_token_ms > 0)
			.map(|r| r.first_token_ms as f64 / 1000.0),
	);
	cards(
		frame,
		cards_area,
		&[
			("Replies", chats.len().to_string()),
			("Today", chats.iter().filter(|r| day(r.ts) == today).count().to_string()),
			("Time spent", duration(sum(|r| r.total_ms) as f64 / 1000.0)),
			("Tokens out", compact(sum(|r| r.output_tokens))),
			("Written", bytes(sum(|r| r.reply_bytes))),
			("Speed", format!("{overall:.0} tok/s")),
			("1st token", secs(first)),
		],
	);

	let [left, side] = Layout::horizontal([Constraint::Percentage(58), Constraint::Percentage(42)]).areas(tables);
	let header = |names: &[&'static str]| Row::new(names.iter().map(|n| Cell::from(*n))).style(Style::new().fg(GRAY));
	let mut by_model: BTreeMap<&str, Vec<&Record>> = BTreeMap::new();
	let mut by_host: BTreeMap<&str, Vec<&Record>> = BTreeMap::new();
	for record in &chats {
		by_model.entry(record.model.as_str()).or_default().push(record);
		by_host.entry(record.host.as_str()).or_default().push(record);
	}
	let rows = by_model.iter().map(|(model, rs)| {
		Row::new(vec![
			Cell::from(model.to_string()).style(Style::new().fg(PURPLE)),
			Cell::from(rs.len().to_string()),
			Cell::from(format!("{:.0}", speed(rs.iter().copied()))),
			Cell::from(secs(mean(rs.iter().map(|r| r.total_ms as f64 / 1000.0)))),
			Cell::from(compact(rs.iter().map(|r| r.output_tokens).sum())),
		])
		.style(Style::new().fg(TEXT))
	});
	let widths = [
		Constraint::Min(16),
		Constraint::Length(8),
		Constraint::Length(6),
		Constraint::Length(9),
		Constraint::Length(7),
	];
	let [models_area, recent_area] =
		Layout::vertical([Constraint::Length(by_model.len() as u16 + 3), Constraint::Min(3)]).areas(left);
	frame.render_widget(
		Table::new(rows, widths)
			.header(header(&["Model", "Replies", "tok/s", "avg time", "tokens"]))
			.block(panel("Models")),
		models_area,
	);
	let line_of = |area: Rect, i: usize| {
		Rect {
			x: area.x + 1,
			y: area.y + 2 + i as u16,
			width: area.width.saturating_sub(2),
			height: 1,
		}
		.intersection(Block::bordered().inner(area))
	};
	let models = by_model
		.keys()
		.enumerate()
		.map(|(i, m)| (line_of(models_area, i), true, m.to_string()));
	spots.extend(models);
	let shown = recent_area.height.saturating_sub(3) as usize;
	*scroll = (*scroll).min(chats.len().saturating_sub(shown));
	let rows = chats.iter().rev().skip(*scroll).take(shown).map(|r| {
		let when = Local
			.timestamp_opt(r.ts, 0)
			.single()
			.map_or(String::new(), |t| t.format("%d %b %H:%M").to_string());
		let extras = [
			(r.think, "thought"),
			(r.searches > 0, "web"),
			(r.pages > 0, "page"),
			(r.screens > 0, "screen"),
			(r.selections > 0, "selection"),
			(r.agents > 0, "agent"),
		]
		.iter()
		.filter(|(on, _)| *on)
		.map(|(_, what)| *what)
		.collect::<Vec<_>>()
		.join(" ");
		Row::new(vec![
			Cell::from(when).style(Style::new().fg(GRAY)),
			Cell::from(r.host.clone()).style(Style::new().fg(TEAL)),
			Cell::from(secs(r.total_ms as f64 / 1000.0)).style(Style::new().fg(YELLOW)),
			Cell::from(format!("{:.0}", r.tok_s)),
			Cell::from(extras).style(Style::new().fg(GRAY)),
		])
		.style(Style::new().fg(TEXT))
	});
	let widths = [
		Constraint::Length(13),
		Constraint::Length(13),
		Constraint::Length(7),
		Constraint::Length(6),
		Constraint::Min(8),
	];
	frame.render_widget(
		Table::new(rows, widths)
			.header(header(&["When", "Machine", "took", "tok/s", "used"]))
			.block(panel("Recent")),
		recent_area,
	);

	let loaded_height = view.loaded.len().max(1) as u16 + 2;
	let [hosts_area, lookups_area, loaded_area] = Layout::vertical([
		Constraint::Length(by_host.len() as u16 + 3),
		Constraint::Min(6),
		Constraint::Length(loaded_height),
	])
	.areas(side);
	let rows = by_host.iter().map(|(host, rs)| {
		let last = rs.iter().map(|r| r.ts).max().unwrap_or(0);
		let last = Local
			.timestamp_opt(last, 0)
			.single()
			.map_or(String::new(), |t| t.format("%d %b %H:%M").to_string());
		let mark = if *host == view.host { " (this)" } else { "" };
		Row::new(vec![
			Cell::from(format!("{host}{mark}")).style(Style::new().fg(TEAL)),
			Cell::from(rs.len().to_string()),
			Cell::from(last),
		])
		.style(Style::new().fg(TEXT))
	});
	let widths = [Constraint::Min(12), Constraint::Length(8), Constraint::Length(13)];
	frame.render_widget(
		Table::new(rows, widths)
			.header(header(&["Machine", "Replies", "last used"]))
			.block(panel("Machines")),
		hosts_area,
	);
	let hosts = by_host
		.keys()
		.enumerate()
		.map(|(i, h)| (line_of(hosts_area, i), false, h.to_string()));
	spots.extend(hosts);
	spots.retain(|(spot, ..)| !spot.is_empty());
	for (spot, ..) in &spots {
		if let Some(colour) = back(*spot) {
			frame.buffer_mut().set_style(*spot, Style::new().bg(colour));
		}
	}

	type Lookup<'a> = (&'a str, u64, fn(u64) -> String);
	let count = |kind: &str| all.iter().filter(|r| r.kind == kind).count() as u64;
	let lookups: [Lookup<'_>; 21] = [
		("replies stopped", count("stopped"), compact),
		("commands run", sum(|r| r.commands), compact),
		("code runs", sum(|r| r.code_runs), compact),
		("files read", sum(|r| r.files_read), compact),
		("files written", sum(|r| r.files_written), compact),
		("images viewed", sum(|r| r.images), compact),
		("terminal reads", sum(|r| r.terminals), compact),
		("window actions", sum(|r| r.window_actions), compact),
		("app controls", sum(|r| r.gui_actions), compact),
		("apps launched", sum(|r| r.launches), compact),
		("tracker uses", sum(|r| r.tracker), compact),
		("web searches", sum(|r| r.searches), compact),
		("pages read", sum(|r| r.pages), compact),
		("screens looked at", sum(|r| r.screens), compact),
		("selections read", sum(|r| r.selections), compact),
		("agents run", count("agent"), compact),
		("files moved", sum(|r| r.files_moved), compact),
		("thinking written", sum(|r| r.thinking_bytes), bytes),
		(
			"thinking capped",
			all.iter().filter(|r| r.capped).count() as u64,
			compact,
		),
		(
			"routed to deep",
			{
				let deep_model = crate::config::load().deep_model;
				all.iter()
					.filter(|r| r.routed && (r.deep || deep_model.as_deref() == Some(r.model.as_str())))
					.count() as u64
			},
			compact,
		),
		("prompt tokens read", sum(|r| r.prompt_tokens), compact),
	];
	// Only what happened, packed side by side: one per line overflowed the panel and hid the rest.
	let width = lookups_area.width.saturating_sub(2) as usize;
	let mut lines = vec![Line::default()];
	for (name, n, show) in lookups.iter().filter(|l| l.1 > 0) {
		let value = show(*n);
		let line = lines.last_mut().unwrap();
		let gap = if line.width() == 0 { 0 } else { 3 };
		if gap > 0 && line.width() + gap + value.len() + 1 + name.len() > width {
			lines.push(Line::default());
		} else if gap > 0 {
			line.push_span("   ");
		}
		let line = lines.last_mut().unwrap();
		line.push_span(Span::styled(value, Style::new().fg(YELLOW)));
		line.push_span(Span::styled(format!(" {name}"), Style::new().fg(GRAY)));
	}
	frame.render_widget(Paragraph::new(lines).block(panel("Lookups and agents")), lookups_area);

	let loaded: Vec<Line> = if view.loaded.is_empty() {
		vec![Line::from(Span::styled("nothing loaded", Style::new().fg(DIM)))]
	} else {
		view.loaded
			.iter()
			.map(|(name, size, vram)| {
				let place = match gpu_share(*size, *vram) {
					0 => "CPU only".to_string(),
					gpu => format!("{gpu}% GPU"),
				};
				Line::from(vec![
					Span::styled(name.clone(), Style::new().fg(PURPLE)),
					Span::styled(format!("  {}", bytes(*size)), Style::new().fg(TEXT)),
					Span::styled(format!("  {place}"), Style::new().fg(GRAY)),
				])
			})
			.collect()
	};
	frame.render_widget(
		Paragraph::new(loaded).block(panel(&format!("Loaded on {}", view.via))),
		loaded_area,
	);
	spots
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn compact_numbers() {
		assert_eq!(compact(999), "999");
		assert_eq!(compact(1500), "1.5k");
		assert_eq!(compact(2_500_000), "2.5M");
		assert_eq!(compact(3_200_000_000), "3.2B");
	}

	#[test]
	fn speed_weighs_each_reply_by_its_generation_time() {
		let reply = |output_tokens, tok_s| Record {
			output_tokens,
			tok_s,
			..Default::default()
		};
		// 100 tokens in 10 s and 10 tokens in 0.1 s: 110 / 10.1, not the 55 a plain mean gives.
		let records = [reply(100, 10.0), reply(10, 100.0), reply(0, 0.0)];
		assert!((speed(records.iter()) - 110.0 / 10.1).abs() < 1e-9);
		assert_eq!(speed([].iter()), 0.0);
	}

	#[test]
	fn byte_sizes_scale_across_units_without_rounding_up_to_1024() {
		assert_eq!(bytes(0), "0 B");
		assert_eq!(bytes(1023), "1023 B");
		assert_eq!(bytes(1024), "1.0 KiB");
		assert_eq!(bytes(1_048_575), "1.0 MiB");
		assert_eq!(bytes(1_048_576), "1.0 MiB");
		assert_eq!(bytes(1_073_741_824), "1.0 GiB");
		assert_eq!(bytes(1_099_511_627_776), "1.0 TiB");
	}

	#[test]
	fn gpu_percent_handles_zero_and_large_values() {
		assert_eq!(gpu_share(0, 0), 0);
		assert_eq!(gpu_share(0, 100), 0);
		assert_eq!(gpu_share(200, 50), 25);
		assert_eq!(gpu_share(u64::MAX, u64::MAX), 100);
		assert_eq!(gpu_share(10, 20), 100);
	}
}
