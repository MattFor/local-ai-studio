//! Markdown for a terminal: headings, lists, quotes, tables, syntax-coloured code, links, and LaTeX turned into
//! Unicode math, so replies read well in a popup.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

// VS Code Dark+, to match the editor theme.
pub const BLUE: Color = Color::Rgb(86, 156, 214);
pub const LIGHT_BLUE: Color = Color::Rgb(156, 220, 254);
pub const TEAL: Color = Color::Rgb(78, 201, 176);
pub const YELLOW: Color = Color::Rgb(220, 220, 170);
pub const ORANGE: Color = Color::Rgb(206, 145, 120);
pub const GREEN: Color = Color::Rgb(106, 153, 85);
pub const NUMBER: Color = Color::Rgb(181, 206, 168);
pub const PURPLE: Color = Color::Rgb(197, 134, 192);
pub const RED: Color = Color::Rgb(244, 71, 71);
pub const TEXT: Color = Color::Rgb(212, 212, 212);
pub const GRAY: Color = Color::Rgb(128, 128, 128);
pub const DIM: Color = Color::Rgb(85, 85, 85);
pub const CODE_BG: Color = Color::Rgb(30, 30, 30);
pub const MATH: Color = Color::Rgb(197, 225, 255);

/// Renders for a column of `width` cells (tables are fitted to it; everything else wraps naturally).
pub fn render(text: &str, width: u16) -> Vec<Line<'static>> {
	let mut lines = Vec::new();
	let raw: Vec<&str> = text.lines().collect();
	let mut i = 0;
	let mut code: Option<String> = None;
	while i < raw.len() {
		let line = raw[i];
		let trimmed = line.trim_start();
		if trimmed.starts_with("```") {
			if code.is_some() {
				code = None;
			} else {
				let lang = trimmed.trim_start_matches('`').trim().to_lowercase();
				lines.push(Line::from(vec![
					Span::styled("  ╭─ ", Style::new().fg(DIM)),
					Span::styled(
						if lang.is_empty() {
							"code".to_string()
						} else {
							lang.clone()
						},
						Style::new().fg(GRAY),
					),
				]));
				code = Some(lang);
			}
			i += 1;
			continue;
		}
		if let Some(lang) = &code {
			let mut spans = vec![Span::styled("  │ ", Style::new().fg(DIM))];
			spans.extend(highlight(&line.replace('\t', "    "), lang));
			lines.push(Line::from(spans));
			i += 1;
			continue;
		}
		// Display math: $$ … $$ or \[ … \] on their own lines.
		if trimmed.starts_with("$$") || trimmed.starts_with("\\[") {
			let close = if trimmed.starts_with("$$") { "$$" } else { "\\]" };
			let mut body = trimmed[2..].to_string();
			while !body.contains(close) && i + 1 < raw.len() {
				i += 1;
				body.push(' ');
				body.push_str(raw[i].trim());
			}
			let body = body.split(close).next().unwrap_or("").trim().to_string();
			lines.push(Line::from(Span::styled(
				format!("    {}", latex(&body)),
				Style::new().fg(MATH).add_modifier(Modifier::BOLD),
			)));
			i += 1;
			continue;
		}
		if trimmed.starts_with('|') {
			let start = i;
			while i < raw.len() && raw[i].trim_start().starts_with('|') {
				i += 1;
			}
			lines.extend(table(&raw[start..i], width));
			continue;
		}
		lines.push(block_line(line));
		i += 1;
	}
	lines
}

fn block_line(line: &str) -> Line<'static> {
	let trimmed = line.trim_start();
	let indent = line[..line.len() - trimmed.len()].to_string();
	let body = Style::new().fg(TEXT);
	if trimmed.starts_with('#') {
		let level = trimmed.chars().take_while(|c| *c == '#').count();
		let heading = trimmed.trim_start_matches('#').trim();
		let (color, mark) = match level {
			1 => (BLUE, "█ "),
			2 => (TEAL, "▌ "),
			_ => (YELLOW, "▸ "),
		};
		let mut spans = vec![Span::styled(mark, Style::new().fg(color))];
		spans.extend(inline(heading, Style::new().fg(color).add_modifier(Modifier::BOLD)));
		return Line::from(spans);
	}
	if let Some(rest) = ["- ", "* ", "+ "]
		.iter()
		.find_map(|b| trimmed.strip_prefix(b))
		.map(str::trim_start)
	{
		let (mark, rest) = if let Some(r) = rest.strip_prefix("[ ] ") {
			("☐ ", r)
		} else if let Some(r) = rest.strip_prefix("[x] ") {
			("☑ ", r)
		} else {
			("• ", rest)
		};
		let mut spans = vec![Span::raw(indent), Span::styled(mark, Style::new().fg(TEAL))];
		spans.extend(inline(rest, body));
		return Line::from(spans);
	}
	if let Some((number, rest)) = numbered(trimmed) {
		let mut spans = vec![
			Span::raw(indent),
			Span::styled(
				format!("{number}. "),
				Style::new().fg(TEAL).add_modifier(Modifier::BOLD),
			),
		];
		spans.extend(inline(rest, body));
		return Line::from(spans);
	}
	if let Some(rest) = trimmed.strip_prefix('>') {
		let mut spans = vec![Span::styled("▍ ", Style::new().fg(PURPLE))];
		spans.extend(inline(rest.trim_start(), Style::new().fg(GRAY)));
		return Line::from(spans);
	}
	if trimmed.len() >= 3 && trimmed.chars().all(|c| c == '-' || c == '*' || c == '_') {
		return Line::from(Span::styled("─".repeat(48), Style::new().fg(DIM)));
	}
	let mut spans = vec![Span::raw(indent)];
	spans.extend(inline(trimmed, body));
	Line::from(spans)
}

fn numbered(line: &str) -> Option<(&str, &str)> {
	let digits = line.find(|c: char| !c.is_ascii_digit())?;
	if digits == 0 {
		return None;
	}
	let rest = line[digits..]
		.strip_prefix(". ")
		.or_else(|| line[digits..].strip_prefix(") "))?;
	Some((&line[..digits], rest))
}

/// Word-wraps a cell to `width` display cells without splitting grapheme clusters.
pub fn wrap_cell(text: &str, width: usize) -> Vec<String> {
	let width = width.max(1);
	let mut lines = vec![String::new()];
	for word in text.split_whitespace() {
		let used = UnicodeWidthStr::width(lines.last().expect("never empty").as_str());
		let word_width = UnicodeWidthStr::width(word);
		if used + usize::from(used > 0) + word_width <= width {
			let current = lines.last_mut().expect("never empty");
			if used > 0 {
				current.push(' ');
			}
			current.push_str(word);
			continue;
		}
		if used > 0 {
			lines.push(String::new());
		}
		let mut used = 0;
		for grapheme in word.graphemes(true) {
			let cells = UnicodeWidthStr::width(grapheme);
			if used > 0 && used + cells > width {
				lines.push(String::new());
				used = 0;
			}
			lines.last_mut().expect("never empty").push_str(grapheme);
			used += cells;
		}
	}
	lines
}

/// A Markdown table drawn with box characters; columns shrink and cells wrap when it is wider than `width`.
fn table(rows: &[&str], width: u16) -> Vec<Line<'static>> {
	let parse = |row: &str| -> Vec<String> {
		row.trim()
			.trim_matches('|')
			.split('|')
			.map(|c| strip_inline(c.trim()))
			.collect()
	};
	let is_rule = |row: &str| row.chars().all(|c| "|-: ".contains(c)) && row.contains('-');
	let cells: Vec<(Vec<String>, bool)> = rows
		.iter()
		.enumerate()
		.filter(|(_, r)| !is_rule(r))
		.map(|(i, r)| (parse(r), i == 0 && rows.get(1).is_some_and(|n| is_rule(n))))
		.collect();
	let columns = cells.iter().map(|(c, _)| c.len()).max().unwrap_or(0);
	if columns == 0 {
		return Vec::new();
	}
	let mut widths = vec![1; columns];
	for (row, _) in &cells {
		for (i, cell) in row.iter().enumerate() {
			widths[i] = widths[i].max(UnicodeWidthStr::width(cell.as_str()));
		}
	}
	// Indent 2, plus a border and two padding spaces per column, plus the closing border.
	let budget = (width as usize).saturating_sub(2 + 3 * columns + 1).max(columns * 4);
	while widths.iter().sum::<usize>() > budget {
		let widest = (0..columns).max_by_key(|&i| widths[i]).unwrap_or(0);
		if widths[widest] <= 4 {
			break;
		}
		widths[widest] -= 1;
	}
	let border = |left: &str, mid: &str, right: &str| {
		let inner: Vec<String> = widths.iter().map(|w| "─".repeat(w + 2)).collect();
		Line::from(Span::styled(
			format!("  {left}{}{right}", inner.join(mid)),
			Style::new().fg(DIM),
		))
	};
	let mut out = vec![border("┌", "┬", "┐")];
	for (row, header) in &cells {
		let wrapped: Vec<Vec<String>> = (0..columns)
			.map(|i| wrap_cell(row.get(i).map_or("", String::as_str), widths[i]))
			.collect();
		let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
		let style = if *header {
			Style::new().fg(BLUE).add_modifier(Modifier::BOLD)
		} else {
			Style::new().fg(TEXT)
		};
		for line in 0..height {
			let mut spans = vec![Span::styled("  │", Style::new().fg(DIM))];
			for (i, width) in widths.iter().enumerate() {
				let part = wrapped[i].get(line).cloned().unwrap_or_default();
				let pad = width.saturating_sub(UnicodeWidthStr::width(part.as_str()));
				// First column in the accent colour so rows are easy to scan.
				let cell_style = if i == 0 && !*header { style.fg(TEAL) } else { style };
				spans.push(Span::styled(format!(" {part}{} ", " ".repeat(pad)), cell_style));
				spans.push(Span::styled("│", Style::new().fg(DIM)));
			}
			out.push(Line::from(spans));
		}
		if *header {
			out.push(border("├", "┼", "┤"));
		}
	}
	out.push(border("└", "┴", "┘"));
	out
}

/// Plain text of a cell: markers dropped, math converted, so column widths are right.
fn strip_inline(cell: &str) -> String {
	inline(cell, Style::new())
		.into_iter()
		.map(|s| s.content.to_string())
		.collect()
}

/// Splits on `code`, **bold**, *emphasis*, [links](url) and $math$; an unclosed marker stays literal.
fn inline(text: &str, base: Style) -> Vec<Span<'static>> {
	let marks: [(&str, &str); 6] = [
		("`", "`"),
		("**", "**"),
		("*", "*"),
		("[", ")"),
		("\\(", "\\)"),
		("$", "$"),
	];
	let mut spans = Vec::new();
	let mut rest = text;
	loop {
		// The earliest marker wins; at equal positions longer markers first, so ** is not read as two *.
		let next = marks
			.iter()
			.filter_map(|(open, close)| rest.find(open).map(|p| (p, *open, *close)))
			.min_by_key(|(p, open, _)| (*p, usize::MAX - open.len()));
		let Some((at, open, close)) = next else {
			break;
		};
		let body = &rest[at + open.len()..];
		let end = match open {
			"[" => body.find("](").filter(|e| body[e + 2..].contains(')')),
			_ => body.find(close),
		};
		let valid = match (open, end) {
			(_, None) => false,
			("*", Some(_)) => !body.starts_with(' '),
			("$", Some(e)) => is_math(&body[..e]),
			_ => true,
		};
		if !valid {
			spans.push(Span::styled(rest[..at + open.len()].to_string(), base));
			rest = body;
			continue;
		}
		let end = end.unwrap_or(0);
		spans.push(Span::styled(rest[..at].to_string(), base));
		match open {
			"`" => spans.push(Span::styled(
				body[..end].to_string(),
				Style::new().fg(YELLOW).bg(CODE_BG),
			)),
			"**" => spans.extend(inline(&body[..end], base.fg(Color::White).add_modifier(Modifier::BOLD))),
			"*" => spans.extend(inline(&body[..end], base.fg(LIGHT_BLUE))),
			"[" => {
				let label = &body[..end];
				let url_start = end + 2;
				let url_end = url_start + body[url_start..].find(')').unwrap_or(0);
				spans.push(Span::styled(
					label.to_string(),
					Style::new().fg(BLUE).add_modifier(Modifier::UNDERLINED),
				));
				spans.push(Span::styled(
					format!(" ({})", &body[url_start..url_end]),
					Style::new().fg(DIM),
				));
				rest = &body[url_end + 1..];
				continue;
			}
			_ => spans.push(Span::styled(latex(&body[..end]), Style::new().fg(MATH))),
		}
		rest = &body[end + close.len()..];
	}
	if !rest.is_empty() {
		spans.push(Span::styled(rest.to_string(), base));
	}
	spans.retain(|s| !s.content.is_empty());
	spans
}

/// "$5 and $10" is money, "$x^{-1}$" is math.
fn is_math(body: &str) -> bool {
	!body.is_empty()
		&& !body.starts_with(' ')
		&& !body.ends_with(' ')
		&& (body.contains(['\\', '^', '_', '{', '='])
			|| (body.chars().count() <= 3 && body.chars().any(|c| c.is_alphabetic())))
}

const SYMBOLS: &[(&str, &str)] = &[
	("iint", "∬"),
	("int", "∫"),
	("oint", "∮"),
	("sum", "∑"),
	("prod", "∏"),
	("infty", "∞"),
	("partial", "∂"),
	("nabla", "∇"),
	("pm", "±"),
	("mp", "∓"),
	("times", "×"),
	("cdot", "·"),
	("div", "÷"),
	("leq", "≤"),
	("le", "≤"),
	("geq", "≥"),
	("ge", "≥"),
	("neq", "≠"),
	("ne", "≠"),
	("approx", "≈"),
	("equiv", "≡"),
	("sim", "∼"),
	("rightarrow", "→"),
	("to", "→"),
	("leftarrow", "←"),
	("Rightarrow", "⇒"),
	("Leftarrow", "⇐"),
	("iff", "⇔"),
	("mapsto", "↦"),
	("in", "∈"),
	("notin", "∉"),
	("subseteq", "⊆"),
	("subset", "⊂"),
	("cup", "∪"),
	("cap", "∩"),
	("emptyset", "∅"),
	("forall", "∀"),
	("exists", "∃"),
	("neg", "¬"),
	("land", "∧"),
	("lor", "∨"),
	("ldots", "…"),
	("cdots", "⋯"),
	("dots", "…"),
	("circ", "∘"),
	("degree", "°"),
	("angle", "∠"),
	("perp", "⊥"),
	("parallel", "∥"),
	("propto", "∝"),
	("alpha", "α"),
	("beta", "β"),
	("gamma", "γ"),
	("delta", "δ"),
	("epsilon", "ε"),
	("varepsilon", "ε"),
	("zeta", "ζ"),
	("eta", "η"),
	("theta", "θ"),
	("iota", "ι"),
	("kappa", "κ"),
	("lambda", "λ"),
	("mu", "μ"),
	("nu", "ν"),
	("xi", "ξ"),
	("pi", "π"),
	("rho", "ρ"),
	("sigma", "σ"),
	("tau", "τ"),
	("phi", "φ"),
	("varphi", "φ"),
	("chi", "χ"),
	("psi", "ψ"),
	("omega", "ω"),
	("Gamma", "Γ"),
	("Delta", "Δ"),
	("Theta", "Θ"),
	("Lambda", "Λ"),
	("Xi", "Ξ"),
	("Pi", "Π"),
	("Sigma", "Σ"),
	("Phi", "Φ"),
	("Psi", "Ψ"),
	("Omega", "Ω"),
	("ln", "ln"),
	("log", "log"),
	("exp", "exp"),
	("sin", "sin"),
	("cos", "cos"),
	("tan", "tan"),
	("lim", "lim"),
	("max", "max"),
	("min", "min"),
	("det", "det"),
	("quad", "  "),
	("qquad", "    "),
	("left", ""),
	("right", ""),
	("displaystyle", ""),
	("limits", ""),
	("mid", "∣"),
	("{", "{"),
	("}", "}"),
	("|", "‖"),
	(",", " "),
	(";", " "),
	(":", " "),
	("!", ""),
	(" ", " "),
];

fn script(text: &str, superscript: bool) -> Option<String> {
	let (from, to) = if superscript {
		(
			"0123456789+-=()nixyabcdefghjklmoprstuvwT",
			"⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁼⁽⁾ⁿⁱˣʸᵃᵇᶜᵈᵉᶠᵍʰʲᵏˡᵐᵒᵖʳˢᵗᵘᵛʷᵀ",
		)
	} else {
		("0123456789+-=()aeijknoxmtrsuvhlp", "₀₁₂₃₄₅₆₇₈₉₊₋₌₍₎ₐₑᵢⱼₖₙₒₓₘₜᵣₛᵤᵥₕₗₚ")
	};
	let map: Vec<(char, char)> = from.chars().zip(to.chars()).collect();
	text.chars()
		.map(|c| map.iter().find(|(f, _)| *f == c).map(|(_, t)| *t))
		.collect()
}

/// Reads one argument: a {braced} group or a single character.
fn group(chars: &[char], i: &mut usize) -> String {
	while *i < chars.len() && chars[*i] == ' ' {
		*i += 1;
	}
	if *i >= chars.len() {
		return String::new();
	}
	if chars[*i] == '{' {
		let mut depth = 0;
		let start = *i + 1;
		while *i < chars.len() {
			match chars[*i] {
				'{' => depth += 1,
				'}' => {
					depth -= 1;
					if depth == 0 {
						let inner: String = chars[start..*i].iter().collect();
						*i += 1;
						return latex(&inner);
					}
				}
				_ => {}
			}
			*i += 1;
		}
		chars[start..].iter().collect()
	} else if chars[*i] == '\\' {
		let start = *i;
		*i += 1;
		while *i < chars.len() && chars[*i].is_alphabetic() {
			*i += 1;
		}
		latex(&chars[start..*i].iter().collect::<String>())
	} else {
		*i += 1;
		chars[*i - 1].to_string()
	}
}

fn wrap(text: &str) -> String {
	if text.chars().count() <= 1 || text.chars().all(|c| c.is_alphanumeric()) {
		text.to_string()
	} else {
		format!("({text})")
	}
}

/// LaTeX math to Unicode text: ∫ x⁻¹ dx = ln|x| + C.
pub fn latex(src: &str) -> String {
	let chars: Vec<char> = src.chars().collect();
	let mut out = String::new();
	let mut i = 0;
	while i < chars.len() {
		match chars[i] {
			'\\' => {
				i += 1;
				let start = i;
				while i < chars.len() && chars[i].is_alphabetic() {
					i += 1;
				}
				if i == start && i < chars.len() {
					i += 1;
				}
				let name: String = chars[start..i].iter().collect();
				match name.as_str() {
					"frac" | "dfrac" | "tfrac" => {
						let (a, b) = (group(&chars, &mut i), group(&chars, &mut i));
						out += &format!("{}/{}", wrap(&a), wrap(&b));
					}
					"sqrt" => {
						let a = group(&chars, &mut i);
						out += &format!("√{}", wrap(&a));
					}
					"text" | "mathrm" | "mathbf" | "mathit" | "operatorname" | "textbf" | "mathcal" | "boldsymbol" => {
						out += &group(&chars, &mut i)
					}
					"mathbb" => {
						let a = group(&chars, &mut i);
						out += match a.as_str() {
							"R" => "ℝ",
							"N" => "ℕ",
							"Z" => "ℤ",
							"Q" => "ℚ",
							"C" => "ℂ",
							_ => &a,
						};
					}
					other => match SYMBOLS.iter().find(|(n, _)| *n == other) {
						Some((_, symbol)) => {
							out += symbol;
							if other.chars().all(char::is_alphabetic)
								&& other.len() > 1
								&& ["ln", "log", "exp", "sin", "cos", "tan", "lim", "max", "min", "det"]
									.contains(&other)
							{
								out.push(' ');
							}
						}
						None => out += other,
					},
				}
			}
			c @ ('^' | '_') => {
				i += 1;
				let arg = group(&chars, &mut i);
				match script(&arg, c == '^') {
					Some(s) => out += &s,
					None if arg.chars().count() > 1 => out += &format!("{c}({arg})"),
					None => out += &format!("{c}{arg}"),
				}
			}
			'{' | '}' => i += 1,
			c => {
				out.push(c);
				i += 1;
			}
		}
	}
	out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn keywords(lang: &str) -> &'static [&'static str] {
	match lang {
		"rust" | "rs" => &[
			"fn", "let", "mut", "pub", "struct", "enum", "impl", "trait", "use", "mod", "match", "if", "else", "for",
			"while", "loop", "return", "break", "continue", "in", "as", "where", "self", "Self", "const", "static",
			"async", "await", "move", "ref", "type", "crate", "super", "true", "false", "Some", "None", "Ok", "Err",
		],
		"python" | "py" => &[
			"def", "class", "import", "from", "return", "if", "elif", "else", "for", "while", "try", "except",
			"finally", "with", "as", "lambda", "yield", "in", "not", "and", "or", "is", "None", "True", "False",
			"pass", "break", "continue", "raise", "global", "async", "await", "self",
		],
		"js" | "javascript" | "ts" | "typescript" | "jsx" | "tsx" => &[
			"function",
			"const",
			"let",
			"var",
			"return",
			"if",
			"else",
			"for",
			"while",
			"class",
			"new",
			"import",
			"export",
			"from",
			"async",
			"await",
			"try",
			"catch",
			"throw",
			"null",
			"undefined",
			"true",
			"false",
			"this",
			"typeof",
			"of",
			"in",
		],
		"c" | "cpp" | "c++" | "h" | "hpp" | "go" | "java" => &[
			"int",
			"char",
			"void",
			"float",
			"double",
			"long",
			"unsigned",
			"const",
			"static",
			"struct",
			"class",
			"return",
			"if",
			"else",
			"for",
			"while",
			"switch",
			"case",
			"break",
			"continue",
			"include",
			"define",
			"namespace",
			"using",
			"auto",
			"template",
			"typename",
			"public",
			"private",
			"true",
			"false",
			"nullptr",
			"func",
			"package",
			"import",
			"var",
		],
		"lua" => &[
			"local", "function", "end", "if", "then", "else", "elseif", "for", "in", "do", "while", "return", "nil",
			"true", "false", "and", "or", "not",
		],
		_ => &[
			"if", "then", "else", "elif", "fi", "for", "in", "do", "done", "while", "until", "case", "esac",
			"function", "return", "local", "export", "sudo",
		],
	}
}

/// Line-at-a-time highlighting: comments, strings, numbers, keywords, and for shell the command and its flags.
fn highlight(line: &str, lang: &str) -> Vec<Span<'static>> {
	let bg = |fg: Color| Style::new().fg(fg).bg(CODE_BG);
	let shell = matches!(lang, "" | "bash" | "sh" | "shell" | "zsh" | "console" | "text");
	let comment = match lang {
		"rust" | "rs" | "js" | "javascript" | "ts" | "typescript" | "c" | "cpp" | "c++" | "go" | "java" | "jsx"
		| "tsx" => "//",
		"lua" | "sql" => "--",
		_ => "#",
	};
	let keywords = keywords(lang);
	let chars: Vec<char> = line.chars().collect();
	let mut spans = Vec::new();
	let mut i = 0;
	let mut command_next = shell;
	while i < chars.len() {
		let rest: String = chars[i..].iter().collect();
		let c = chars[i];
		if rest.starts_with(comment) && (comment != "#" || i == 0 || chars[i - 1] == ' ') {
			spans.push(Span::styled(rest, bg(GREEN)));
			break;
		}
		if c == '"' || c == '\'' {
			let end = chars[i + 1..]
				.iter()
				.position(|&d| d == c)
				.map_or(chars.len(), |p| i + p + 2);
			spans.push(Span::styled(chars[i..end].iter().collect::<String>(), bg(ORANGE)));
			i = end;
			continue;
		}
		if c.is_alphanumeric() || c == '_' || (shell && (c == '-' || c == '$' || c == '.' || c == '/' || c == '~')) {
			let end = chars[i..]
				.iter()
				.position(|&d| !(d.is_alphanumeric() || d == '_' || (shell && "-.$/~=:".contains(d))))
				.map_or(chars.len(), |p| i + p);
			let word: String = chars[i..end].iter().collect();
			let style = if keywords.contains(&word.as_str()) {
				bg(PURPLE)
			} else if word.chars().next().is_some_and(|f| f.is_ascii_digit()) {
				bg(NUMBER)
			} else if shell && (word.starts_with('$') || word.starts_with('-')) {
				bg(LIGHT_BLUE)
			} else if (shell && command_next) || (!shell && chars.get(end) == Some(&'(')) {
				bg(YELLOW)
			} else if !shell && word.chars().next().is_some_and(|f| f.is_uppercase()) {
				bg(TEAL)
			} else {
				bg(TEXT)
			};
			if shell && !keywords.contains(&word.as_str()) {
				command_next = false;
			}
			spans.push(Span::styled(word, style));
			i = end;
			continue;
		}
		if shell && "|;&".contains(c) {
			command_next = true;
		}
		spans.push(Span::styled(c.to_string(), bg(GRAY)));
		i += 1;
	}
	if spans.is_empty() {
		spans.push(Span::styled(" ", bg(TEXT)));
	}
	spans
}

#[cfg(test)]
mod tests {
	use super::*;

	fn plain(line: &Line) -> String {
		line.spans.iter().map(|s| s.content.as_ref()).collect()
	}

	#[test]
	fn code_inside_bold_loses_its_backticks() {
		let text = |s: &str| {
			inline(s, Style::new())
				.iter()
				.map(|s| s.content.to_string())
				.collect::<Vec<_>>()
		};
		assert_eq!(
			text("**`set -e`** exits, *see `man`*"),
			["set -e", " exits, ", "see ", "man"]
		);
	}

	#[test]
	fn renders_blocks_and_inline() {
		let lines = render(
			"# Title\n- use `ls -la` **now**\n2. second\nplain `unclosed\n*   spaced bullet\n*(Note: x)* and 2 * 3 * 4",
			100,
		);
		let text: Vec<String> = lines.iter().map(plain).collect();
		assert_eq!(
			text,
			[
				"█ Title",
				"• use ls -la now",
				"2. second",
				"plain `unclosed",
				"• spaced bullet",
				"(Note: x) and 2 * 3 * 4"
			]
		);
	}

	#[test]
	fn latex_becomes_unicode() {
		assert_eq!(latex("\\int x^{-1} \\, dx = \\ln|x| + C"), "∫ x⁻¹ dx = ln |x| + C");
		assert_eq!(latex("\\frac{a}{b} + \\sqrt{2}"), "a/b + √2");
		assert_eq!(latex("x^2 + y_1 \\le \\pi"), "x² + y₁ ≤ π");
		assert_eq!(latex("e^{i\\pi}"), "e^(iπ)");
		let lines = render("The integral of $x^{-1}$ is $\\ln|x| + C$, costs $5 and $10.", 100);
		assert_eq!(plain(&lines[0]), "The integral of x⁻¹ is ln |x| + C, costs $5 and $10.");
	}

	#[test]
	fn wide_tables_wrap_to_fit() {
		let lines = render(
			"| name | description |\n|---|---|\n| tf2 | a long description that cannot possibly fit in a narrow popup window at all |",
			40,
		);
		assert!(
			lines.iter().all(|l| UnicodeWidthStr::width(plain(l).as_str()) <= 40),
			"{:?}",
			lines.iter().map(plain).collect::<Vec<_>>()
		);
		assert!(lines.len() > 5);
		assert_eq!(wrap_cell("abcdefgh ij", 4), ["abcd", "efgh", "ij"]);
		assert_eq!(wrap_cell("a界bc", 4), ["a界b", "c"]);
		assert_eq!(wrap_cell("a👨‍👩‍👧‍👦bc", 4), ["a👨‍👩‍👧‍👦b", "c"]);
		let unicode = render("| name | note |\n|---|---|\n| 寿司 | 👨‍👩‍👧‍👦 lunch |", 24);
		assert!(
			unicode
				.iter()
				.all(|line| UnicodeWidthStr::width(plain(line).as_str()) <= 24)
		);
	}

	#[test]
	fn tables_are_boxed() {
		let lines = render("| a | bb |\n|---|---|\n| 1 | 2 |", 100);
		let text: Vec<String> = lines.iter().map(plain).collect();
		assert_eq!(text[0], "  ┌───┬────┐");
		assert_eq!(text[1], "  │ a │ bb │");
		assert_eq!(text[2], "  ├───┼────┤");
		assert_eq!(text[3], "  │ 1 │ 2  │");
	}

	#[test]
	fn shell_code_is_coloured() {
		let spans = highlight("ls -la ~/x | grep foo  # list", "bash");
		assert_eq!(spans[0].style.fg, Some(YELLOW));
		assert_eq!(spans[2].style.fg, Some(LIGHT_BLUE));
		assert_eq!(spans.last().unwrap().style.fg, Some(GREEN));
	}
}
