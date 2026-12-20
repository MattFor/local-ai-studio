//! The stats screen, shared by Local AI Studio's Stats tab and ai-hub's Stats panel.

use std::collections::BTreeMap;

use chrono::{Days, Local, NaiveDate, TimeZone, Timelike};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Bar, BarChart, BarGroup, Block, BorderType, Cell, Gauge, Paragraph, Row, Table, Wrap};

use crate::agentstats;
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

/// The last two weeks as bars, today in green.
fn per_day(frame: &mut Frame, area: Rect, title: &str, count: impl Fn(NaiveDate) -> u64) {
	let days = 14u64;
	let today = Local::now().date_naive();
	let bars: Vec<Bar> = (0..days)
		.rev()
		.map(|back| {
			let date = today.checked_sub_days(Days::new(back)).unwrap_or(today);
			Bar::default()
				.value(count(date))
				.label(Line::from(date.format("%d").to_string()))
				.style(Style::new().fg(if back == 0 { GREEN } else { BLUE }))
		})
		.collect();
	let bar_width = ((area.width.saturating_sub(2) / days as u16).saturating_sub(1)).clamp(1, 6);
	let chart = BarChart::default()
		.block(panel(title))
		.bar_width(bar_width)
		.bar_gap(1)
		.value_style(Style::new().fg(Color::Black).bg(BLUE))
		.label_style(Style::new().fg(GRAY))
		.data(BarGroup::default().bars(&bars));
	frame.render_widget(chart, area);
}

fn when(ts: i64) -> String {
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

/// Which machine each summary describes, how it got here and what was read on it.
fn sources(summaries: &[agentstats::Summary], host: &str) -> Paragraph<'static> {
	let lines: Vec<Line> = summaries
		.iter()
		.map(|s| {
			let how = if !s.pulled_by.is_empty() {
				format!("fetched over SSH by {}", s.pulled_by)
			} else if s.host == host {
				"this machine".to_string()
			} else {
				"synced from another machine".to_string()
			};
			let mut spans = vec![
				Span::styled(s.host.clone(), Style::new().fg(TEAL).add_modifier(Modifier::BOLD)),
				Span::styled(format!(" · {how}, read {} · ", when(s.scanned)), Style::new().fg(GRAY)),
			];
			if s.sources.is_empty() {
				spans.push(Span::styled("no agent logs", Style::new().fg(DIM)));
			}
			// One entry per agent: its name, then every place it was read from.
			let mut agents: Vec<&str> = Vec::new();
			for source in &s.sources {
				if !agents.contains(&source.agent.as_str()) {
					agents.push(&source.agent);
				}
			}
			for (i, agent) in agents.iter().enumerate() {
				if i > 0 {
					spans.push(Span::styled(" · ", Style::new().fg(GRAY)));
				}
				spans.push(Span::styled(format!("{agent} "), Style::new().fg(PURPLE)));
				let places: Vec<String> = s
					.sources
					.iter()
					.filter(|source| source.agent == *agent)
					.map(|source| match source.files {
						0 => source.place.clone(),
						1 => format!("{} (1 log)", source.place),
						n => format!("{} ({n} logs)", source.place),
					})
					.collect();
				spans.push(Span::styled(places.join(", "), Style::new().fg(TEXT)));
			}
			Line::from(spans)
		})
		.collect();
	Paragraph::new(lines).wrap(Wrap { trim: true }).block(panel("Sources"))
}

/// The stretches of time the agents screen sums over, cycled with `f`.
pub const RANGES: [&str; 6] = [
	"last 24 hours",
	"today",
	"last 7 days",
	"last 30 days",
	"this month",
	"all time",
];

/// Whether a row's hour falls in `RANGES[range]` as seen at `now`.
pub fn in_range(r: &agentstats::Row, range: usize, now: chrono::NaiveDateTime) -> bool {
	let Ok(day) = NaiveDate::parse_from_str(&r.day, "%Y-%m-%d") else {
		return range >= RANGES.len() - 1;
	};
	let today = now.date();
	let days_back = (today - day).num_days();
	match range {
		// The hour's bucket overlaps the last 24 hours.
		0 => day
			.and_hms_opt(u32::from(r.hour), 0, 0)
			.is_some_and(|start| now - start < chrono::TimeDelta::hours(25)),
		1 => day == today,
		2 => days_back < 7,
		3 => days_back < 30,
		4 => r.day.get(..7) == Some(&today.format("%Y-%m").to_string()),
		_ => true,
	}
}

/// Bars with their own labels, the last one highlighted; values print compact so millions fit. Only the newest that
/// fit two cells wide (labels like "14") are drawn.
fn bars(frame: &mut Frame, area: Rect, title: &str, values: &[(String, u64)]) {
	// Inside the borders each bar takes its width plus a one-cell gap.
	let inner = area.width.saturating_sub(2);
	let fit = ((inner + 1) / 3).max(1) as usize;
	let values = &values[values.len().saturating_sub(fit)..];
	let count = values.len().max(1) as u16;
	let bars: Vec<Bar> = values
		.iter()
		.enumerate()
		.map(|(i, (label, value))| {
			Bar::default()
				.value(*value)
				.text_value(if *value == 0 { String::new() } else { compact(*value) })
				.label(Line::from(label.clone()))
				.style(Style::new().fg(if i + 1 == values.len() { GREEN } else { BLUE }))
		})
		.collect();
	let bar_width = ((inner + 1) / count).saturating_sub(1).clamp(1, 6);
	let chart = BarChart::default()
		.block(panel(title))
		.bar_width(bar_width)
		.bar_gap(1)
		.value_style(Style::new().fg(Color::Black).bg(BLUE))
		.label_style(Style::new().fg(GRAY))
		.data(BarGroup::default().bars(&bars));
	frame.render_widget(chart, area);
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
fn place(path: &str, width: usize) -> String {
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

/// Every model in use on every machine over `RANGES[range]`: who used it (app, model), where (machine, folder) and
/// how much. `summaries` is `None` while the first read runs.
pub fn draw_agents(
	frame: &mut Frame,
	area: Rect,
	summaries: Option<&[agentstats::Summary]>,
	records: &[Record],
	host: &str,
	range: usize,
) {
	let all = agentstats::all_rows(summaries.unwrap_or_default(), records);
	let now = Local::now().naive_local();
	let rows: Vec<&agentstats::Row> = all.iter().filter(|r| in_range(r, range, now)).collect();
	let span = RANGES[range.min(RANGES.len() - 1)];
	let Some(summaries) = summaries.filter(|_| !rows.is_empty()) else {
		let text = if summaries.is_none() {
			"reading the agents' logs…".to_string()
		} else {
			format!("Nothing used in the {span} on any machine. f changes the range.")
		};
		frame.render_widget(
			Paragraph::new(Span::styled(format!("  {text}"), Style::new().fg(GRAY))).block(panel("Agents")),
			area,
		);
		return;
	};
	let mut by_agent: BTreeMap<(&str, &str), agentstats::Row> = BTreeMap::new();
	let mut by_model: BTreeMap<&str, agentstats::Row> = BTreeMap::new();
	let mut by_project: BTreeMap<(&str, &str), agentstats::Row> = BTreeMap::new();
	let mut total = agentstats::Row::default();
	for &r in &rows {
		by_agent.entry((&r.agent, &r.host)).or_default().add(r);
		if !r.model.is_empty() {
			by_model.entry(&r.model).or_default().add(r);
		}
		by_project.entry((&r.project, &r.host)).or_default().add(r);
		total.add(r);
	}
	// Most tokens first; apps that keep no token counts sort by prompts.
	let heaviest = |r: &agentstats::Row| std::cmp::Reverse((r.input + r.output, r.prompts));
	let mut agents: Vec<_> = by_agent.into_iter().collect();
	agents.sort_by_key(|(_, r)| heaviest(r));
	let mut projects: Vec<_> = by_project.into_iter().collect();
	projects.sort_by_key(|(_, r)| heaviest(r));
	let mut models: Vec<_> = by_model.into_iter().collect();
	models.sort_by_key(|(_, r)| heaviest(r));
	let sources = sources(summaries, host);
	let sources_height = (sources.line_count(area.width.saturating_sub(2)) as u16).min(area.height / 6);
	let [top, agents_area, bottom, sources_area] = Layout::vertical([
		Constraint::Length(3),
		Constraint::Length((agents.len() as u16 + 3).min(area.height / 3)),
		Constraint::Min(7),
		Constraint::Length(sources_height),
	])
	.areas(area);
	frame.render_widget(sources, sources_area);
	let from_cache = if total.input > 0 {
		total.cached as f64 * 100.0 / total.input as f64
	} else {
		0.0
	};
	cards(
		frame,
		top,
		&[
			("Sessions", compact(total.sessions)),
			("Prompts", compact(total.prompts)),
			("Requests", compact(total.requests)),
			("Tokens in", compact(total.input)),
			("From cache", format!("{from_cache:.0}%")),
			("Tokens out", compact(total.output)),
			("Written", bytes(total.written)),
		],
	);
	let header = |names: &[&'static str]| Row::new(names.iter().map(|n| Cell::from(*n))).style(Style::new().fg(GRAY));
	// Cursor keeps no token counts, so its empty columns say so instead of showing 0.
	let tokens = |r: &agentstats::Row, n: u64| {
		if r.requests + r.input + r.output == 0 {
			"—".to_string()
		} else {
			compact(n)
		}
	};
	let agent_rows = agents.iter().map(|((agent, machine), r)| {
		let mark = if *machine == host { " (this)" } else { "" };
		Row::new(vec![
			Cell::from(agent.to_string()).style(Style::new().fg(PURPLE)),
			Cell::from(format!("{machine}{mark}")).style(Style::new().fg(TEAL)),
			Cell::from(compact(r.sessions)),
			Cell::from(compact(r.prompts)),
			Cell::from(tokens(r, r.requests)),
			Cell::from(tokens(r, r.input)),
			Cell::from(tokens(r, r.output)),
			Cell::from(written(r)),
			Cell::from(when(r.last)).style(Style::new().fg(GRAY)),
		])
		.style(Style::new().fg(TEXT))
	});
	let widths = [
		Constraint::Min(12),
		Constraint::Length(20),
		Constraint::Length(9),
		Constraint::Length(8),
		Constraint::Length(9),
		Constraint::Length(8),
		Constraint::Length(8),
		Constraint::Length(9),
		Constraint::Length(13),
	];
	frame.render_widget(
		Table::new(agent_rows, widths)
			.header(header(&[
				"App",
				"Machine",
				"Sessions",
				"Prompts",
				"Requests",
				"In",
				"Out",
				"Written",
				"last used",
			]))
			.block(panel(&format!("Who · {span} · f changes it"))),
		agents_area,
	);
	// The chart needs room; on a narrow screen the two tables share the width.
	let wide = bottom.width >= 120;
	let parts: &[Constraint] = if wide {
		&[
			Constraint::Percentage(30),
			Constraint::Percentage(45),
			Constraint::Percentage(25),
		]
	} else {
		&[Constraint::Percentage(45), Constraint::Percentage(55)]
	};
	let columns = Layout::horizontal(parts).split(bottom);
	let model_rows = models.iter().map(|(model, r)| {
		Row::new(vec![
			Cell::from(model.to_string()).style(Style::new().fg(PURPLE)),
			Cell::from(compact(r.requests)),
			Cell::from(compact(r.input)),
			Cell::from(compact(r.output)),
		])
		.style(Style::new().fg(TEXT))
	});
	let widths = [
		Constraint::Min(12),
		Constraint::Length(8),
		Constraint::Length(7),
		Constraint::Length(6),
	];
	frame.render_widget(
		Table::new(model_rows, widths)
			.header(header(&["Model", "Requests", "In", "Out"]))
			.block(panel("Models")),
		columns[0],
	);
	let name_width = (columns[1].width as usize)
		.saturating_sub(2 + 12 + 7 + 7 + 6 + 4)
		.max(12);
	let project_rows = projects.iter().map(|((project, machine), r)| {
		Row::new(vec![
			Cell::from(place(project, name_width)).style(Style::new().fg(PURPLE)),
			Cell::from(machine.to_string()).style(Style::new().fg(TEAL)),
			Cell::from(compact(r.prompts)),
			Cell::from(tokens(r, r.input)),
			Cell::from(tokens(r, r.output)),
		])
		.style(Style::new().fg(TEXT))
	});
	let widths = [
		Constraint::Min(12),
		Constraint::Length(12),
		Constraint::Length(7),
		Constraint::Length(7),
		Constraint::Length(6),
	];
	frame.render_widget(
		Table::new(project_rows, widths)
			.header(header(&["Where", "Machine", "Prompts", "In", "Out"]))
			.block(panel("Where")),
		columns[1],
	);
	if wide {
		let used = |pick: &dyn Fn(&agentstats::Row) -> bool| {
			all.iter().filter(|r| pick(r)).map(|r| r.input + r.output).sum::<u64>()
		};
		// A day or less reads per hour, longer stretches per day.
		let values: Vec<(String, u64)> = if range <= 1 {
			(0..24)
				.rev()
				.map(|back| {
					let at = now - chrono::TimeDelta::hours(back);
					let (day, hour) = (at.format("%Y-%m-%d").to_string(), at.hour() as u8);
					(at.format("%H").to_string(), used(&|r| r.day == day && r.hour == hour))
				})
				.collect()
		} else {
			(0..14)
				.rev()
				.map(|back| {
					let day = now.date().checked_sub_days(Days::new(back)).unwrap_or(now.date());
					let key = day.format("%Y-%m-%d").to_string();
					(day.format("%d").to_string(), used(&|r| r.day == key))
				})
				.collect()
		};
		let title = if range <= 1 {
			"Tokens per hour"
		} else {
			"Tokens per day"
		};
		bars(frame, columns[2], title, &values);
	}
}

/// Plan usage of the cloud agents (`None` while it is being fetched) above every model's usage per month.
pub fn draw_usage(frame: &mut Frame, area: Rect, rows: Option<&[usage::Row]>, history: &[agentstats::Row]) {
	let block = panel("Cloud agents · plan usage");
	let (live, paced) = rows.map_or((1, 0), |rows| {
		let services = rows.windows(2).filter(|w| w[0].service != w[1].service).count() + 1;
		(
			rows.len() + services.min(rows.len()),
			rows.iter().filter(|r| !r.pace.is_empty()).count(),
		)
	});
	// On a short screen every limit stays visible and the worked-out lines under them give way.
	let show_pace = live + paced + 2 <= area.height as usize;
	let live = if show_pace { live + paced } else { live };
	let [plans, months] = Layout::vertical([Constraint::Length(live as u16 + 2), Constraint::Min(0)]).areas(area);
	if !history.is_empty() {
		draw_history(frame, months, history);
	}
	let inner = block.inner(plans);
	frame.render_widget(block, plans);
	let Some(rows) = rows else {
		frame.render_widget(
			Paragraph::new(Span::styled(
				"  asking every installed CLI for its limits…",
				Style::new().fg(GRAY),
			)),
			inner,
		);
		return;
	};
	let mut y = inner.y;
	let mut last = "";
	for row in rows {
		if y + 1 >= inner.y + inner.height {
			break;
		}
		if row.service != last {
			let title = Rect {
				x: inner.x + 1,
				y,
				width: inner.width.saturating_sub(2),
				height: 1,
			};
			frame.render_widget(
				Paragraph::new(Line::from(vec![
					Span::styled(row.service, Style::new().fg(PURPLE).add_modifier(Modifier::BOLD)),
					Span::styled(format!("  from {}", usage::source(row.service)), Style::new().fg(GRAY)),
				])),
				title,
			);
			y += 1;
			last = row.service;
		}
		let line = Rect {
			x: inner.x + 3,
			y,
			width: inner.width.saturating_sub(4),
			height: 1,
		};
		let [name, gauge, detail] =
			Layout::horizontal([Constraint::Length(18), Constraint::Length(30), Constraint::Min(10)]).areas(line);
		frame.render_widget(
			Paragraph::new(Span::styled(row.label.clone(), Style::new().fg(TEXT))),
			name,
		);
		match row.percent {
			Some(p) => {
				let color = if p >= 90.0 {
					RED
				} else if p >= 70.0 {
					YELLOW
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
}

/// Bytes written, or — where the text went with logs deleted before bytes were counted.
fn written(r: &agentstats::Row) -> String {
	if r.written == 0 && r.requests > 0 {
		"—".into()
	} else {
		bytes(r.written)
	}
}

/// Every model's usage per month, newest first, with the apps that produced most of its output.
fn draw_history(frame: &mut Frame, area: Rect, rows: &[agentstats::Row]) {
	type Month<'a> = (agentstats::Row, BTreeMap<&'a str, u64>);
	let mut months: BTreeMap<&str, Month> = BTreeMap::new();
	let mut total: Month = Default::default();
	for r in rows {
		let Some(month) = r.day.get(..7) else { continue };
		for (sum, by_app) in [months.entry(month).or_default(), &mut total] {
			sum.add(r);
			*by_app.entry(&r.agent).or_default() += r.output;
		}
	}
	let line = |label: &str, (sum, by_app): &Month| {
		let mut apps: Vec<(&&str, &u64)> = by_app.iter().filter(|(_, n)| **n > 0).collect();
		apps.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
		let top: Vec<String> = apps
			.iter()
			.take(3)
			.map(|(app, n)| format!("{app} {:.0}%", **n as f64 * 100.0 / sum.output.max(1) as f64))
			.collect();
		// Months whose transcripts are gone still have their prompts from the agents' history files.
		let counted = sum.requests + sum.input + sum.output > 0;
		let known = |text: String| if counted { text } else { "—".to_string() };
		let cache = sum.cached as f64 * 100.0 / sum.input.max(1) as f64;
		Row::new(vec![
			Cell::from(label.to_string()).style(Style::new().fg(TEAL)),
			Cell::from(compact(sum.prompts)),
			Cell::from(known(compact(sum.requests))),
			Cell::from(known(compact(sum.input))),
			Cell::from(known(format!("{cache:.0}%"))),
			Cell::from(known(compact(sum.output))),
			Cell::from(if counted { written(sum) } else { "—".into() }),
			Cell::from(top.join(" · ")).style(Style::new().fg(GRAY)),
		])
		.style(Style::new().fg(TEXT))
	};
	let mut lines = vec![line("all time", &total).style(Style::new().fg(TEXT).add_modifier(Modifier::BOLD))];
	lines.extend(months.iter().rev().map(|(month, m)| line(month, m)));
	let widths = [
		Constraint::Length(9),
		Constraint::Length(8),
		Constraint::Length(9),
		Constraint::Length(9),
		Constraint::Length(6),
		Constraint::Length(9),
		Constraint::Length(9),
		Constraint::Min(10),
	];
	let header = Row::new([
		"Month",
		"Prompts",
		"Requests",
		"In",
		"Cache",
		"Out",
		"Written",
		"most output from",
	])
	.style(Style::new().fg(GRAY));
	frame.render_widget(
		Table::new(lines, widths)
			.header(header)
			.block(panel("History · every model on every machine")),
		area,
	);
}

/// Everything the stats screen shows, from wherever the caller got it.
pub struct View<'a> {
	pub records: &'a [Record],
	pub loaded: &'a [(String, u64, u64)],
	pub host: &'a str,
	/// Where `loaded` was asked: this machine or the peer it borrows models from.
	pub via: &'a str,
	pub chart_title: &'a str,
}

pub fn draw(frame: &mut Frame, area: Rect, view: &View) {
	let all = view.records;
	let chats: Vec<&Record> = all.iter().filter(|r| r.is_chat()).collect();
	if all.is_empty() {
		let text = vec![
			Line::default(),
			Line::from(Span::styled("No replies recorded yet.", Style::new().fg(GRAY))).centered(),
			Line::from(Span::styled(
				format!("Stats live in {}.", tilde(&stats::dir())),
				Style::new().fg(DIM),
			))
			.centered(),
		];
		frame.render_widget(Paragraph::new(text).block(panel("Stats")), area);
		return;
	}
	let [cards_area, tables, chart, source] = Layout::vertical([
		Constraint::Length(3),
		Constraint::Min(8),
		Constraint::Length(8),
		Constraint::Length(1),
	])
	.areas(area);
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
	let shown = recent_area.height.saturating_sub(3) as usize;
	let rows = chats.iter().rev().take(shown).map(|r| {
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

	per_day(frame, chart, view.chart_title, |date| {
		chats.iter().filter(|r| day(r.ts) == date).count() as u64
	});
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn ranges_pick_the_right_hours() {
		let now = NaiveDate::from_ymd_opt(2026, 11, 28)
			.unwrap()
			.and_hms_opt(14, 30, 0)
			.unwrap();
		let row = |day: &str, hour: u8| agentstats::Row {
			day: day.into(),
			hour,
			..Default::default()
		};
		let ranges = |r: &agentstats::Row| (0..RANGES.len()).filter(|&i| in_range(r, i, now)).collect::<Vec<_>>();
		assert_eq!(ranges(&row("2026-11-28", 9)), [0, 1, 2, 3, 4, 5]);
		// Yesterday 14:00 is inside the last 24 hours, 13:00 is not.
		assert_eq!(ranges(&row("2026-11-27", 14)), [0, 2, 3, 4, 5]);
		assert_eq!(ranges(&row("2026-11-27", 13)), [2, 3, 4, 5]);
		assert_eq!(ranges(&row("2026-11-22", 0)), [2, 3, 4, 5]);
		assert_eq!(ranges(&row("2026-11-21", 23)), [3, 4, 5]);
		assert_eq!(ranges(&row("2026-11-01", 0)), [3, 4, 5]);
		assert_eq!(ranges(&row("2026-10-30", 0)), [3, 5]);
		assert_eq!(ranges(&row("", 0)), [5]);
	}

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
