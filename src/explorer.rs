//! The interactive Stats screen both programs show. Every number on it can be narrowed down: by time with the chart
//! and the range row, by what used the tokens with the tables. Each draw records where things landed, so a click or
//! the wheel acts on what is under the pointer.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

use chrono::{Datelike, Days, Local, Months, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, TimeZone, Timelike};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::agentstats::{self, Row, Sum, Summary};
use crate::md::{BLUE, DIM, GRAY, TEAL, TEXT, YELLOW};
use crate::stats::Record;
use crate::statsview::{self, bytes, compact, place, when};
use crate::usage;

const SELECTED: Color = Color::Rgb(40, 40, 52);
const HOVERED: Color = Color::Rgb(58, 58, 74);
/// Colours of the largest groups, told apart by colour-blind readers next to each other on a dark background.
const SERIES: [Color; 6] = [
	Color::Rgb(0x33, 0x8c, 0xed),
	Color::Rgb(0xe7, 0x66, 0x24),
	Color::Rgb(0x00, 0xa8, 0x88),
	Color::Rgb(0xd2, 0x8e, 0x05),
	Color::Rgb(0xe2, 0x4d, 0x8b),
	Color::Rgb(0x0a, 0xac, 0x23),
];
const BLOCKS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

/// What a table lists and a filter narrows to.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Dim {
	App,
	Model,
	Machine,
	Project,
	Session,
	Role,
	Month,
	Day,
	Hour,
}

impl Dim {
	pub const ALL: [Dim; 9] = [
		Dim::App,
		Dim::Model,
		Dim::Machine,
		Dim::Project,
		Dim::Session,
		Dim::Role,
		Dim::Month,
		Dim::Day,
		Dim::Hour,
	];

	pub fn name(self) -> &'static str {
		match self {
			Dim::App => "App",
			Dim::Model => "Model",
			Dim::Machine => "Machine",
			Dim::Project => "Project",
			Dim::Session => "Session",
			Dim::Role => "Role",
			Dim::Month => "Month",
			Dim::Day => "Day",
			Dim::Hour => "Hour",
		}
	}

	fn of(self, r: &Row) -> Cow<'_, str> {
		match self {
			Dim::App => r.agent.as_str().into(),
			Dim::Model => r.model.as_str().into(),
			Dim::Machine => r.host.as_str().into(),
			Dim::Project => r.project.as_str().into(),
			Dim::Session => r.session.as_str().into(),
			Dim::Role => r.role.as_str().into(),
			Dim::Month => r.day.get(..7).unwrap_or_default().into(),
			Dim::Day => r.day.as_str().into(),
			Dim::Hour => format!("{:02}", r.hour).into(),
		}
	}

	fn is_time(self) -> bool {
		matches!(self, Dim::Month | Dim::Day | Dim::Hour)
	}

	/// What to list once a table is narrowed to one of this.
	fn under(self) -> Dim {
		match self {
			Dim::App | Dim::Session | Dim::Role => Dim::Model,
			Dim::Model => Dim::Project,
			Dim::Project => Dim::Session,
			Dim::Machine | Dim::Hour => Dim::App,
			Dim::Month => Dim::Day,
			Dim::Day => Dim::Hour,
		}
	}

	/// A value as the screens write it; `any` is one of its rows, for what a session's id does not say.
	fn show(self, value: &str, any: Option<&Row>, width: usize) -> String {
		match self {
			Dim::Project => place(value, width),
			Dim::Role => match value {
				"" => "main session".into(),
				"subagent" => "subagents".into(),
				other => other.into(),
			},
			_ if value.is_empty() => "(not recorded)".into(),
			Dim::Session => {
				let id = value.get(..8).unwrap_or(value);
				any.map_or(id.to_string(), |r| {
					let folder = r.project.rsplit('/').next().unwrap_or_default();
					format!("{id} {} {folder}", r.agent)
				})
			}
			Dim::Month => parse_day(&format!("{value}-01")).map_or(value.into(), |d| d.format("%B %Y").to_string()),
			Dim::Day => parse_day(value).map_or(value.into(), |d| d.format("%a %-d %b %Y").to_string()),
			Dim::Hour => format!("{value}:00"),
			_ => value.into(),
		}
	}
}

/// What the headline numbers, the chart and the order of the tables measure.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Metric {
	Sessions,
	Prompts,
	Requests,
	Input,
	Cached,
	CacheWrite,
	Output,
	Thinking,
	Written,
	Cost,
}

impl Metric {
	const ALL: [Metric; 10] = [
		Metric::Sessions,
		Metric::Prompts,
		Metric::Requests,
		Metric::Input,
		Metric::Cached,
		Metric::CacheWrite,
		Metric::Output,
		Metric::Thinking,
		Metric::Written,
		Metric::Cost,
	];
	/// The order in which they get room on a narrow screen.
	const FIRST: [Metric; 10] = [
		Metric::Output,
		Metric::Input,
		Metric::Cost,
		Metric::Prompts,
		Metric::Requests,
		Metric::Cached,
		Metric::Sessions,
		Metric::Thinking,
		Metric::CacheWrite,
		Metric::Written,
	];

	fn name(self) -> &'static str {
		match self {
			Metric::Sessions => "Sessions",
			Metric::Prompts => "Prompts",
			Metric::Requests => "Requests",
			Metric::Input => "Tokens in",
			Metric::Cached => "From cache",
			Metric::CacheWrite => "Cache writes",
			Metric::Output => "Tokens out",
			Metric::Thinking => "Thinking",
			Metric::Written => "Written",
			Metric::Cost => "API price",
		}
	}

	/// Its column's heading and width.
	fn column(self) -> (&'static str, u16) {
		match self {
			Metric::Sessions => ("Sessions", 9),
			Metric::Prompts => ("Prompts", 8),
			Metric::Requests => ("Requests", 9),
			Metric::Input => ("In", 7),
			Metric::Cached => ("Cache", 6),
			Metric::CacheWrite => ("Writes", 7),
			Metric::Output => ("Out", 7),
			Metric::Thinking => ("Thinking", 9),
			Metric::Written => ("Written", 10),
			Metric::Cost => ("API $", 8),
		}
	}

	fn value(self, sum: &Sum) -> f64 {
		let r = &sum.row;
		let count = match self {
			Metric::Sessions => sum.sessions(),
			Metric::Prompts => r.prompts,
			Metric::Requests => r.requests,
			Metric::Input => r.input,
			Metric::Cached => r.cached,
			Metric::CacheWrite => r.cache_write,
			Metric::Output => r.output,
			Metric::Thinking => r.thinking,
			Metric::Written => r.written,
			Metric::Cost => return r.cost,
		};
		count as f64
	}

	/// What a table sorts by: the shown share for the cache, the value for the rest.
	fn rank(self, sum: &Sum) -> f64 {
		match self {
			Metric::Cached => share(sum.row.cached, sum.row.input),
			_ => self.value(sum),
		}
	}

	fn format(self, value: f64) -> String {
		match self {
			Metric::Written => bytes(value as u64),
			Metric::Cost => money(value),
			_ => compact(value as u64),
		}
	}

	/// The number for a table or a card: "—" where the app or an old log does not say, "≥" where part of it is missing.
	fn show(self, sum: &Sum) -> String {
		let r = &sum.row;
		let silent = r.requests + r.input + r.output == 0;
		let (unknown, partial) = match self {
			Metric::Sessions => (false, false),
			Metric::Prompts => (r.prompts == 0, false),
			Metric::Requests | Metric::Input | Metric::Output => (silent, false),
			Metric::Cached => (r.input == 0, false),
			Metric::CacheWrite | Metric::Thinking => (self.value(sum) == 0.0, r.coarse > 0),
			Metric::Written => (r.written == 0, false),
			Metric::Cost => (
				silent || r.cost == 0.0 && r.unpriced > 0,
				r.unpriced + r.coarse > 0 && r.cost > 0.0,
			),
		};
		if unknown {
			return "—".into();
		}
		let text = match self {
			Metric::Cached => format!("{:.0}%", share(r.cached, r.input)),
			_ => self.format(self.value(sum)),
		};
		if partial { format!("≥{text}") } else { text }
	}
}

fn share(part: u64, whole: u64) -> f64 {
	part as f64 * 100.0 / whole.max(1) as f64
}

fn money(dollars: f64) -> String {
	match dollars {
		d if d < 100.0 => format!("${d:.2}"),
		d if d < 10_000.0 => format!("${d:.0}"),
		d => format!("${:.1}k", d / 1000.0),
	}
}

/// "1234567" as "1,234,567".
fn exact(n: u64) -> String {
	let digits = n.to_string();
	let mut out = String::new();
	for (i, c) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i).is_multiple_of(3) {
			out.push(',');
		}
		out.push(c);
	}
	out
}

/// Everything a sum holds in full digits, for the line under the tables.
fn in_full(sum: &Sum) -> String {
	let r = &sum.row;
	let mut parts = vec![format!("{} sessions", exact(sum.sessions()))];
	if r.prompts > 0 {
		parts.push(format!("{} prompts", exact(r.prompts)));
	}
	if r.requests + r.input + r.output > 0 {
		parts.push(format!("{} requests", exact(r.requests)));
		parts.push(format!(
			"{} in ({:.1}% from cache)",
			exact(r.input),
			share(r.cached, r.input)
		));
		parts.push(format!("{} out", exact(r.output)));
	}
	if r.cost > 0.0 {
		let cents = (r.cost * 100.0).round() as u64;
		parts.push(format!("${}.{:02} at API prices", exact(cents / 100), cents % 100));
	}
	if r.thinking > 0 {
		parts.push(format!("{} thinking", exact(r.thinking)));
	}
	if r.searches > 0 {
		parts.push(format!("{} web searches", exact(r.searches)));
	}
	if r.unpriced > 0 {
		parts.push(format!("{} tokens without a price", exact(r.unpriced)));
	}
	parts.join(" · ")
}

fn parse_day(text: &str) -> Option<NaiveDate> {
	NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

fn midnight(day: NaiveDate) -> NaiveDateTime {
	day.and_time(NaiveTime::MIN)
}

fn hour_of(at: NaiveDateTime) -> NaiveDateTime {
	midnight(at.date()) + TimeDelta::hours(i64::from(at.hour()))
}

fn add_months(at: NaiveDateTime, by: i32) -> NaiveDateTime {
	let months = Months::new(by.unsigned_abs());
	let moved = if by < 0 {
		at.checked_sub_months(months)
	} else {
		at.checked_add_months(months)
	};
	moved.unwrap_or(at)
}

/// The stretch of time every number covers.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Range {
	Day24,
	Today,
	Week,
	Days30,
	Month,
	All,
	/// From the first up to, not with, the second.
	Between(NaiveDateTime, NaiveDateTime),
}

impl Range {
	const PRESETS: [(Range, &'static str); 6] = [
		(Range::Day24, "24h"),
		(Range::Today, "Today"),
		(Range::Week, "7 days"),
		(Range::Days30, "30 days"),
		(Range::Month, "Month"),
		(Range::All, "All"),
	];

	/// `None` covers everything, rows without a date too.
	fn bounds(self, now: NaiveDateTime) -> Option<(NaiveDateTime, NaiveDateTime)> {
		let today = midnight(now.date());
		let tomorrow = today + TimeDelta::days(1);
		match self {
			// The hour that began before the last 24 hours did still overlaps them.
			Range::Day24 => Some((hour_of(now) - TimeDelta::hours(24), hour_of(now) + TimeDelta::hours(1))),
			Range::Today => Some((today, tomorrow)),
			Range::Week => Some((tomorrow - TimeDelta::days(7), tomorrow)),
			Range::Days30 => Some((tomorrow - TimeDelta::days(30), tomorrow)),
			Range::Month => Some((today - TimeDelta::days(i64::from(today.day0())), tomorrow)),
			Range::All => None,
			Range::Between(from, to) => Some((from, to)),
		}
	}

	/// The part of this range that lies in a stretch of time.
	fn cut(self, from: NaiveDateTime, to: NaiveDateTime, now: NaiveDateTime) -> Range {
		let (first, last) = self.bounds(now).unwrap_or((from, to));
		Range::Between(from.max(first), to.min(last))
	}

	/// The stretch of the same length before or after this one; whole months step by month.
	fn step(self, by: i32, now: NaiveDateTime) -> Option<Range> {
		let (from, to) = self.bounds(now)?;
		let monthly = midnight(from.date()) == from && from.day() == 1;
		let (from, to) = if self == Range::Month || monthly && to == add_months(from, 1) {
			(add_months(from, by), add_months(from, by + 1))
		} else {
			(from + (to - from) * by, to + (to - from) * by)
		};
		(from <= now).then_some(Range::Between(from, to))
	}

	fn label(self) -> String {
		let Range::Between(from, to) = self else {
			let preset = Range::PRESETS.iter().find(|(r, _)| *r == self);
			return preset.map_or(String::new(), |(_, name)| (*name).into());
		};
		let whole_days = from.time() == NaiveTime::MIN && to.time() == NaiveTime::MIN;
		let last = to - TimeDelta::seconds(1);
		if from.day() == 1 && whole_days && to == add_months(from, 1) {
			from.format("%B %Y").to_string()
		} else if whole_days && last.date() == from.date() {
			from.format("%a %-d %b %Y").to_string()
		} else if whole_days {
			format!("{} – {}", from.format("%-d %b"), last.format("%-d %b %Y"))
		} else if last.date() == from.date() {
			format!("{}–{}", from.format("%a %-d %b %H:%M"), to.format("%H:%M"))
		} else {
			format!("{} – {}", from.format("%-d %b %H:%M"), to.format("%-d %b %H:%M"))
		}
	}

	/// A range as typed: a preset such as `7d`, a day, or `FROM..TO` with both days counted.
	fn parse(text: &str) -> Option<Range> {
		Some(match text {
			"24h" => Range::Day24,
			"today" => Range::Today,
			"7d" => Range::Week,
			"30d" => Range::Days30,
			"month" => Range::Month,
			"all" => Range::All,
			_ => {
				let (from, to) = text.split_once("..").unwrap_or((text, text));
				let to = parse_day(to)?.checked_add_days(Days::new(1))?;
				let from = parse_day(from)?;
				(from < to).then(|| Range::Between(midnight(from), midnight(to)))?
			}
		})
	}
}

/// The stretch one bar of the chart covers.
#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)]
enum Bucket {
	Hour,
	Day,
	Week,
	Month,
}

impl Bucket {
	const ALL: [Bucket; 4] = [Bucket::Hour, Bucket::Day, Bucket::Week, Bucket::Month];

	fn name(self) -> &'static str {
		match self {
			Bucket::Hour => "hour",
			Bucket::Day => "day",
			Bucket::Week => "week",
			Bucket::Month => "month",
		}
	}

	fn start(self, at: NaiveDateTime) -> NaiveDateTime {
		let day = midnight(at.date());
		match self {
			Bucket::Hour => hour_of(at),
			Bucket::Day => day,
			Bucket::Week => day - TimeDelta::days(i64::from(at.weekday().num_days_from_monday())),
			Bucket::Month => day - TimeDelta::days(i64::from(at.day0())),
		}
	}

	fn next(self, start: NaiveDateTime) -> NaiveDateTime {
		match self {
			Bucket::Hour => start + TimeDelta::hours(1),
			Bucket::Day => start + TimeDelta::days(1),
			Bucket::Week => start + TimeDelta::days(7),
			Bucket::Month => add_months(start, 1),
		}
	}

	/// Every bucket that overlaps a stretch.
	fn split(self, from: NaiveDateTime, to: NaiveDateTime) -> Vec<(NaiveDateTime, NaiveDateTime)> {
		let mut at = self.start(from);
		let mut all = Vec::new();
		while at < to {
			let next = self.next(at);
			all.push((at, next));
			at = next;
		}
		all
	}

	/// What stands under a bar.
	fn axis(self, start: NaiveDateTime) -> String {
		let form = match self {
			Bucket::Hour if start.hour() > 0 => "%H:%M",
			Bucket::Month => "%b %Y",
			_ => "%-d %b",
		};
		start.format(form).to_string()
	}

	fn label(self, start: NaiveDateTime) -> String {
		match self {
			Bucket::Week => format!("week of {}", start.format("%-d %b %Y")),
			_ => Range::Between(start, self.next(start)).label(),
		}
	}
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum View {
	Usage,
	Plans,
	Local,
	Sources,
}

impl View {
	const ALL: [(View, &'static str); 4] = [
		(View::Usage, "Usage"),
		(View::Plans, "Plans"),
		(View::Local, "Local replies"),
		(View::Sources, "Sources"),
	];
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Sort {
	/// By what the chart measures.
	Metric,
	Name,
	Last,
}

struct Table {
	dim: Dim,
	sort: Sort,
	/// Smallest first.
	up: bool,
	selected: usize,
	offset: usize,
	/// As last drawn: every row's value, and how many rows fit.
	keys: Vec<String>,
	height: usize,
}

impl Table {
	fn new(dim: Dim) -> Table {
		let mut table = Table {
			dim,
			sort: Sort::Metric,
			up: false,
			selected: 0,
			offset: 0,
			keys: Vec::new(),
			height: 0,
		};
		table.list(dim);
		table
	}

	/// Lists something else: time in its own order, the rest largest first.
	fn list(&mut self, dim: Dim) {
		self.dim = dim;
		self.sort = if dim.is_time() { Sort::Name } else { Sort::Metric };
		self.up = dim == Dim::Hour;
		(self.selected, self.offset) = (0, 0);
		self.keys.clear();
	}

	fn select(&mut self, by: isize) {
		let last = self.keys.len().saturating_sub(1);
		self.selected = self.selected.saturating_add_signed(by).min(last);
		let height = self.height.max(1);
		self.offset = self
			.offset
			.clamp((self.selected + 1).saturating_sub(height), self.selected);
	}
}

/// What a click or the wheel acts on.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
	View(View),
	Range(Range),
	Step(i32),
	Unfilter(usize),
	Back,
	Metric(Metric),
	Bucket,
	Chart,
	Bar(usize),
	Table(usize),
	List(usize, Dim),
	Sort(usize, Sort),
	Row(usize, usize),
	Limit(usize),
	Window(usize),
	/// A model or machine in the local replies.
	Local(usize),
	Scroll,
}

struct Chip {
	text: String,
	hit: Option<Hit>,
	on: bool,
}

fn chip(text: impl Into<String>, hit: Hit, on: bool) -> Chip {
	Chip {
		text: text.into(),
		hit: Some(hit),
		on,
	}
}

/// What each way back restores.
#[derive(Clone, PartialEq)]
struct Place {
	range: Range,
	bucket: Option<Bucket>,
	filters: Vec<(Dim, String)>,
	lists: [Dim; 2],
}

/// What the screen shows besides the usage rows, from wherever the program got it.
pub struct Live<'a> {
	/// `None` while the first read runs.
	pub summaries: Option<&'a [Summary]>,
	pub records: &'a [Record],
	pub loaded: &'a [(String, u64, u64)],
	pub limits: Option<&'a [usage::Row]>,
	pub host: &'a str,
	/// Where `loaded` was asked: this machine or the peer it borrows models from.
	pub via: &'a str,
}

pub struct Stats {
	view: View,
	range: Range,
	bucket: Option<Bucket>,
	metric: Metric,
	filters: Vec<(Dim, String)>,
	tables: [Table; 2],
	/// Where the keys work: a table, or 2 for the chart.
	pane: usize,
	cursor: Option<usize>,
	back: Vec<Place>,
	limit: usize,
	scroll: usize,
	rows: Vec<(NaiveDateTime, Row)>,
	/// Which of `SERIES` a value wears; it keeps the colour while filters come and go.
	colours: HashMap<(Dim, String), usize>,
	bars: Vec<(NaiveDateTime, NaiveDateTime)>,
	local: Vec<(Dim, String)>,
	hits: Vec<(Rect, Hit)>,
	hover: Option<Position>,
	/// The first and last bar of a stretch being marked.
	drag: Option<(usize, usize)>,
	/// The time the screen shows, so that a click means what it says there.
	now: NaiveDateTime,
}

impl Default for Stats {
	fn default() -> Stats {
		Stats {
			now: Local::now().naive_local(),
			view: View::Usage,
			range: Range::Days30,
			bucket: None,
			metric: Metric::Output,
			filters: Vec::new(),
			tables: [Table::new(Dim::App), Table::new(Dim::Project)],
			pane: 0,
			cursor: None,
			back: Vec::new(),
			limit: 0,
			scroll: 0,
			rows: Vec::new(),
			colours: HashMap::new(),
			bars: Vec::new(),
			local: Vec::new(),
			hits: Vec::new(),
			hover: None,
			drag: None,
		}
	}
}

fn timed(rows: Vec<Row>) -> Vec<(NaiveDateTime, Row)> {
	rows.into_iter()
		.map(|r| {
			let day = parse_day(&r.day).map(midnight);
			let at = day.map_or(NaiveDateTime::MIN, |d| d + TimeDelta::hours(i64::from(r.hour)));
			(at, r)
		})
		.collect()
}

fn matches(filters: &[(Dim, String)], r: &Row) -> bool {
	filters.iter().all(|(dim, value)| dim.of(r) == value.as_str())
}

struct Group<'a> {
	key: Cow<'a, str>,
	any: &'a Row,
	sum: Sum<'a>,
}

/// One group per value of `dim`, unsorted. Prompts are logged without a model, so those rows make no model group.
fn group<'a>(dim: Dim, rows: &[&'a Row]) -> Vec<Group<'a>> {
	let mut all: BTreeMap<Cow<'a, str>, Group<'a>> = BTreeMap::new();
	for &r in rows {
		if dim == Dim::Model && r.model.is_empty() && r.requests + r.written == 0 {
			continue;
		}
		let key = dim.of(r);
		all.entry(key.clone())
			.or_insert_with(|| Group {
				key,
				any: r,
				sum: Sum::default(),
			})
			.sum
			.add(r);
	}
	let mut all: Vec<Group> = all.into_values().collect();
	if dim == Dim::Model {
		// Prompts are typed to a session, not to one of the models it used.
		all.iter_mut().for_each(|g| g.sum.row.prompts = 0);
	}
	all
}

fn sort(groups: &mut [Group], by: Sort, metric: Metric, up: bool) {
	groups.sort_by(|a, b| {
		let order = match by {
			Sort::Metric => metric
				.rank(&a.sum)
				.total_cmp(&metric.rank(&b.sum))
				// Apps without token counts still come in a useful order.
				.then(a.sum.row.prompts.cmp(&b.sum.row.prompts)),
			Sort::Name => a.key.cmp(&b.key),
			Sort::Last => a.sum.row.last.cmp(&b.sum.row.last),
		};
		if up { order } else { order.reverse() }
	});
}

/// Text cut or padded to exactly `width` cells.
fn cell(text: &str, width: usize, right: bool) -> String {
	let mut out = String::new();
	let mut used = 0;
	let long = text.width() > width;
	for c in text.chars() {
		let w = c.width().unwrap_or(0);
		if used + w > width.saturating_sub(usize::from(long)) {
			break;
		}
		out.push(c);
		used += w;
	}
	if long && width > 0 {
		out.push('…');
		used += 1;
	}
	let pad = " ".repeat(width - used);
	if right { pad + &out } else { out + &pad }
}

fn text(frame: &mut Frame, area: Rect, line: impl Into<Line<'static>>) {
	frame.render_widget(Paragraph::new(line.into()), area);
}

fn row_at(area: Rect, y: u16) -> Rect {
	Rect { y, height: 1, ..area }.intersection(area)
}

fn frame_of(focused: bool) -> Block<'static> {
	Block::bordered()
		.border_type(BorderType::Rounded)
		.border_style(Style::new().fg(if focused { GRAY } else { DIM }))
}

fn title(words: &str) -> Span<'static> {
	Span::styled(format!(" {words} "), Style::new().fg(BLUE).add_modifier(Modifier::BOLD))
}

/// One bar: its parts from the bottom up.
struct Bar {
	axis: String,
	parts: Vec<(Color, f64)>,
	/// Written above the bar when there is room.
	value: String,
}

/// Draws bars over an axis and returns each one's column, which is wider than the bar and so easier to hit.
fn draw_bars(frame: &mut Frame, area: Rect, bars: &[Bar], max: f64, lit: impl Fn(usize, Rect) -> bool) -> Vec<Rect> {
	if area.height < 3 || bars.is_empty() || area.width == 0 {
		return Vec::new();
	}
	let slot = (area.width / bars.len() as u16).clamp(1, 14);
	let width = if slot > 1 { slot - 1 } else { 1 };
	let valued = slot >= 8 && area.height > 5;
	let tall = area.height - 1 - u16::from(valued);
	let bottom = area.y + area.height - 2;
	let mut free = area.x;
	let mut columns = Vec::new();
	for (i, bar) in bars.iter().enumerate() {
		let column = Rect {
			x: area.x + i as u16 * slot,
			width: slot,
			..area
		};
		if column.right() > area.right() {
			break;
		}
		let lit = lit(i, column);
		columns.push(column);
		let total: f64 = bar.parts.iter().map(|p| p.1).sum();
		let eighths = |v: f64| (v / max.max(f64::MIN_POSITIVE) * f64::from(tall) * 8.0).round() as u16;
		// Something never looks like nothing.
		let full = eighths(total).max(u16::from(total > 0.0));
		let mut ends = Vec::new();
		let mut sum = 0.0;
		for (colour, part) in &bar.parts {
			sum += part;
			ends.push((
				*colour,
				(sum / total.max(f64::MIN_POSITIVE) * f64::from(full)).round() as u16,
			));
		}
		let buffer = frame.buffer_mut();
		if lit {
			buffer.set_style(column, Style::new().bg(HOVERED));
		}
		for step in 0..tall {
			let low = step * 8;
			let Some(&(colour, end)) = ends.iter().find(|(_, end)| *end > low) else {
				break;
			};
			let mut style = Style::new().fg(colour);
			if let Some(&(above, _)) = ends.iter().find(|(_, e)| *e > end).filter(|_| end < low + 8) {
				style = style.bg(above);
			}
			for x in column.x..column.x + width {
				buffer[(x, bottom - step)]
					.set_symbol(BLOCKS[usize::from((end - low).min(8))])
					.set_style(style);
			}
		}
		if full == 0 {
			for x in column.x..column.x + width {
				buffer[(x, bottom)].set_symbol("▁").set_style(Style::new().fg(DIM));
			}
		} else if valued {
			let y = bottom - full.div_ceil(8).min(tall);
			let shown = cell(&bar.value, usize::from(width), false);
			buffer.set_string(column.x, y, shown, Style::new().fg(TEXT));
		}
		let wide = bar.axis.width() as u16;
		if column.x >= free && column.x + wide <= area.right() {
			let style = Style::new().fg(if lit { TEXT } else { GRAY });
			buffer.set_string(column.x, bottom + 1, &bar.axis, style);
			free = column.x + wide + 1;
		}
	}
	columns
}

impl Stats {
	/// Takes what the logs say now; the range, filters and selection stay.
	pub fn refresh(&mut self, summaries: Option<&[Summary]>, records: &[Record]) {
		self.rows = timed(agentstats::all_rows(summaries.unwrap_or_default(), records));
	}

	/// Whether the plan limits are on screen, so the program only asks for them then.
	pub fn wants_limits(&self) -> bool {
		self.view == View::Plans
	}

	fn hit(&self, at: Position) -> Option<Hit> {
		self.hits.iter().rev().find(|(r, _)| r.contains(at)).map(|(_, h)| *h)
	}

	fn hot(&self, area: Rect) -> bool {
		self.hover.is_some_and(|at| area.contains(at))
	}

	/// Changes what the numbers cover, with a way back.
	fn go(&mut self, change: impl FnOnce(&mut Stats)) {
		let before = self.place();
		change(self);
		self.moved();
		self.scroll = 0;
		if self.place() != before {
			self.back.push(before);
			for table in &mut self.tables {
				(table.selected, table.offset) = (0, 0);
				table.keys.clear();
			}
		}
	}

	/// Other bars are coming: nothing may still point at the old ones.
	fn moved(&mut self) {
		(self.cursor, self.drag) = (None, None);
	}

	fn place(&self) -> Place {
		Place {
			range: self.range,
			bucket: self.bucket,
			filters: self.filters.clone(),
			lists: [self.tables[0].dim, self.tables[1].dim],
		}
	}

	fn go_back(&mut self) {
		let Some(place) = self.back.pop() else { return };
		(self.range, self.bucket, self.filters) = (place.range, place.bucket, place.filters);
		for (table, dim) in self.tables.iter_mut().zip(place.lists) {
			if table.dim != dim {
				table.list(dim);
			}
			table.keys.clear();
		}
		self.moved();
	}

	/// Narrows everything to one value of a table.
	fn open(&mut self, table: usize, row: usize) {
		let Some(value) = self.tables[table].keys.get(row).cloned() else {
			return;
		};
		let dim = self.tables[table].dim;
		let now = self.now;
		self.go(|s| {
			let day = parse_day(&value).map(midnight);
			let month = parse_day(&format!("{value}-01")).map(midnight);
			match (dim, day, month) {
				(Dim::Day, Some(day), _) => s.range = s.range.cut(day, day + TimeDelta::days(1), now),
				(Dim::Month, _, Some(month)) => s.range = s.range.cut(month, add_months(month, 1), now),
				_ => s.filters.push((dim, value)),
			}
			if dim.is_time() {
				s.bucket = None;
			}
			s.relist(dim);
		});
	}

	/// Moves every table off `dim`, which now holds a single value.
	fn relist(&mut self, dim: Dim) {
		for i in 0..self.tables.len() {
			if self.tables[i].dim != dim {
				continue;
			}
			let other = self.tables[1 - i].dim;
			let fresh = |d: &Dim| *d != dim && *d != other && !self.filters.iter().any(|(f, _)| f == d);
			let next = std::iter::once(dim.under()).chain(Dim::ALL).find(fresh);
			if let Some(next) = next {
				self.tables[i].list(next);
			}
		}
	}

	fn zoom(&mut self, first: usize, last: usize) {
		let (first, last) = (first.min(last), first.max(last));
		if let (Some(&(from, _)), Some(&(_, to))) = (self.bars.get(first), self.bars.get(last)) {
			let range = self.range.cut(from, to, self.now);
			self.go(|s| (s.range, s.bucket) = (range, None));
		}
	}

	fn act(&mut self, hit: Hit) {
		match hit {
			Hit::View(view) => (self.view, self.scroll) = (view, 0),
			Hit::Range(range) => self.go(|s| (s.range, s.bucket) = (range, None)),
			Hit::Step(by) => {
				if let Some(range) = self.range.step(by, self.now) {
					self.go(|s| s.range = range);
				}
			}
			Hit::Unfilter(i) if i < self.filters.len() => self.go(|s| _ = s.filters.remove(i)),
			Hit::Back => self.go_back(),
			Hit::Metric(metric) => self.measure(metric),
			Hit::Bucket => {
				let at = self.bars.first().map_or(1, |(from, to)| {
					Bucket::ALL.iter().position(|b| b.next(*from) == *to).unwrap_or(1)
				});
				self.bucket = Some(Bucket::ALL[(at + 1) % Bucket::ALL.len()]);
				self.moved();
			}
			Hit::List(table, dim) => {
				self.pane = table;
				// The two tables never list the same thing.
				if self.tables[1 - table].dim == dim {
					let mine = self.tables[table].dim;
					self.tables[1 - table].list(mine);
				}
				self.tables[table].list(dim);
			}
			Hit::Sort(table, by) => {
				self.pane = table;
				let table = &mut self.tables[table];
				table.up = if table.sort == by { !table.up } else { by == Sort::Name };
				table.sort = by;
				table.offset = 0;
			}
			Hit::Row(table, row) => {
				self.pane = table;
				self.open(table, row);
			}
			Hit::Limit(i) => self.limit = i,
			Hit::Local(i) => {
				if let Some((dim, value)) = self.local.get(i).cloned() {
					self.go(|s| match s.filters.iter().position(|(d, _)| *d == dim) {
						Some(at) => _ = s.filters.remove(at),
						None => s.filters.push((dim, value)),
					});
				}
			}
			_ => {}
		}
	}

	/// Measures something else, everywhere at once, largest first.
	fn measure(&mut self, metric: Metric) {
		self.metric = metric;
		for table in &mut self.tables {
			if !table.dim.is_time() {
				(table.sort, table.up, table.offset, table.selected) = (Sort::Metric, false, 0, 0);
			}
		}
	}

	/// Handles the pointer; true when the screen changed.
	pub fn mouse(&mut self, event: MouseEvent) -> bool {
		let at = Position::new(event.column, event.row);
		let hit = self.hit(at);
		match event.kind {
			MouseEventKind::Moved => {
				let before = self.hover.and_then(|p| self.hit(p));
				self.hover = Some(at);
				before != hit
			}
			MouseEventKind::Down(MouseButton::Left) => {
				self.hover = Some(at);
				match hit {
					Some(Hit::Bar(i)) => self.drag = Some((i, i)),
					Some(hit) => self.act(hit),
					None => {}
				}
				true
			}
			MouseEventKind::Drag(MouseButton::Left) => {
				let Some((first, last)) = self.drag else { return false };
				// The pointer may leave the chart up or down while it marks a stretch.
				let bar = self.hits.iter().find_map(|(r, h)| match h {
					Hit::Bar(i) if (r.left()..r.right()).contains(&at.x) => Some(*i),
					_ => None,
				});
				let to = bar.unwrap_or(last);
				self.hover = Some(at);
				self.drag = Some((first, to));
				to != last
			}
			MouseEventKind::Up(MouseButton::Left) => match self.drag.take() {
				Some((first, last)) => {
					self.zoom(first, last);
					true
				}
				None => false,
			},
			MouseEventKind::Down(_) => {
				self.go_back();
				true
			}
			MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
				let down = event.kind == MouseEventKind::ScrollDown;
				let under = |wanted: &dyn Fn(&Hit) -> bool| self.hits.iter().any(|(r, h)| r.contains(at) && wanted(h));
				if let Some(t) = (0..2).find(|t| under(&|h| *h == Hit::Table(*t))) {
					let table = &mut self.tables[t];
					let most = table.keys.len().saturating_sub(table.height);
					let to = table.offset.saturating_add_signed(if down { 3 } else { -3 });
					table.offset = to.min(most);
				} else if under(&|h| *h == Hit::Chart) {
					self.act(Hit::Step(if down { 1 } else { -1 }));
				} else if under(&|h| *h == Hit::Scroll) {
					self.scroll = self.scroll.saturating_add_signed(if down { 3 } else { -3 });
				} else {
					return false;
				}
				true
			}
			_ => false,
		}
	}

	/// Handles a key; false when it means nothing here.
	pub fn key(&mut self, code: KeyCode) -> bool {
		self.hover = None;
		let turn = |at: usize, by: isize, n: usize| (at as isize + by).rem_euclid(n as isize) as usize;
		match code {
			KeyCode::Char(c @ '1'..='4') => self.act(Hit::View(View::ALL[c as usize - '1' as usize].0)),
			KeyCode::Char('v') => {
				let at = View::ALL.iter().position(|(v, _)| *v == self.view).unwrap_or(0);
				self.act(Hit::View(View::ALL[turn(at, 1, 4)].0));
			}
			KeyCode::Char(c @ ('f' | 'F')) => {
				let n = Range::PRESETS.len();
				let at = Range::PRESETS.iter().position(|(r, _)| *r == self.range);
				let next = at.map_or(0, |i| turn(i, if c == 'f' { 1 } else { -1 }, n));
				self.act(Hit::Range(Range::PRESETS[next].0));
			}
			KeyCode::Char('[') => self.act(Hit::Step(-1)),
			KeyCode::Char(']') => self.act(Hit::Step(1)),
			KeyCode::Char('x') => self.go(|s| s.filters.clear()),
			KeyCode::Backspace => self.go_back(),
			_ => match self.view {
				View::Usage => return self.usage_key(code),
				View::Plans => match code {
					KeyCode::Up => self.limit = self.limit.saturating_sub(1),
					KeyCode::Down => self.limit += 1,
					_ => return false,
				},
				View::Local | View::Sources => match code {
					KeyCode::Up => self.scroll = self.scroll.saturating_sub(1),
					KeyCode::Down => self.scroll += 1,
					KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(10),
					KeyCode::PageDown => self.scroll += 10,
					_ => return false,
				},
			},
		}
		true
	}

	fn usage_key(&mut self, code: KeyCode) -> bool {
		let turn = |at: usize, by: isize, n: usize| (at as isize + by).rem_euclid(n as isize) as usize;
		let sideways = match code {
			KeyCode::Left => -1,
			_ => 1,
		};
		let last_bar = self.bars.len().saturating_sub(1);
		match code {
			KeyCode::Char(c @ ('m' | 'M')) => {
				let n = Metric::ALL.len();
				let at = Metric::ALL.iter().position(|m| *m == self.metric).unwrap_or(0);
				self.measure(Metric::ALL[turn(at, if c == 'm' { 1 } else { -1 }, n)]);
			}
			KeyCode::Char('b') => self.act(Hit::Bucket),
			KeyCode::Char('p') => {
				// A table without height was not drawn.
				let shown = |p: usize| p == 2 || self.tables[p].height > 0;
				let next = (1..=3).map(|by| (self.pane + by) % 3).find(|p| shown(*p));
				self.pane = next.unwrap_or(0);
				self.cursor = (self.pane == 2).then_some(last_bar);
			}
			KeyCode::Left | KeyCode::Right if self.pane == 2 => {
				let at = self.cursor.unwrap_or(last_bar).saturating_add_signed(sideways);
				self.cursor = Some(at.min(last_bar));
			}
			KeyCode::Enter if self.pane == 2 => {
				if let Some(at) = self.cursor {
					self.zoom(at, at);
				}
			}
			_ if self.pane == 2 => return false,
			KeyCode::Left | KeyCode::Right => {
				let at = Dim::ALL.iter().position(|d| *d == self.tables[self.pane].dim);
				let dim = Dim::ALL[turn(at.unwrap_or(0), sideways, Dim::ALL.len())];
				self.act(Hit::List(self.pane, dim));
			}
			KeyCode::Char('s') => {
				let by = match self.tables[self.pane].sort {
					Sort::Metric => Sort::Name,
					Sort::Name => Sort::Last,
					Sort::Last => Sort::Metric,
				};
				self.act(Hit::Sort(self.pane, by));
			}
			KeyCode::Char('S') => self.act(Hit::Sort(self.pane, self.tables[self.pane].sort)),
			KeyCode::Up => self.tables[self.pane].select(-1),
			KeyCode::Down => self.tables[self.pane].select(1),
			KeyCode::PageUp => self.tables[self.pane].select(-10),
			KeyCode::PageDown => self.tables[self.pane].select(10),
			KeyCode::Home => self.tables[self.pane].select(isize::MIN),
			KeyCode::End => self.tables[self.pane].select(isize::MAX),
			KeyCode::Enter => self.open(self.pane, self.tables[self.pane].selected),
			_ => return false,
		}
		true
	}

	pub fn draw(&mut self, frame: &mut Frame, area: Rect, live: &Live) {
		self.draw_at(frame, area, live, Local::now().naive_local());
	}

	fn draw_at(&mut self, frame: &mut Frame, area: Rect, live: &Live, now: NaiveDateTime) {
		self.now = now;
		self.hits.clear();
		self.bars.clear();
		self.tables.iter_mut().for_each(|t| t.height = 0);
		// Out of `self` while its numbers are borrowed.
		let rows = std::mem::take(&mut self.rows);
		let used = self.draw_controls(frame, area);
		// The keys give way to the exact numbers on a low screen.
		let keys = u16::from(area.height >= 28);
		let [_, body, status, hint] = Layout::vertical([
			Constraint::Length(used),
			Constraint::Min(0),
			Constraint::Length(1),
			Constraint::Length(keys),
		])
		.areas(area);
		let said = match self.view {
			View::Usage => self.draw_usage(frame, body, &rows, live, now),
			View::Plans => self.draw_plans(frame, body, live),
			View::Local => self.draw_local(frame, body, live, now),
			View::Sources => self.draw_sources(frame, body, live, &rows),
		};
		self.rows = rows;
		let keys_line = Span::styled(self.hint(area.width.into()), Style::new().fg(DIM));
		match said {
			Some(said) => {
				let said = format!(" {}", said.trim());
				let line = Span::styled(cell(&said, status.width.into(), false), Style::new().fg(TEXT));
				text(frame, status, line);
			}
			None if keys == 0 => text(frame, status, keys_line.clone()),
			None => {}
		}
		if keys > 0 {
			text(frame, hint, keys_line);
		}
	}

	fn hint(&self, width: usize) -> String {
		let keys: &[&str] = match (self.view, self.pane) {
			(View::Usage, 2) => &["←→ bar", "Enter zoom", "p tables", "b hour/day/week", "m measure"],
			(View::Usage, _) => &["↑↓ Enter open", "←→ list", "s S sort", "m measure", "p pane", "b bars"],
			(View::Plans, _) => &["↑↓ limit"],
			_ => &["↑↓ scroll"],
		};
		let shared = [
			"Backspace back",
			"f range",
			"[ ] earlier/later",
			"1-4 view",
			"r refresh",
		];
		let mut line = String::from(" ");
		for (i, key) in keys.iter().chain(&shared).enumerate() {
			if line.width() + key.width() + 3 > width {
				break;
			}
			line += if i > 0 { " · " } else { "" };
			line += key;
		}
		line
	}

	/// The row of views, ranges and filters; it wraps on a narrow screen. Returns its height.
	fn draw_controls(&mut self, frame: &mut Frame, area: Rect) -> u16 {
		let gap = || Chip {
			text: "│".into(),
			hit: None,
			on: false,
		};
		let mut chips: Vec<Chip> = View::ALL
			.iter()
			.map(|(view, name)| chip(*name, Hit::View(*view), *view == self.view))
			.collect();
		if matches!(self.view, View::Usage | View::Local) {
			chips.push(gap());
			for (range, name) in Range::PRESETS {
				chips.push(chip(name, Hit::Range(range), range == self.range));
			}
			if self.range != Range::All {
				chips.push(chip("‹", Hit::Step(-1), false));
				if matches!(self.range, Range::Between(..)) {
					chips.push(chip(
						format!("{} ×", self.range.label()),
						Hit::Range(Range::Days30),
						true,
					));
				}
				chips.push(chip("›", Hit::Step(1), false));
			}
			for (i, (dim, value)) in self.filters.iter().enumerate() {
				if self.view == View::Local && !matches!(dim, Dim::Model | Dim::Machine) {
					continue;
				}
				let any = self.rows.iter().map(|(_, r)| r).find(|r| dim.of(r) == value.as_str());
				let name = format!("{}: {} ×", dim.name(), dim.show(value, any, 30));
				chips.push(chip(name, Hit::Unfilter(i), true));
			}
			if !self.back.is_empty() {
				chips.push(chip("back", Hit::Back, false));
			}
		}
		let (mut x, mut y) = (area.x, area.y);
		for c in chips {
			let width = c.text.width() as u16 + 2;
			if x > area.x && x + width > area.right() {
				(x, y) = (area.x, y + 1);
			}
			// A separator never starts a line.
			if y >= area.bottom() || c.hit.is_none() && x == area.x {
				continue;
			}
			let spot = Rect { x, y, width, height: 1 }.intersection(area);
			self.draw_chip(frame, spot, &c);
			x += width;
		}
		y - area.y + 1
	}

	fn draw_chip(&mut self, frame: &mut Frame, spot: Rect, chip: &Chip) {
		let mut style = match (chip.on, chip.hit) {
			(true, _) => Style::new()
				.fg(BLUE)
				.add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
			(_, None) => Style::new().fg(DIM),
			_ => Style::new().fg(GRAY),
		};
		if chip.hit.is_some() && self.hot(spot) {
			style = style.fg(TEXT).bg(HOVERED);
		}
		let line = Line::from(vec![
			Span::raw(" "),
			Span::styled(chip.text.clone(), style),
			Span::raw(" "),
		]);
		text(frame, spot, line);
		if let Some(hit) = chip.hit {
			self.hits.push((spot, hit));
		}
	}

	/// Chips on a panel's top border; when they do not all fit, the one that is on does.
	fn draw_tabs(&mut self, frame: &mut Frame, area: Rect, mut chips: Vec<Chip>) {
		let room = area.width.saturating_sub(4) as usize;
		let wide = |chips: &[Chip]| chips.iter().map(|c| c.text.width() + 2).sum::<usize>();
		while wide(&chips) > room {
			let Some(on) = chips.iter().position(|c| c.on) else {
				break;
			};
			if on + 1 < chips.len() {
				chips.pop();
			} else if on > 0 {
				chips.remove(0);
			} else {
				break;
			}
		}
		let mut x = area.x + 2;
		for c in chips {
			let width = c.text.width() as u16 + 2;
			let spot = Rect {
				x,
				y: area.y,
				width,
				height: 1,
			}
			.intersection(area);
			self.draw_chip(frame, spot, &c);
			x += width;
		}
	}

	/// Usage of every app. Returns the full numbers of what the pointer or the cursor is on.
	fn draw_usage(
		&mut self,
		frame: &mut Frame,
		area: Rect,
		all: &[(NaiveDateTime, Row)],
		live: &Live,
		now: NaiveDateTime,
	) -> Option<String> {
		let bounds = self.range.bounds(now);
		let picked: Vec<&(NaiveDateTime, Row)> = all
			.iter()
			.filter(|(at, r)| bounds.is_none_or(|(from, to)| (from..to).contains(at)) && matches(&self.filters, r))
			.collect();
		if picked.is_empty() {
			self.tables.iter_mut().for_each(|t| t.keys.clear());
			let words = if live.summaries.is_none() {
				"Reading the logs…"
			} else {
				"Nothing was used in this range with these filters."
			};
			text(frame, area, Span::styled(format!("  {words}"), Style::new().fg(GRAY)));
			return None;
		}
		let rows: Vec<&Row> = picked.iter().map(|(_, r)| r).collect();
		let mut total = Sum::default();
		rows.iter().for_each(|r| total.add(r));

		let room = area.height.saturating_sub(2);
		let chart = if room < 14 { 0 } else { (room * 2 / 5).clamp(7, 15) };
		let [cards, chart, tables] =
			Layout::vertical([Constraint::Length(2), Constraint::Length(chart), Constraint::Min(0)]).areas(area);
		self.draw_cards(frame, cards, &total);

		let two = tables.width >= 130;
		if !two && self.pane == 1 {
			self.pane = 0;
		}
		let mut groups = group(self.tables[0].dim, &rows);
		sort(&mut groups, Sort::Metric, self.metric, false);
		let series = self.colour(&groups);
		let mut said = self.draw_chart(frame, chart, &picked, bounds, now, &series);

		let halves = Layout::horizontal([Constraint::Ratio(1, 2); 2]).areas::<2>(tables);
		let places = if two { halves.to_vec() } else { vec![tables] };
		for (i, place) in places.into_iter().enumerate() {
			let mut groups = if i == 0 {
				std::mem::take(&mut groups)
			} else {
				group(self.tables[i].dim, &rows)
			};
			let table = &self.tables[i];
			sort(&mut groups, table.sort, self.metric, table.up);
			let on = self.draw_table(frame, place, i, &groups, &total, if i == 0 { &series } else { &[] });
			said = said.or(on);
		}
		said.or_else(|| self.hot(cards).then(|| in_full(&total)))
	}

	/// Gives the largest groups a colour each, keeping the ones they already wear.
	fn colour(&mut self, groups: &[Group]) -> Vec<(String, Color)> {
		let dim = self.tables[0].dim;
		// A session can use several models, so parts of a session count would not add up to it.
		let whole = matches!(dim, Dim::App | Dim::Machine | Dim::Session);
		if dim.is_time() || self.metric == Metric::Sessions && !whole {
			return Vec::new();
		}
		let top: Vec<String> = groups
			.iter()
			.filter(|g| self.metric.value(&g.sum) > 0.0)
			.take(SERIES.len())
			.map(|g| g.key.to_string())
			.collect();
		let worn = |s: &Stats, key: &String| s.colours.get(&(dim, key.clone())).copied();
		let mut free: Vec<usize> = (0..SERIES.len())
			.filter(|i| !top.iter().any(|key| worn(self, key) == Some(*i)))
			.collect();
		for key in &top {
			if worn(self, key).is_none() {
				let slot = free.remove(0);
				self.colours.retain(|(d, _), worn| *d != dim || *worn != slot);
				self.colours.insert((dim, key.clone()), slot);
			}
		}
		top.into_iter()
			.map(|key| {
				let slot = worn(self, &key).unwrap_or(0);
				(key, SERIES[slot])
			})
			.collect()
	}

	fn draw_cards(&mut self, frame: &mut Frame, area: Rect, total: &Sum) {
		let fit = usize::from(area.width / 13).clamp(1, Metric::ALL.len());
		let first = &Metric::FIRST[..fit];
		let shown: Vec<Metric> = Metric::ALL
			.into_iter()
			.filter(|m| first.contains(m) || *m == self.metric)
			.collect();
		let spots = Layout::horizontal(vec![Constraint::Ratio(1, shown.len() as u32); shown.len()]).split(area);
		for (metric, spot) in shown.into_iter().zip(spots.iter()) {
			let on = metric == self.metric;
			let mut label = Style::new().fg(if on { BLUE } else { GRAY });
			if on {
				label = label.add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
			}
			let back = if self.hot(*spot) { HOVERED } else { Color::Reset };
			let lines = vec![
				Line::from(vec![Span::raw(" "), Span::styled(metric.name(), label)]),
				Line::from(Span::styled(
					format!(" {}", metric.show(total)),
					Style::new().fg(YELLOW).add_modifier(Modifier::BOLD),
				)),
			];
			frame.render_widget(Paragraph::new(lines).style(Style::new().bg(back)), *spot);
			self.hits.push((*spot, Hit::Metric(metric)));
		}
	}

	fn draw_chart(
		&mut self,
		frame: &mut Frame,
		area: Rect,
		picked: &[&(NaiveDateTime, Row)],
		bounds: Option<(NaiveDateTime, NaiveDateTime)>,
		now: NaiveDateTime,
		series: &[(String, Color)],
	) -> Option<String> {
		if area.height == 0 {
			return None;
		}
		let dated = || picked.iter().map(|(at, _)| *at).filter(|at| *at > NaiveDateTime::MIN);
		let (from, to) = bounds.unwrap_or_else(|| {
			let end = midnight(now.date()) + TimeDelta::days(1);
			(dated().min().unwrap_or(now), end)
		});
		let inner = Block::bordered().inner(area);
		let bucket = self.bucket_for(from, to, inner.width);
		self.bars = bucket.split(from, to);
		let past = self.bars.len().saturating_sub(inner.width.into());
		self.bars.drain(..past);

		let dim = self.tables[0].dim;
		let metric = self.metric;
		let mut totals: Vec<Sum> = Vec::new();
		totals.resize_with(self.bars.len(), Sum::default);
		let mut parts = vec![vec![0.0; series.len()]; self.bars.len()];
		let mut split: BTreeMap<(usize, usize), Sum> = BTreeMap::new();
		for (at, r) in picked {
			let Some(i) = self.bars.partition_point(|(start, _)| start <= at).checked_sub(1) else {
				continue;
			};
			totals[i].add(r);
			if let Some(s) = series.iter().position(|(key, _)| dim.of(r) == key.as_str()) {
				split.entry((i, s)).or_default().add(r);
			}
		}
		for ((i, s), sum) in &split {
			parts[*i][*s] = metric.value(sum);
		}
		let bars: Vec<Bar> = self
			.bars
			.iter()
			.enumerate()
			.map(|(i, (start, _))| {
				let whole = metric.value(&totals[i]);
				let rest = (whole - parts[i].iter().sum::<f64>()).max(0.0);
				let mut stack: Vec<(Color, f64)> = series.iter().map(|s| s.1).zip(parts[i].iter().copied()).collect();
				stack.push((if series.is_empty() { SERIES[0] } else { GRAY }, rest));
				Bar {
					axis: bucket.axis(*start),
					parts: stack,
					value: metric.format(whole),
				}
			})
			.collect();
		let peak = (0..bars.len()).max_by(|a, b| metric.value(&totals[*a]).total_cmp(&metric.value(&totals[*b])));
		let max = peak.map_or(0.0, |i| metric.value(&totals[i]));

		frame.render_widget(frame_of(self.pane == 2), area);
		self.hits.push((area, Hit::Chart));
		let marked = self.drag.map(|(a, b)| a.min(b)..=a.max(b));
		let hover = self.hover;
		let cursor = self.cursor;
		let columns = draw_bars(frame, inner, &bars, max, |i, column| match &marked {
			Some(marked) => marked.contains(&i),
			None => hover.is_some_and(|at| column.contains(at)) || cursor == Some(i),
		});
		let on = columns.iter().position(|c| self.hot(*c)).or(cursor);
		for (i, column) in columns.into_iter().enumerate() {
			self.hits.push((column, Hit::Bar(i)));
		}
		self.draw_tabs(
			frame,
			area,
			vec![
				chip(metric.name(), Hit::Chart, true),
				chip(format!("per {}", bucket.name()), Hit::Bucket, false),
			],
		);
		// What one bar holds, its parts largest first; without one, where the peak is.
		let mut note: Vec<Span> = Vec::new();
		match (&marked, on, peak) {
			(Some(marked), _, _) => {
				let last = self.bars.len() - 1;
				let from = self.bars[(*marked.start()).min(last)].0;
				let to = self.bars[(*marked.end()).min(last)].1;
				note.push(Span::styled(
					Range::Between(from, to).label(),
					Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
				));
			}
			(None, Some(i), _) if i < totals.len() => {
				note.push(Span::styled(
					metric.show(&totals[i]),
					Style::new().fg(YELLOW).add_modifier(Modifier::BOLD),
				));
				note.push(Span::styled(
					format!("  {}", bucket.label(self.bars[i].0)),
					Style::new().fg(TEXT),
				));
				let mut largest: Vec<usize> = (0..series.len()).filter(|s| parts[i][*s] > 0.0).collect();
				largest.sort_by(|a, b| parts[i][*b].total_cmp(&parts[i][*a]));
				for s in largest.into_iter().take(3) {
					note.push(Span::styled("  ■ ", Style::new().fg(series[s].1)));
					let name = dim.show(&series[s].0, None, 20);
					note.push(Span::styled(
						format!("{name} {}", metric.format(parts[i][s])),
						Style::new().fg(GRAY),
					));
				}
			}
			(None, None, Some(i)) if max > 0.0 => note.push(Span::styled(
				format!("peak {} on {}", metric.format(max), bucket.label(self.bars[i].0)),
				Style::new().fg(GRAY),
			)),
			_ => {}
		}
		let mut line = Line::from(note);
		let room = usize::from(area.width).saturating_sub(metric.name().width() + 20);
		while line.width() > room && line.spans.len() > 2 {
			line.spans.truncate(line.spans.len() - 2);
		}
		if line.width() > 0 && line.width() <= room {
			let width = line.width() as u16 + 2;
			let spot = Rect {
				x: area.right() - width - 1,
				y: area.y,
				width,
				height: 1,
			};
			line.spans.insert(0, Span::raw(" "));
			line.push_span(Span::raw(" "));
			text(frame, spot, line);
		}
		on.filter(|i| marked.is_none() && *i < totals.len())
			.map(|i| in_full(&totals[i]))
	}

	/// The chosen stretch per bar, or a fitting one; always coarse enough for every bar to have a column.
	fn bucket_for(&self, from: NaiveDateTime, to: NaiveDateTime, width: u16) -> Bucket {
		let hours = (to - from).num_hours();
		let wanted = self.bucket.unwrap_or(match hours {
			0..=50 => Bucket::Hour,
			51..=2_900 => Bucket::Day,
			_ => Bucket::Week,
		});
		let fits = |b: &Bucket| {
			let each = match b {
				Bucket::Hour => 1,
				Bucket::Day => 24,
				Bucket::Week => 168,
				Bucket::Month => return true,
			};
			hours / each < i64::from(width)
		};
		let all = Bucket::ALL.into_iter();
		all.filter(|b| *b >= wanted).find(fits).unwrap_or(Bucket::Month)
	}

	fn draw_table(
		&mut self,
		frame: &mut Frame,
		area: Rect,
		t: usize,
		groups: &[Group],
		total: &Sum,
		series: &[(String, Color)],
	) -> Option<String> {
		if area.height < 4 || area.width < 24 {
			return None;
		}
		let dim = self.tables[t].dim;
		let inner = Block::bordered().inner(area);
		let height = usize::from(inner.height) - 1;
		{
			let table = &mut self.tables[t];
			table.keys = groups.iter().map(|g| g.key.to_string()).collect();
			table.height = height;
			table.selected = table.selected.min(groups.len().saturating_sub(1));
			table.offset = table.offset.min(groups.len().saturating_sub(height));
		}
		let offset = self.tables[t].offset;
		let shown = groups.len().min(offset + height);
		let count = if groups.len() > height {
			format!(" {}–{shown} of {} ", offset + 1, groups.len())
		} else {
			format!(" {} ", groups.len())
		};
		let block = frame_of(self.pane == t)
			.title_bottom(Line::from(Span::styled(count, Style::new().fg(GRAY))).right_aligned());
		frame.render_widget(block, area);
		self.hits.push((area, Hit::Table(t)));
		let filtered: Vec<Dim> = self.filters.iter().map(|(d, _)| *d).collect();
		let tabs = Dim::ALL
			.into_iter()
			.filter(|d| *d == dim || !filtered.contains(d))
			.map(|d| chip(d.name(), Hit::List(t, d), d == dim))
			.collect();
		self.draw_tabs(frame, area, tabs);

		// The name takes what the columns leave; the measured one always has a column.
		let name_min = if matches!(dim, Dim::Project | Dim::Session | Dim::Model) {
			26
		} else {
			18
		};
		let mut left = inner.width.saturating_sub(name_min);
		let mut fits = |width: u16| {
			let ok = width <= left;
			left -= if ok { width } else { 0 };
			ok
		};
		fits(self.metric.column().1);
		let mut metrics = vec![self.metric];
		let mut last = false;
		for (i, m) in Metric::FIRST.into_iter().enumerate() {
			if m != self.metric && fits(m.column().1) {
				metrics.push(m);
			}
			// The last use matters more than the finer counts.
			if i == 5 {
				last = fits(13);
			}
		}
		let with_share = fits(6);
		let mut columns: Vec<(Option<Metric>, Sort, &str, u16)> = Vec::new();
		if with_share {
			columns.push((None, Sort::Metric, "Share", 6));
		}
		for m in Metric::ALL.into_iter().filter(|m| metrics.contains(m)) {
			let (head, width) = m.column();
			columns.push((Some(m), Sort::Metric, head, width));
		}
		if last {
			columns.push((None, Sort::Last, "Last used", 13));
		}
		let name_width = inner.width.saturating_sub(columns.iter().map(|c| c.3).sum());

		let (sorted, up) = (self.tables[t].sort, self.tables[t].up);
		let arrow = if up { "▴" } else { "▾" };
		let mut x = inner.x;
		let mut heading = |s: &mut Stats, words: &str, width: u16, on: bool, right: bool, hit: Hit| {
			let spot = Rect {
				x,
				y: inner.y,
				width,
				height: 1,
			};
			let words = if on { format!("{words}{arrow}") } else { words.into() };
			let mut style = Style::new().fg(if on { TEXT } else { GRAY });
			if s.hot(spot) {
				style = style.fg(TEXT).bg(HOVERED);
			}
			text(frame, spot, Span::styled(cell(&words, width.into(), right), style));
			s.hits.push((spot, hit));
			x += width;
		};
		let name_on = sorted == Sort::Name;
		heading(self, "  Name", name_width, name_on, false, Hit::Sort(t, Sort::Name));
		for (metric, by, head, width) in &columns {
			let on = sorted == *by && (*metric == Some(self.metric) || *by == Sort::Last);
			let hit = match metric {
				// Sorting by another measure measures everything by it.
				Some(m) if *m != self.metric => Hit::Metric(*m),
				_ => Hit::Sort(t, *by),
			};
			heading(self, head, *width, on, true, hit);
		}

		let whole = self.metric.value(total);
		let mut said = None;
		for (i, g) in groups.iter().enumerate().skip(offset).take(height) {
			let spot = row_at(inner, inner.y + 1 + (i - offset) as u16);
			let mark = series.iter().find(|(key, _)| *key == g.key).map(|(_, c)| *c);
			let name = dim.show(&g.key, Some(g.any), usize::from(name_width).saturating_sub(3));
			let mark = match mark {
				Some(colour) => Span::styled("■ ", Style::new().fg(colour)),
				None if !series.is_empty() => Span::styled("■ ", Style::new().fg(GRAY)),
				None => Span::raw("  "),
			};
			let mut spans = vec![
				mark,
				Span::styled(
					cell(&name, usize::from(name_width).saturating_sub(2), false),
					Style::new().fg(TEXT),
				),
			];
			for (metric, by, _, width) in &columns {
				let value = match (metric, by) {
					(Some(m), _) => m.show(&g.sum),
					(None, Sort::Last) => when(g.sum.row.last),
					_ if whole > 0.0 => format!("{:.0}%", self.metric.value(&g.sum) * 100.0 / whole),
					_ => "—".into(),
				};
				let colour = if metric.is_some() { TEXT } else { GRAY };
				spans.push(Span::styled(
					cell(&value, usize::from(*width), true),
					Style::new().fg(colour),
				));
			}
			let hot = self.hot(spot);
			let chosen = self.pane == t && self.tables[t].selected == i;
			let back = match (hot, chosen) {
				(true, _) => HOVERED,
				(_, true) => SELECTED,
				_ => Color::Reset,
			};
			frame.render_widget(Paragraph::new(Line::from(spans)).style(Style::new().bg(back)), spot);
			self.hits.push((spot, Hit::Row(t, i)));
			if hot || chosen && self.hover.is_none() {
				said = Some(format!(" {}: {}", dim.show(&g.key, Some(g.any), 40), in_full(&g.sum)));
			}
		}
		said
	}

	/// Every plan limit with its pace, and the chosen one's earlier windows.
	fn draw_plans(&mut self, frame: &mut Frame, area: Rect, live: &Live) -> Option<String> {
		let limits = live.limits.unwrap_or_default();
		let real: Vec<usize> = (0..limits.len()).filter(|i| limits[*i].percent.is_some()).collect();
		self.limit = self.limit.min(real.len().saturating_sub(1));
		let chosen = real.get(self.limit).copied();
		let needed = statsview::usage_height(live.limits, true);
		let chart = if area.height >= needed + 8 { 10 } else { 0 };
		let [plans, chart] = Layout::vertical([Constraint::Min(0), Constraint::Length(chart)]).areas(area);
		let hover = self.hover;
		let spots = statsview::draw_usage(frame, plans, live.limits, |i, spot| {
			if hover.is_some_and(|at| spot.contains(at)) && limits[i].percent.is_some() {
				Some(HOVERED)
			} else {
				(Some(i) == chosen).then_some(SELECTED)
			}
		});
		for (i, spot) in spots {
			if let Some(n) = real.iter().position(|r| *r == i) {
				self.hits.push((spot, Hit::Limit(n)));
			}
		}
		let limit = &limits[chosen?];
		if chart.height == 0 {
			return None;
		}
		let words = format!("{} {} · highest reading in each window", limit.service, limit.label);
		frame.render_widget(frame_of(false).title(title(&words)), chart);
		let inner = Block::bordered().inner(chart);
		let windows = &limit.windows[limit.windows.len().saturating_sub(usize::from(inner.width / 4))..];
		let day = |ts: i64| Local.timestamp_opt(ts, 0).single();
		let bars: Vec<Bar> = windows
			.iter()
			.map(|(resets, peak)| Bar {
				axis: day(*resets).map_or(String::new(), |t| t.format("%-d %b").to_string()),
				parts: vec![(SERIES[0], *peak)],
				value: statsview::percent(*peak),
			})
			.collect();
		let columns = draw_bars(frame, inner, &bars, 100.0, |_, column| {
			hover.is_some_and(|at| column.contains(at))
		});
		let on = columns.iter().position(|c| self.hot(*c));
		self.hits
			.extend(columns.into_iter().enumerate().map(|(i, c)| (c, Hit::Window(i))));
		on.map(|i| {
			let (resets, peak) = windows[i];
			format!(
				" window that reset on {}: at least {} used when last read",
				when(resets),
				statsview::percent(peak)
			)
		})
	}

	fn draw_local(&mut self, frame: &mut Frame, area: Rect, live: &Live, now: NaiveDateTime) -> Option<String> {
		let bounds = self.range.bounds(now);
		let at = |r: &Record| Local.timestamp_opt(r.ts, 0).single().map(|t| t.naive_local());
		let records: Vec<Record> = live
			.records
			.iter()
			.filter(|r| {
				let inside = bounds.is_none_or(|(from, to)| at(r).is_some_and(|at| (from..to).contains(&at)));
				inside
					&& self.filters.iter().all(|(dim, value)| match dim {
						Dim::Model => r.model == *value,
						Dim::Machine => r.host == *value,
						_ => true,
					})
			})
			.cloned()
			.collect();
		let [body, chart] = Layout::vertical([Constraint::Min(8), Constraint::Length(8)]).areas(area);
		let view = statsview::View {
			records: &records,
			loaded: live.loaded,
			host: live.host,
			via: live.via,
		};
		self.hits.push((body, Hit::Scroll));
		let hover = self.hover;
		let spots = statsview::draw(frame, body, &view, &mut self.scroll, |spot| {
			hover.is_some_and(|at| spot.contains(at)).then_some(HOVERED)
		});
		self.local.clear();
		for (i, (spot, model, name)) in spots.into_iter().enumerate() {
			self.local.push((if model { Dim::Model } else { Dim::Machine }, name));
			self.hits.push((spot, Hit::Local(i)));
		}

		let chats: Vec<NaiveDateTime> = records.iter().filter(|r| r.is_chat()).filter_map(at).collect();
		let (from, to) = bounds.unwrap_or_else(|| {
			let first = chats.iter().min().copied().unwrap_or(now);
			(first, midnight(now.date()) + TimeDelta::days(1))
		});
		let inner = Block::bordered().inner(chart);
		let bucket = self.bucket_for(from, to, inner.width);
		self.bars = bucket.split(from, to);
		let counts: Vec<usize> = self
			.bars
			.iter()
			.map(|(from, to)| chats.iter().filter(|at| (from..to).contains(at)).count())
			.collect();
		let bars: Vec<Bar> = self
			.bars
			.iter()
			.zip(&counts)
			.map(|((start, _), n)| Bar {
				axis: bucket.axis(*start),
				parts: vec![(SERIES[0], *n as f64)],
				value: n.to_string(),
			})
			.collect();
		frame.render_widget(
			frame_of(false).title(title(&format!("Replies per {}", bucket.name()))),
			chart,
		);
		self.hits.push((chart, Hit::Chart));
		let max = counts.iter().max().copied().unwrap_or(0) as f64;
		let marked = self.drag.map(|(a, b)| a.min(b)..=a.max(b));
		let columns = draw_bars(frame, inner, &bars, max, |i, column| match &marked {
			Some(marked) => marked.contains(&i),
			None => hover.is_some_and(|at| column.contains(at)),
		});
		let on = columns.iter().position(|c| self.hot(*c));
		self.hits
			.extend(columns.into_iter().enumerate().map(|(i, c)| (c, Hit::Bar(i))));
		on.map(|i| format!(" {}: {} replies", bucket.label(self.bars[i].0), counts[i]))
	}

	/// Where the numbers come from and what they leave out.
	fn draw_sources(
		&mut self,
		frame: &mut Frame,
		area: Rect,
		live: &Live,
		rows: &[(NaiveDateTime, Row)],
	) -> Option<String> {
		let gray = |words: String| Span::styled(words, Style::new().fg(GRAY));
		let mut lines: Vec<Line> = Vec::new();
		for s in live.summaries.unwrap_or_default() {
			let how = if !s.pulled_by.is_empty() {
				format!("fetched by {}", s.pulled_by)
			} else if s.host == live.host {
				"this machine".into()
			} else {
				"synced from that machine".into()
			};
			lines.push(Line::from(vec![
				Span::styled(s.host.clone(), Style::new().fg(TEAL).add_modifier(Modifier::BOLD)),
				gray(format!("  {how}, read {}", when(s.scanned))),
			]));
			if s.sources.is_empty() {
				lines.push(Line::from(gray("  no agent logs".into())));
			}
			for source in &s.sources {
				let logs = match source.files {
					0 => String::new(),
					1 => "  1 log".into(),
					n => format!("  {} logs", exact(n)),
				};
				lines.push(Line::from(vec![
					Span::styled(format!("  {}", cell(&source.agent, 14, false)), Style::new().fg(TEXT)),
					gray(format!("{}{logs}", source.place)),
				]));
			}
			lines.push(Line::default());
		}
		let mut notes = vec![
			"Tokens come from each app's own logs, one count per request. Input includes what the cache served.".into(),
			"The API price is what the same tokens cost at the vendors' public prices. A plan bills differently."
				.into(),
		];
		let coarse: u64 = rows.iter().map(|(_, r)| r.coarse).sum();
		if coarse > 0 {
			notes.push(format!(
				"{} requests come from logs that are deleted now. Their cache writes, thinking and advisor calls were not kept.",
				exact(coarse)
			));
		}
		let mut unpriced: BTreeMap<&str, u64> = BTreeMap::new();
		for (_, r) in rows.iter().filter(|(_, r)| r.unpriced > 0) {
			*unpriced.entry(&r.model).or_default() += r.unpriced;
		}
		if !unpriced.is_empty() {
			let mut models: Vec<_> = unpriced.into_iter().collect();
			models.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
			let models: Vec<String> = models
				.iter()
				.map(|(m, n)| {
					let name = if m.is_empty() { "unnamed" } else { m };
					format!("{name} ({} tokens)", compact(*n))
				})
				.collect();
			notes.push(format!(
				"No price is known for {}. Add one under \"prices\" in the config.",
				models.join(", ")
			));
		}
		lines.extend(notes.into_iter().map(|n| Line::from(gray(n))));
		let block = frame_of(false).title(title("Sources"));
		let inner = block.inner(area);
		let page = Paragraph::new(lines).wrap(Wrap { trim: false });
		let most = page.line_count(inner.width).saturating_sub(inner.height.into());
		self.scroll = self.scroll.min(most);
		frame.render_widget(page.scroll((self.scroll as u16, 0)).block(block), area);
		self.hits.push((area, Hit::Scroll));
		None
	}
}

pub const REPORT_HELP: &str =
	"ai-hub stats [--by LIST] [--range RANGE] [--app|--model|--machine|--project|--session|--role NAME]... [--json]
  LIST   app (default), model, machine, project, session, role, month, day, hour
  RANGE  24h, today, 7d, 30d (default), month, all, 2026-12-01 or 2026-12-01..2026-12-07";

/// The numbers of the Usage view as text, for scripts.
pub fn report(rows: Vec<Row>, args: &[String], now: NaiveDateTime) -> Result<String, String> {
	let dim_named = |name: &str| Dim::ALL.into_iter().find(|d| d.name().eq_ignore_ascii_case(name));
	let (mut by, mut range, mut filters, mut json) = (Dim::App, Range::Days30, Vec::new(), false);
	let mut args = args.iter();
	while let Some(arg) = args.next() {
		if arg == "--json" {
			json = true;
			continue;
		}
		let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
		let bad = || format!("unknown value for {arg}: {value}");
		match arg.trim_start_matches("--") {
			"by" => by = dim_named(value).ok_or_else(bad)?,
			"range" => range = Range::parse(value).ok_or_else(bad)?,
			name => {
				let dim = dim_named(name).ok_or_else(|| format!("unknown argument: {arg}"))?;
				filters.push((dim, value.clone()));
			}
		}
	}
	let bounds = range.bounds(now);
	let rows = timed(rows);
	let picked: Vec<&Row> = rows
		.iter()
		.filter(|(at, r)| bounds.is_none_or(|(from, to)| (from..to).contains(at)) && matches(&filters, r))
		.map(|(_, r)| r)
		.collect();
	let mut groups = group(by, &picked);
	let order = if by.is_time() { Sort::Name } else { Sort::Metric };
	sort(&mut groups, order, Metric::Output, by.is_time());
	let mut total = Sum::default();
	picked.iter().for_each(|r| total.add(r));
	if json {
		let object = |name: &str, sum: &Sum| {
			let r = &sum.row;
			serde_json::json!({
				"name": name, "sessions": sum.sessions(),
				"prompts": (r.prompts > 0).then_some(r.prompts), "requests": r.requests,
				"input": r.input, "cached": r.cached, "cache_write": r.cache_write, "cache_write_1h": r.cache_write_1h,
				"output": r.output, "thinking": r.thinking, "searches": r.searches, "written_bytes": r.written,
				"api_usd": (r.cost * 1e4).round() / 1e4, "unpriced_tokens": r.unpriced, "coarse_requests": r.coarse,
				"last": r.last,
			})
		};
		let answer = serde_json::json!({
			"by": by.name().to_lowercase(),
			"from": bounds.map(|b| b.0.to_string()),
			"to": bounds.map(|b| b.1.to_string()),
			"rows": groups.iter().map(|g| object(&g.key, &g.sum)).collect::<Vec<_>>(),
			"total": object("total", &total),
		});
		return Ok(answer.to_string());
	}
	let columns = [
		Metric::Sessions,
		Metric::Prompts,
		Metric::Requests,
		Metric::Input,
		Metric::Cached,
		Metric::Output,
		Metric::Cost,
	];
	let line = |name: &str, value: &dyn Fn(Metric) -> String| {
		let cells: String = columns.iter().map(|m| cell(&value(*m), 10, true)).collect();
		format!("{}{cells}", cell(name, 44, false))
	};
	let mut out = vec![line(by.name(), &|m| m.column().0.into())];
	out.extend(
		groups
			.iter()
			.map(|g| line(&by.show(&g.key, Some(g.any), 43), &|m| m.show(&g.sum))),
	);
	out.push(line("total", &|m| m.show(&total)));
	Ok(out.join("\n"))
}

#[cfg(test)]
mod tests {
	use ratatui::Terminal;
	use ratatui::backend::TestBackend;
	use ratatui::crossterm::event::KeyModifiers;

	use super::*;

	fn at(day: &str, hour: u32) -> NaiveDateTime {
		midnight(parse_day(day).unwrap()) + TimeDelta::hours(i64::from(hour))
	}

	fn row(app: &str, model: &str, day: &str, hour: u8, output: u64) -> Row {
		Row {
			host: "desk".into(),
			agent: app.into(),
			model: model.into(),
			project: format!("/work/{app}"),
			session: format!("{app}-session"),
			day: day.into(),
			hour,
			requests: 1,
			input: 10,
			output,
			..Default::default()
		}
	}

	fn screen(stats: &mut Stats, width: u16, height: u16) -> String {
		let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
		let live = Live {
			summaries: Some(&[]),
			records: &[],
			loaded: &[],
			limits: None,
			host: "desk",
			via: "desk",
		};
		terminal
			.draw(|frame| stats.draw_at(frame, frame.area(), &live, at("2026-12-14", 15)))
			.unwrap();
		terminal.backend().to_string()
	}

	fn sample() -> Stats {
		Stats {
			rows: timed(vec![
				row("Alpha", "big", "2026-12-14", 9, 100),
				row("Alpha", "small", "2026-12-13", 9, 50),
				row("Beta", "big", "2026-12-12", 9, 1000),
				row("Beta", "big", "2026-10-01", 9, 5000),
			]),
			..Default::default()
		}
	}

	fn click(stats: &mut Stats, wanted: Hit) {
		let spot = stats.hits.iter().rev().find(|(_, h)| *h == wanted);
		let spot = spot.unwrap_or_else(|| panic!("{wanted:?} is not on screen")).0;
		for kind in [
			MouseEventKind::Down(MouseButton::Left),
			MouseEventKind::Up(MouseButton::Left),
		] {
			stats.mouse(MouseEvent {
				kind,
				column: spot.x + spot.width / 2,
				row: spot.y + spot.height / 2,
				modifiers: KeyModifiers::NONE,
			});
		}
	}

	#[test]
	fn clicks_narrow_the_numbers_and_back_widens_them() {
		let mut stats = sample();
		let first = screen(&mut stats, 150, 40);
		// The last 30 days: 1150 tokens, not the 5000 of October.
		assert!(first.contains("1.1k") && !first.contains("6.1k"), "{first}");
		assert_eq!(stats.tables[0].keys, ["Beta", "Alpha"]);

		click(&mut stats, Hit::Row(0, 1));
		assert_eq!(stats.filters, [(Dim::App, "Alpha".to_string())]);
		let narrowed = screen(&mut stats, 150, 40);
		assert!(narrowed.contains("App: Alpha ×"), "{narrowed}");
		// The table moved on to what Alpha used.
		assert_eq!((stats.tables[0].dim, stats.tables[0].keys.len()), (Dim::Model, 2));

		let bar = stats.bars.iter().position(|b| b.0 == at("2026-12-13", 0)).unwrap();
		click(&mut stats, Hit::Bar(bar));
		assert_eq!(stats.range, Range::Between(at("2026-12-13", 0), at("2026-12-14", 0)));
		assert!(screen(&mut stats, 150, 40).contains("Sun 13 Dec 2026 ×"));
		assert_eq!(stats.tables[0].keys, ["small"]);
		assert_eq!(stats.bars.len(), 24);

		stats.key(KeyCode::Backspace);
		stats.key(KeyCode::Backspace);
		assert_eq!((stats.range, stats.filters.len()), (Range::Days30, 0));
		assert_eq!(stats.tables[0].dim, Dim::App);
	}

	#[test]
	fn dragging_over_bars_picks_the_stretch() {
		let mut stats = sample();
		screen(&mut stats, 150, 40);
		let spot = |stats: &Stats, day: &str| {
			let i = stats.bars.iter().position(|b| b.0 == at(day, 0)).unwrap();
			stats.hits.iter().find(|(_, h)| *h == Hit::Bar(i)).unwrap().0
		};
		let (from, to) = (spot(&stats, "2026-12-14"), spot(&stats, "2026-12-12"));
		let mut send = |kind, x, y| {
			stats.mouse(MouseEvent {
				kind,
				column: x,
				row: y,
				modifiers: KeyModifiers::NONE,
			})
		};
		send(MouseEventKind::Down(MouseButton::Left), from.x, from.y);
		// Below the chart, where the pointer often ends up.
		assert!(send(MouseEventKind::Drag(MouseButton::Left), to.x, to.bottom() + 5));
		send(MouseEventKind::Up(MouseButton::Left), to.x, to.bottom() + 5);
		assert_eq!(stats.range, Range::Between(at("2026-12-12", 0), at("2026-12-15", 0)));
	}

	#[test]
	fn a_change_while_marking_lets_go_of_the_bars() {
		for key in ['f', 'b', '['] {
			let mut stats = sample();
			screen(&mut stats, 150, 40);
			let last = stats.bars.len() - 1;
			stats.drag = Some((last, last));
			stats.key(KeyCode::Char(key));
			assert_eq!(stats.drag, None);
			screen(&mut stats, 150, 40);
		}
	}

	#[test]
	fn a_click_never_widens_the_range() {
		let now = at("2026-12-14", 14);
		let (from, to) = (at("2026-12-13", 0), at("2026-12-14", 0));
		let cut = Range::Day24.cut(from, to, now);
		assert_eq!(cut, Range::Between(at("2026-12-13", 14), to));
		assert_eq!(Range::All.cut(from, to, now), Range::Between(from, to));
	}

	#[test]
	fn colours_stay_with_their_app() {
		let mut stats = sample();
		screen(&mut stats, 150, 40);
		let before = stats.colours.clone();
		assert_eq!(before.len(), 2);
		// Alone or in another order, an app keeps its colour.
		stats.key(KeyCode::Char('m'));
		stats.range = Range::Today;
		screen(&mut stats, 150, 40);
		assert_eq!(stats.colours, before);
	}

	#[test]
	fn every_size_draws_and_every_key_is_safe() {
		let mut stats = sample();
		for metric in Metric::ALL {
			stats.measure(metric);
			for width in 1..60 {
				screen(&mut stats, width, 24);
			}
		}
		for (width, height) in [(1, 1), (20, 5), (56, 14), (80, 24), (104, 33), (240, 70)] {
			for key in "1mMbpsSf[]x2341".chars() {
				screen(&mut stats, width, height);
				stats.key(KeyCode::Char(key));
				for code in [
					KeyCode::Down,
					KeyCode::Right,
					KeyCode::End,
					KeyCode::Enter,
					KeyCode::Backspace,
				] {
					stats.key(code);
					screen(&mut stats, width, height);
				}
			}
		}
	}

	#[test]
	fn ranges_cover_the_right_hours() {
		let now = at("2026-11-28", 14) + TimeDelta::minutes(30);
		let inside = |range: Range, day: &str, hour| {
			let (from, to) = range.bounds(now).unwrap();
			(from..to).contains(&at(day, hour))
		};
		assert!(inside(Range::Day24, "2026-11-27", 14) && !inside(Range::Day24, "2026-11-27", 13));
		assert!(inside(Range::Today, "2026-11-28", 0) && !inside(Range::Today, "2026-11-27", 23));
		assert!(inside(Range::Week, "2026-11-22", 0) && !inside(Range::Week, "2026-11-21", 23));
		assert!(inside(Range::Days30, "2026-10-30", 0) && !inside(Range::Days30, "2026-10-29", 23));
		assert!(inside(Range::Month, "2026-11-01", 0) && !inside(Range::Month, "2026-10-31", 23));
		let october = Range::Between(at("2026-10-01", 0), at("2026-11-01", 0));
		assert_eq!(Range::Month.step(-1, now), Some(october));
		assert_eq!(october.label(), "October 2026");
		// There is nothing after today.
		assert_eq!(Range::Today.step(1, now), None);
	}

	#[test]
	fn a_report_filters_and_adds_up() {
		let rows: Vec<Row> = sample().rows.into_iter().map(|(_, r)| r).collect();
		let args = |text: &str| text.split_whitespace().map(String::from).collect::<Vec<_>>();
		let now = at("2026-12-14", 15);
		let asked = report(
			rows.clone(),
			&args("--by model --app Beta --range 2026-10-01..2026-12-12 --json"),
			now,
		);
		let answer: serde_json::Value = serde_json::from_str(&asked.unwrap()).unwrap();
		assert_eq!(answer["total"]["output"], 6000);
		assert_eq!(
			(&answer["rows"][0]["name"], &answer["total"]["sessions"]),
			(&"big".into(), &1.into())
		);
		// A model says nothing about prompts, also when a row has some.
		let mut typed = rows.clone();
		typed.push(Row {
			prompts: 3,
			written: 9,
			model: String::new(),
			..row("Beta", "", "2026-12-14", 3, 0)
		});
		let asked = report(typed, &args("--by model --json"), now);
		let answer: serde_json::Value = serde_json::from_str(&asked.unwrap()).unwrap();
		assert_eq!(answer["total"]["prompts"], 3);
		assert!(
			answer["rows"]
				.as_array()
				.unwrap()
				.iter()
				.all(|r| r["prompts"].is_null())
		);
		assert!(report(rows.clone(), &args("--range soon"), now).is_err());
		assert!(report(rows, &args("--by"), now).is_err());
	}
}
