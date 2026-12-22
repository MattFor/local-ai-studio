use std::collections::BTreeMap;

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Padding, Paragraph, Tabs, Wrap};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::agents::Status;
use crate::md::{self, BLUE, DIM, GRAY, GREEN, LIGHT_BLUE, ORANGE, PURPLE, RED, TEAL, TEXT, YELLOW};
use crate::ollama::Tier;
use crate::settings::Mode;
use crate::statsview::{compact, duration, panel, secs};
use crate::{App, Link, Message, Phase, Role};
use local_ai_studio::explorer::Live;

const SPINNER: [&str; 4] = ["◐", "◓", "◑", "◒"];
const USER_BG: Color = Color::Rgb(38, 38, 48);
const PLACEHOLDER: &str = "Ask anything, or tell it what to do…";
const BUSY_PLACEHOLDER: &str = "Add context or a correction; it reads it at its next step…";

pub fn draw(frame: &mut Frame, app: &mut App) {
	let [top, body] = Layout::vertical([Constraint::Length(1), Constraint::Min(3)]).areas(frame.area());
	draw_top(frame, app, top);
	match app.tab {
		0 => draw_chat(frame, app, body),
		1 => draw_agents(frame, app, body),
		_ => draw_stats(frame, app, body),
	}
	draw_announce(frame, app);
}

fn draw_stats(frame: &mut Frame, app: &mut App, area: Rect) {
	let via = app.via().to_string();
	let live = Live {
		summaries: app.agent_usage.as_deref(),
		records: &app.records,
		loaded: &app.loaded,
		limits: app.usage.as_deref(),
		host: &app.host,
		via: &via,
	};
	app.stats.draw(frame, area, &live);
}

const ANNOUNCE_SECS: f32 = 1.4;

fn hue(degrees: f32) -> Color {
	let h = degrees.rem_euclid(360.0) / 60.0;
	let x = 1.0 - (h % 2.0 - 1.0).abs();
	let (r, g, b) = match h as u32 {
		0 => (1.0, x, 0.0),
		1 => (x, 1.0, 0.0),
		2 => (0.0, 1.0, x),
		3 => (0.0, x, 1.0),
		4 => (x, 0.0, 1.0),
		_ => (1.0, 0.0, x),
	};
	// Pastel, so it sits with the Dark+ palette instead of shouting.
	let soft = |v: f32| (110.0 + v * 145.0) as u8;
	Color::Rgb(soft(r), soft(g), soft(b))
}

/// A rainbow wave travelling across the text.
fn rainbow(text: &str, t: f32, bold: bool) -> Vec<Span<'static>> {
	let modifier = if bold { Modifier::BOLD } else { Modifier::empty() };
	text.chars()
		.enumerate()
		.map(|(i, c)| {
			Span::styled(
				c.to_string(),
				Style::new().fg(hue(i as f32 * 18.0 - t * 420.0)).add_modifier(modifier),
			)
		})
		.collect()
}

/// A bright band sweeping across otherwise grey text, for live "thinking" and "working" labels.
fn shimmer(text: &str, t: f32) -> Vec<Span<'static>> {
	let n = text.chars().count().max(1) as f32;
	let center = (t * 1.6).fract() * (n + 8.0) - 4.0;
	text.chars()
		.enumerate()
		.map(|(i, c)| {
			let glow = (1.0 - ((i as f32 - center).abs() / 3.0)).clamp(0.0, 1.0);
			let v = (128.0 + glow * 127.0) as u8;
			Span::styled(c.to_string(), Style::new().fg(Color::Rgb(v, v, v)))
		})
		.collect()
}

fn draw_announce(frame: &mut Frame, app: &App) {
	let Some((title, detail, at)) = &app.announce else {
		return;
	};
	let t = at.elapsed().as_secs_f32();
	if t > ANNOUNCE_SECS {
		return;
	}
	let area = frame.area();
	if area.width < 12 || area.height < 5 {
		return;
	}
	let text_width = UnicodeWidthStr::width(detail.as_str()).max(UnicodeWidthStr::width(title.as_str()));
	let width = (text_width + 10).min(area.width.saturating_sub(4) as usize) as u16;
	let rect = Rect {
		x: area.x + (area.width - width) / 2,
		y: area.y + (area.height - 5) / 2,
		width,
		height: 5,
	};
	let mut big: Vec<Span> = vec![Span::raw("  ")];
	big.extend(rainbow(&format!("✦ {} ✦", title.to_uppercase()), t, true));
	let fade = (1.0 - (t / ANNOUNCE_SECS).powi(3)).clamp(0.0, 1.0);
	let v = (90.0 + fade * 120.0) as u8;
	let text = vec![
		Line::from(big).centered(),
		Line::from(Span::styled(detail.clone(), Style::new().fg(Color::Rgb(v, v, v)))).centered(),
	];
	let border = hue(t * 300.0);
	frame.render_widget(Clear, rect);
	frame.render_widget(
		Paragraph::new(text)
			.block(
				Block::bordered()
					.border_type(BorderType::Double)
					.border_style(Style::new().fg(border)),
			)
			.alignment(Alignment::Center),
		rect,
	);
}

pub fn mode_style(mode: Mode) -> (&'static str, Color) {
	match mode {
		Mode::Manual => (" MANUAL ", YELLOW),
		Mode::Auto => (" AUTO ", GREEN),
		Mode::FreeForAll => (" FREE FOR ALL ", Color::Rgb(255, 100, 80)),
		Mode::Sandbox => (" SANDBOX ", LIGHT_BLUE),
	}
}

fn draw_top(frame: &mut Frame, app: &mut App, area: Rect) {
	let [left, right] = Layout::horizontal([Constraint::Length(30), Constraint::Min(10)]).areas(area);
	let active = app
		.agents
		.lock()
		.unwrap()
		.iter()
		.filter(|a| matches!(a.status, Status::Working | Status::Review))
		.count();
	let agents_tab = if active > 0 {
		format!("Agents {active}")
	} else {
		"Agents".into()
	};
	let names = ["Chat".to_string(), agents_tab, "Stats".to_string()];
	// Each name has a space on both sides and a divider after it.
	let mut x = left.x;
	for (spot, name) in app.tab_spots.iter_mut().zip(&names) {
		let width = name.len() as u16 + 2;
		*spot = Rect { x, width, ..left };
		x += width + 1;
	}
	let tabs = Tabs::new(names)
		.select(app.tab)
		.style(Style::new().fg(GRAY))
		.highlight_style(
			Style::new()
				.fg(BLUE)
				.add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
		)
		.divider(Span::styled("│", Style::new().fg(DIM)));
	frame.render_widget(tabs, left);
	let (dot, color) = match app.link {
		Link::Ready => ("●", GREEN),
		Link::Connecting => ("●", YELLOW),
		Link::Unavailable => ("●", RED),
	};
	let (mode, mode_color) = mode_style(app.settings.mode);
	let animating = app
		.announce
		.as_ref()
		.map(|(_, _, at)| at.elapsed().as_secs_f32())
		.filter(|t| *t < ANNOUNCE_SECS);
	let mut spans: Vec<Span> = match animating {
		Some(t) => mode
			.chars()
			.enumerate()
			.map(|(i, c)| {
				Span::styled(
					c.to_string(),
					Style::new()
						.fg(Color::Black)
						.bg(hue(i as f32 * 30.0 - t * 500.0))
						.add_modifier(Modifier::BOLD),
				)
			})
			.collect(),
		None => vec![Span::styled(
			mode,
			Style::new()
				.fg(Color::Black)
				.bg(mode_color)
				.add_modifier(Modifier::BOLD),
		)],
	};
	spans.extend([Span::raw(" "), Span::styled(format!("{dot} "), Style::new().fg(color))]);
	if matches!(app.link, Link::Ready) {
		let model = if app.settings.model == "auto" {
			"auto".to_string()
		} else {
			app.settings.model.clone()
		};
		spans.push(Span::styled(
			model,
			Style::new().fg(PURPLE).add_modifier(Modifier::BOLD),
		));
		spans.push(Span::styled(" on ", Style::new().fg(GRAY)));
		spans.push(Span::styled(app.via().to_string(), Style::new().fg(TEAL)));
		spans.push(Span::styled("  think ", Style::new().fg(GRAY)));
		spans.push(if app.settings.think {
			Span::styled("on", Style::new().fg(GREEN))
		} else {
			Span::styled("off", Style::new().fg(GRAY))
		});
		if app.ctx_tokens > 0 {
			let ctx_model = app
				.messages
				.iter()
				.rev()
				.find(|m| matches!(m.role, Role::Assistant) && !m.model.is_empty())
				.map_or(app.settings.model.as_str(), |m| m.model.as_str());
			let ctx_color = if app.ctx_tokens > crate::ollama::ctx_limit(ctx_model) * 3 / 4 {
				YELLOW
			} else {
				GRAY
			};
			spans.push(Span::styled(
				format!("  ctx {}", compact(app.ctx_tokens)),
				Style::new().fg(ctx_color),
			));
		}
		spans.push(Span::raw(" "));
	} else {
		spans.push(Span::styled(format!("{} ", app.status), Style::new().fg(color)));
	}
	frame.render_widget(Paragraph::new(Line::from(spans)).alignment(Alignment::Right), right);
}

fn spinner(message: &Message) -> &'static str {
	SPINNER[(message.started.elapsed().as_millis() / 150 % 4) as usize]
}

/// A tool line coloured by what the tool did: commands, files, screen, web, windows, agents.
fn tool_lines(label: &str, width: usize) -> Vec<Line<'static>> {
	let (verb, rest) = label.split_once(' ').unwrap_or((label, ""));
	let color = match verb {
		"ran" | "[sandbox]" => YELLOW,
		"read" | "wrote" | "edited" | "listed" => LIGHT_BLUE,
		"looked" => PURPLE,
		"searched" | "fetched" => TEAL,
		"started" => GREEN,
		"you" | "refused" | "could" | "no" | "unknown" | "ambiguous" => RED,
		_ => ORANGE,
	};
	let prefix = vec![
		Span::styled("  ↳ ", Style::new().fg(DIM)),
		Span::styled(format!("{verb} "), Style::new().fg(color).add_modifier(Modifier::BOLD)),
	];
	hanging(prefix, Span::raw("    "), rest, Style::new().fg(GRAY), width)
}

fn assistant_lines(message: &Message, live: bool, width: u16, lines: &mut Vec<Line<'static>>) {
	let label = Style::new().fg(GRAY);
	let value = Style::new().fg(YELLOW);
	let mut header = vec![
		Span::styled(
			if live {
				format!("{} ", spinner(message))
			} else {
				"◆ ".into()
			},
			Style::new().fg(PURPLE),
		),
		Span::styled(
			message.model.clone(),
			Style::new().fg(PURPLE).add_modifier(Modifier::BOLD),
		),
	];
	if message.routed {
		let tier = match message.tier {
			Some(Tier::Deep) => " auto · deep",
			Some(Tier::Fast) => " auto · fast",
			None => " auto",
		};
		header.push(Span::styled(tier, Style::new().fg(DIM)));
	}
	header.extend([
		Span::styled(" on ", label),
		Span::styled(message.via.clone(), Style::new().fg(TEAL)),
		Span::raw("   "),
	]);
	if let Some(meta) = &message.meta {
		header.push(Span::styled(secs(meta.total), value));
		if let Some(first) = meta.first_token {
			header.extend([Span::styled("  first token ", label), Span::styled(secs(first), value)]);
		}
		if meta.tok_s > 0.0 {
			header.extend([
				Span::styled("  ", label),
				Span::styled(format!("{:.0}", meta.tok_s), value),
				Span::styled(" tok/s", label),
			]);
		}
	} else if live {
		let phase = match message.phase {
			Phase::Writing => "writing",
			Phase::Working => "working",
			Phase::Thinking => "thinking",
			Phase::Waiting => "waiting",
		};
		header.extend(shimmer(&format!("{phase} "), message.started.elapsed().as_secs_f32()));
		header.push(Span::styled(secs(message.started.elapsed().as_secs_f64()), value));
	}
	lines.push(Line::from(header));
	for tool in &message.tools {
		lines.extend(tool_lines(tool, width as usize));
	}
	if !message.thinking.is_empty() {
		let thought = Style::new().fg(DIM);
		let capped = if message.capped {
			" (cut short at its budget)"
		} else {
			""
		};
		if live && message.text.is_empty() {
			// Only the last few lines while it streams, so the reply area does not jump around.
			let wrapped = thinking_lines(&message.thinking, width as usize);
			lines.extend(wrapped.into_iter().rev().take(5).rev());
		} else if message.expanded {
			lines.extend(thinking_lines(&message.thinking, width as usize));
		} else {
			let took = message
				.meta
				.as_ref()
				.and_then(|m| m.think_secs)
				.map(|t| format!(" for {}", secs(t)))
				.unwrap_or_default();
			lines.push(Line::from(Span::styled(
				format!("  ▸ thought{took}{capped}  (Ctrl+E shows it)"),
				thought,
			)));
		}
	}
	lines.extend(md::render(&message.text, width));
	if let Some(error) = &message.error {
		let color = if error == "Stopped." { GRAY } else { RED };
		lines.push(Line::from(Span::styled(format!("  {error}"), Style::new().fg(color))));
	}
}

/// Word-wraps `text` beside a prefix, repeating `gutter` (as wide as the prefix) on every further line, so wrapped
/// text stays in its column instead of falling back under the prefix.
fn hanging(
	prefix: Vec<Span<'static>>,
	gutter: Span<'static>,
	text: &str,
	style: Style,
	width: usize,
) -> Vec<Line<'static>> {
	let indent: usize = prefix
		.iter()
		.map(|span| UnicodeWidthStr::width(span.content.as_ref()))
		.sum();
	md::wrap_cell(text, width.saturating_sub(indent).max(1))
		.into_iter()
		.enumerate()
		.map(|(i, part)| {
			let mut spans = if i == 0 { prefix.clone() } else { vec![gutter.clone()] };
			spans.push(Span::styled(part, style));
			Line::from(spans)
		})
		.collect()
}

fn thinking_lines(thinking: &str, width: usize) -> Vec<Line<'static>> {
	let thought = Style::new().fg(DIM);
	thinking
		.lines()
		.filter(|l| !l.trim().is_empty())
		.flat_map(|l| {
			hanging(
				vec![Span::styled("  ┆ ", thought)],
				Span::styled("  ┆ ", thought),
				l,
				thought,
				width,
			)
		})
		.collect()
}

fn welcome(app: &App, width: usize) -> Vec<Line<'static>> {
	let key = |k: &str, what: &str| {
		hanging(
			vec![Span::styled(format!("{k:>16}  "), Style::new().fg(TEAL))],
			Span::raw(" ".repeat(18)),
			what,
			Style::new().fg(GRAY),
			width,
		)
	};
	let (mode, mode_color) = mode_style(app.settings.mode);
	let mut lines = vec![
		Line::default(),
		Line::from(Span::styled(
			"Local AI Studio",
			Style::new().fg(BLUE).add_modifier(Modifier::BOLD),
		))
		.centered(),
		Line::from(Span::styled(
			"Ask anything or have it do something on this computer: commands, files, code, windows, the web.",
			Style::new().fg(GRAY),
		))
		.centered(),
		Line::from(vec![
			Span::styled(
				app.status.clone(),
				Style::new().fg(if matches!(app.link, Link::Unavailable) {
					RED
				} else {
					GRAY
				}),
			),
			Span::raw("   "),
			Span::styled(mode, Style::new().fg(Color::Black).bg(mode_color)),
		])
		.centered(),
		Line::default(),
	];
	for (k, what) in [
		(
			"Enter",
			"send     (Alt+Enter for a new line; while it works, adds a note it reads next)",
		),
		(
			"F2",
			"mode: manual asks · auto just does it · free for all skips prompts · sandbox jails changes",
		),
		("Ctrl+O", "model: auto picks fast or deep per request, or pin one"),
		("Ctrl+T", "thinking on/off"),
		("Ctrl+P", "edit the instructions it follows"),
		("Ctrl+Y / Alt+Y", "copy the last code block / the whole chat"),
		("Ctrl+E", "show or hide the last reply's thinking"),
		("Ctrl+L", "new conversation"),
		("wheel, PgUp", "scroll   (Shift+drag selects text)"),
		("Tab", "agents and stats"),
		("Esc", "stop a reply, or hide (it also hides when you click away)"),
	] {
		lines.extend(key(k, what));
	}
	lines
}

fn draw_chat(frame: &mut Frame, app: &App, area: Rect) {
	// Borders plus a space of padding on each side.
	let width = area.width.saturating_sub(4).max(1) as usize;
	let input_lines = wrap_input(&app.input, width);
	let input_height = input_lines.len().clamp(1, 6) as u16 + 2;
	let ask = app.pending.as_ref().map(|(question, _)| {
		Paragraph::new(question.clone())
			.style(Style::new().fg(Color::White))
			.wrap(Wrap { trim: false })
	});
	let ask_height = ask.as_ref().map_or(0, |p| {
		p.line_count(area.width.saturating_sub(2)).clamp(1, 10) as u16 + 2
	});
	let queued: Vec<Line> = app
		.inbox
		.lock()
		.unwrap()
		.iter()
		.map(|note| {
			Line::from(vec![
				Span::styled("❯ ", Style::new().fg(BLUE)),
				Span::styled(note.clone(), Style::new().fg(TEXT)),
			])
		})
		.collect();
	let queued = (!queued.is_empty()).then(|| Paragraph::new(queued).wrap(Wrap { trim: false }));
	let queued_height = queued
		.as_ref()
		.map_or(0, |p| p.line_count(area.width.saturating_sub(2)).clamp(1, 6) as u16 + 2);
	let [log, ask_area, queued_area, input, help] = Layout::vertical([
		Constraint::Min(3),
		Constraint::Length(ask_height),
		Constraint::Length(queued_height),
		Constraint::Length(input_height),
		Constraint::Length(1),
	])
	.areas(area);
	if let Some(paragraph) = queued {
		let block = Block::bordered()
			.border_type(BorderType::Rounded)
			.border_style(Style::new().fg(DIM))
			.title(Span::styled(
				" queued · it reads this at its next step ",
				Style::new().fg(GRAY),
			));
		frame.render_widget(paragraph.block(block), queued_area);
	}
	if let Some(paragraph) = ask {
		let block = Block::bordered()
			.border_type(BorderType::Rounded)
			.border_style(Style::new().fg(YELLOW))
			.title(Span::styled(
				" needs your OK: y runs it · n skips ",
				Style::new().fg(YELLOW).add_modifier(Modifier::BOLD),
			));
		frame.render_widget(paragraph.block(block), ask_area);
	}

	let mut lines = Vec::new();
	let last = app.messages.len().saturating_sub(1);
	for (i, message) in app.messages.iter().enumerate() {
		lines.push(Line::default());
		match message.role {
			Role::User => {
				// Spaces are kept, for pasted code; each piece stands beside the ❯ column.
				let width = area.width.saturating_sub(6).max(1) as usize;
				for (n, text) in wrap_words(&message.text, width).into_iter().enumerate() {
					let prefix = if n == 0 { " ❯ " } else { "   " };
					lines.push(Line::from(vec![
						Span::styled(prefix, Style::new().fg(BLUE).bg(USER_BG).add_modifier(Modifier::BOLD)),
						Span::styled(
							format!("{text} "),
							Style::new().fg(Color::White).bg(USER_BG).add_modifier(Modifier::BOLD),
						),
					]));
				}
			}
			Role::Assistant => assistant_lines(
				message,
				i == last && app.busy(),
				area.width.saturating_sub(2),
				&mut lines,
			),
			Role::Notice => lines.push(Line::from(vec![
				Span::styled("  ● ", Style::new().fg(ORANGE)),
				Span::styled(message.text.clone(), Style::new().fg(YELLOW)),
			])),
		}
	}
	if app.messages.is_empty() {
		lines = welcome(app, area.width.saturating_sub(2) as usize);
	}
	let log_area = log.inner(ratatui::layout::Margin::new(1, 0));
	let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
	let total = paragraph.line_count(log_area.width) as u16;
	let bottom = total.saturating_sub(log_area.height);
	frame.render_widget(paragraph.scroll((bottom.saturating_sub(app.scroll_up), 0)), log_area);

	let (_, mode_color) = mode_style(app.settings.mode);
	let border = if app.busy() { DIM } else { mode_color };
	let title = if app.busy() {
		" working · Enter adds a note · Esc stops ".to_string()
	} else {
		format!(" ask · {} mode ", app.settings.mode.name())
	};
	let block = Block::bordered()
		.border_type(BorderType::Rounded)
		.border_style(Style::new().fg(border))
		.title(Span::styled(title, Style::new().fg(border)))
		.padding(Padding::horizontal(1));
	let inner = block.inner(input);
	let placeholder = if app.busy() { BUSY_PLACEHOLDER } else { PLACEHOLDER };
	let (row, col) = if app.input.is_empty() {
		(0, UnicodeWidthStr::width(placeholder))
	} else {
		cursor_position(&app.input, app.cursor, width)
	};
	let skip = (row + 1).saturating_sub(inner.height as usize);
	let text: Vec<Line> = if app.input.is_empty() {
		vec![Line::from(Span::styled(placeholder, Style::new().fg(DIM)))]
	} else {
		input_lines
			.into_iter()
			.skip(skip)
			.map(|l| Line::from(Span::styled(l, Style::new().fg(TEXT))))
			.collect()
	};
	frame.render_widget(Paragraph::new(text).block(block), input);
	if app.tab == 0 && inner.width > 0 && inner.height > 0 {
		let x = inner.x.saturating_add(col as u16).min(inner.x + inner.width - 1);
		let y = inner
			.y
			.saturating_add((row - skip) as u16)
			.min(inner.y + inner.height - 1);
		frame.set_cursor_position((x, y));
	}

	let hint = if app.scroll_up > 0 {
		"scrolled back · PgDn or wheel to follow · Shift+drag selects text"
	} else {
		"Enter send · F2 mode · Ctrl+O model · Ctrl+T think · Ctrl+P instructions · Ctrl+Y copy · Ctrl+L new · Tab"
	};
	footer(frame, app, hint, help);
}

/// Drops hints from the end until the rest fits, rather than cutting the last one in half.
fn fit_hint(hint: &str, width: usize) -> String {
	let mut parts: Vec<&str> = hint.split(" · ").collect();
	while parts.len() > 1 && UnicodeWidthStr::width(parts.join(" · ").as_str()) > width {
		parts.pop();
	}
	parts.join(" · ")
}

/// Hard-wraps the input by display cells without splitting grapheme clusters.
fn wrap_input(text: &str, width: usize) -> Vec<String> {
	let width = width.max(1);
	let mut out = Vec::new();
	for line in text.split('\n') {
		if line.is_empty() {
			out.push(String::new());
			continue;
		}
		let mut row = String::new();
		let mut used = 0;
		for grapheme in line.graphemes(true) {
			let cells = UnicodeWidthStr::width(grapheme);
			if used > 0 && used + cells > width {
				out.push(std::mem::take(&mut row));
				used = 0;
			}
			row.push_str(grapheme);
			used += cells;
			if used == width {
				out.push(std::mem::take(&mut row));
				used = 0;
			}
		}
		if !row.is_empty() {
			out.push(row);
		}
		if used == 0 {
			out.push(String::new());
		}
	}
	out
}

/// Wraps between words and keeps every space inside a line; only a word longer than a line is cut.
fn wrap_words(text: &str, width: usize) -> Vec<String> {
	let cells = |s: &str| UnicodeWidthStr::width(s);
	let mut out: Vec<String> = Vec::new();
	for line in text.split('\n') {
		let mut row = String::new();
		for word in line.split_inclusive(' ') {
			let bare = word.trim_end_matches(' ');
			if !row.trim().is_empty() && cells(&row) + cells(bare) > width {
				out.push(std::mem::take(&mut row).trim_end().to_string());
			}
			if cells(&row) + cells(bare) > width {
				out.extend(wrap_input(&(std::mem::take(&mut row) + bare), width));
				row = out.pop().unwrap_or_default() + &word[bare.len()..];
			} else {
				row += word;
			}
		}
		out.push(row);
	}
	out
}

fn cursor_position(text: &str, cursor: usize, width: usize) -> (usize, usize) {
	let lines = wrap_input(&text[..cursor], width);
	(
		lines.len() - 1,
		lines.last().map_or(0, |line| UnicodeWidthStr::width(line.as_str())),
	)
}

/// The hint line, or a just-flashed message (copy, apply, undo) for a few seconds.
fn footer(frame: &mut Frame, app: &App, hint: &str, area: Rect) {
	let line = match &app.flash {
		Some((text, at)) if at.elapsed().as_secs() < 4 => Span::styled(text.clone(), Style::new().fg(GREEN)),
		_ => Span::styled(fit_hint(hint, area.width as usize), Style::new().fg(DIM)),
	};
	frame.render_widget(Paragraph::new(line).alignment(Alignment::Center), area);
}

fn status_style(status: &Status) -> (String, Color) {
	match status {
		Status::Working => ("working".into(), YELLOW),
		Status::Review => ("plan ready".into(), BLUE),
		Status::Applied(n) => (format!("applied {n}"), GREEN),
		Status::Undone => ("undone".into(), GRAY),
		Status::Done => ("done".into(), GREEN),
		Status::Discarded => ("discarded".into(), GRAY),
		Status::Stopped => ("stopped".into(), GRAY),
		Status::Failed(_) => ("failed".into(), RED),
	}
}

fn draw_agents(frame: &mut Frame, app: &App, area: Rect) {
	let [main, help] = Layout::vertical([Constraint::Min(3), Constraint::Length(1)]).areas(area);
	let list = app.agents.lock().unwrap();
	if list.is_empty() {
		let text = vec![
			Line::default(),
			Line::from(Span::styled("No agents yet.", Style::new().fg(GRAY))).centered(),
			Line::from(Span::styled(
				"Ask in chat for long file jobs, e.g. \"organise ~/Downloads by what is inside the files\".",
				Style::new().fg(DIM),
			))
			.centered(),
			Line::from(Span::styled(
				format!(
					"Agents run on {} and only propose changes; you apply them here.",
					app.host
				),
				Style::new().fg(DIM),
			))
			.centered(),
		];
		frame.render_widget(
			Paragraph::new(text).wrap(Wrap { trim: false }).block(panel("Agents")),
			main,
		);
		footer(frame, app, "Tab stats · Esc hide", help);
		return;
	}
	let [left, right] = Layout::horizontal([Constraint::Length(34), Constraint::Min(20)]).areas(main);
	let selected = app.agent_sel.min(list.len() - 1);
	let mut items = Vec::new();
	for (i, agent) in list.iter().enumerate() {
		let (label, color) = status_style(&agent.status);
		let took = agent
			.finished
			.unwrap_or_else(std::time::Instant::now)
			.duration_since(agent.started)
			.as_secs_f64();
		let marker = if i == selected { "▶ " } else { "  " };
		let head = Style::new()
			.fg(if i == selected { Color::White } else { TEXT })
			.add_modifier(Modifier::BOLD);
		items.push(Line::from(vec![
			Span::styled(marker, Style::new().fg(BLUE)),
			Span::styled(format!("#{} ", agent.id), head),
			Span::styled(label, Style::new().fg(color)),
			Span::styled(format!("  {}", duration(took)), Style::new().fg(GRAY)),
		]));
		let task: String = agent.task.chars().take(29).collect();
		items.push(Line::from(Span::styled(format!("   {task}"), Style::new().fg(GRAY))));
	}
	frame.render_widget(Paragraph::new(items).block(panel("Agents")), left);

	let agent = &list[selected];
	let (label, color) = status_style(&agent.status);
	let keys = match agent.status {
		Status::Working => "x stops it",
		Status::Review => "Enter applies the plan · d discards it",
		Status::Applied(_) => "u undoes the moves",
		_ => "",
	};
	let mut lines = vec![
		Line::from(Span::styled(
			if agent.task.chars().count() > 220 {
				format!("{}…", agent.task.chars().take(220).collect::<String>())
			} else {
				agent.task.clone()
			},
			Style::new().fg(Color::White).add_modifier(Modifier::BOLD),
		)),
		Line::from(vec![
			Span::styled("in ", Style::new().fg(GRAY)),
			Span::styled(agent.root.display().to_string(), Style::new().fg(TEAL)),
			Span::styled(format!(" on {}", app.host), Style::new().fg(GRAY)),
		]),
		Line::from(vec![
			Span::styled(label, Style::new().fg(color)),
			Span::styled(format!("   {keys}"), Style::new().fg(GRAY)),
		]),
	];
	if let Status::Failed(why) = &agent.status {
		lines.push(Line::from(Span::styled(why.clone(), Style::new().fg(RED))));
	}
	if !agent.summary.is_empty() {
		lines.push(Line::default());
		lines.extend(md::render(&agent.summary, right.width.saturating_sub(2)));
	}
	if !agent.plan.is_empty() {
		lines.push(Line::default());
		let mut by_dir: BTreeMap<String, Vec<String>> = BTreeMap::new();
		for m in &agent.plan {
			let to = m.to.strip_prefix(&agent.root).unwrap_or(&m.to);
			let dir = to.parent().map(|p| p.display().to_string()).unwrap_or_default();
			let from = m
				.from
				.strip_prefix(&agent.root)
				.unwrap_or(&m.from)
				.display()
				.to_string();
			by_dir.entry(dir).or_default().push(from);
		}
		lines.push(Line::from(Span::styled(
			format!("Plan: {} moves into {} folders", agent.plan.len(), by_dir.len()),
			Style::new().fg(BLUE).add_modifier(Modifier::BOLD),
		)));
		for (dir, files) in &by_dir {
			let name = if dir.is_empty() {
				"(top level)".to_string()
			} else {
				format!("{dir}/")
			};
			lines.push(Line::from(vec![
				Span::styled("▸ ", Style::new().fg(TEAL)),
				Span::styled(name, Style::new().fg(TEAL).add_modifier(Modifier::BOLD)),
				Span::styled(format!("  {}", files.len()), Style::new().fg(GRAY)),
			]));
			for file in files.iter().take(6) {
				lines.push(Line::from(Span::styled(format!("    ← {file}"), Style::new().fg(TEXT))));
			}
			if files.len() > 6 {
				lines.push(Line::from(Span::styled(
					format!("    … {} more", files.len() - 6),
					Style::new().fg(DIM),
				)));
			}
		}
	}
	lines.push(Line::default());
	lines.push(Line::from(Span::styled(
		"Log",
		Style::new().fg(BLUE).add_modifier(Modifier::BOLD),
	)));
	for entry in &agent.log {
		lines.push(Line::from(Span::styled(format!("  {entry}"), Style::new().fg(GRAY))));
	}
	let detail = Paragraph::new(lines).wrap(Wrap { trim: false });
	let inner_width = right.width.saturating_sub(2);
	let total = detail.line_count(inner_width) as u16;
	let max = total.saturating_sub(right.height.saturating_sub(2));
	// Working agents follow their log; finished ones open at the top so the plan is visible.
	let scroll = if agent.status == Status::Working {
		max.saturating_sub(app.agent_scroll.min(max))
	} else {
		app.agent_scroll.min(max)
	};
	frame.render_widget(
		detail.scroll((scroll, 0)).block(panel(&format!("Agent #{}", agent.id))),
		right,
	);
	footer(frame, app, "↑↓ select · PgUp/PgDn scroll · Tab stats · Esc hide", help);
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn hints_and_hanging_lines_fit() {
		assert_eq!(fit_hint("Enter send · F2 mode · Tab", 22), "Enter send · F2 mode");
		assert_eq!(fit_hint("Enter send · F2 mode · Tab", 80), "Enter send · F2 mode · Tab");
		let lines = hanging(
			vec![Span::raw("  ┆ ")],
			Span::raw("  ┆ "),
			"one two three four five",
			Style::new(),
			18,
		);
		let text: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
		assert_eq!(text, ["  ┆ one two three", "  ┆ four five"]);
	}

	#[test]
	fn input_wrapping_and_cursor_agree() {
		assert_eq!(wrap_words("one two  three", 8), ["one two", "three"]);
		assert_eq!(wrap_words("  let x = 1;\n\nend", 9), ["  let x =", "1;", "", "end"]);
		assert_eq!(wrap_words("a abcdefghij k", 4), ["a", "abcd", "efgh", "ij k"]);
		assert_eq!(wrap_input("abcdef", 4), ["abcd", "ef"]);
		assert_eq!(wrap_input("abcd", 4), ["abcd", ""]);
		assert_eq!(wrap_input("ab\n\ncd", 4), ["ab", "", "cd"]);
		assert_eq!(cursor_position("abcdef", 6, 4), (1, 2));
		assert_eq!(cursor_position("abcd", 4, 4), (1, 0));
		assert_eq!(cursor_position("żółw", "żół".len(), 10), (0, 3));
		assert_eq!(wrap_input("a界bc", 4), ["a界b", "c"]);
		assert_eq!(cursor_position("a界bc", "a界".len(), 4), (0, 3));
		assert_eq!(wrap_input("a👨‍👩‍👧‍👦bc", 4), ["a👨‍👩‍👧‍👦b", "c"]);
	}
}
