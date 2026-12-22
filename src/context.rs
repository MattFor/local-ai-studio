//! What the user is looking at: the screenshot taken when the popup opened, image files, their selection and
//! web pages. Every helper runs detached from the TUI's terminal so nothing it prints can garble the screen.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use local_ai_studio::http;

/// A tool result: text for the model, optional images (base64 PNG), and a short label for the chat log.
pub struct Output {
	pub text: String,
	pub images: Vec<String>,
	pub label: String,
}

impl Output {
	pub fn text(label: impl Into<String>, text: impl Into<String>) -> Self {
		Output {
			text: text.into(),
			images: Vec::new(),
			label: label.into(),
		}
	}
}

fn run(program: &str, args: &[&str]) -> Option<Vec<u8>> {
	let out = Command::new(program)
		.args(args)
		.stdin(Stdio::null())
		.stderr(Stdio::null())
		.output()
		.ok()?;
	out.status.success().then_some(out.stdout)
}

fn run_text(program: &str, args: &[&str]) -> Option<String> {
	run(program, args)
		.map(|b| String::from_utf8_lossy(&b).trim().to_string())
		.filter(|s| !s.is_empty())
}

pub fn base64(bytes: &[u8]) -> String {
	const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
	let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
	for chunk in bytes.chunks(3) {
		let n =
			(chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
		for i in 0..4 {
			if i <= chunk.len() {
				out.push(TABLE[(n >> (18 - 6 * i) & 63) as usize] as char);
			} else {
				out.push('=');
			}
		}
	}
	out
}

/// Downscaled PNG of a file or X window, so an image costs ~1-2k tokens instead of ~4k.
pub fn png(source: &[&str], max: u32) -> Option<String> {
	let size = format!("{max}x{max}>");
	let mut args = source.to_vec();
	args.extend(["-resize", &size, "png:-"]);
	let program = if source.first() == Some(&"-window") {
		"import"
	} else {
		"magick"
	};
	run(program, &args).filter(|b| !b.is_empty()).map(|b| base64(&b))
}

/// Where the toggle drops the screenshot it takes just before the popup appears (RAM-backed when possible).
pub fn runtime_dir() -> PathBuf {
	std::env::var_os("XDG_RUNTIME_DIR")
		.map(PathBuf::from)
		.filter(|p| p.is_dir())
		.unwrap_or_else(crate::state_dir)
}

/// The window the user was in, as it looked the moment they pressed Super+R; the popup never has to move.
pub fn view_screen() -> Output {
	let shot = runtime_dir().join("local-ai-studio-screen.ppm");
	let reader = {
		let shot = shot.clone();
		std::thread::spawn(move || if shot.exists() { ocr(&shot) } else { None })
	};
	let about = std::fs::read_to_string(runtime_dir().join("local-ai-studio-screen.txt")).unwrap_or_default();
	let age = std::fs::metadata(&shot)
		.and_then(|m| m.modified())
		.ok()
		.and_then(|t| t.elapsed().ok());
	let (image, when) = match png(&[&shot.to_string_lossy()], 1920) {
		Some(image) => {
			let secs = age.map_or(0, |a| a.as_secs());
			(
				Some(image),
				format!("taken {secs} s ago, when the user opened this popup"),
			)
		}
		// Started some other way: capture the target window directly; parts under the popup may show the popup.
		None => match crate::desktop::target() {
			Some(id) => (png(&["-window", &id.to_string()], 1920), "taken just now".into()),
			None => (
				png(&["-window", "root"], 1920),
				"of the whole screen, taken just now".into(),
			),
		},
	};
	let Some(image) = image else {
		return Output::text("could not capture the screen", "Taking the screenshot failed.");
	};
	let title = about.lines().next().unwrap_or("").to_string();
	let class = about.lines().nth(1).unwrap_or("").to_string();
	let what = match (title.is_empty(), class.is_empty()) {
		(false, false) => format!("the {class} window titled \"{title}\""),
		(false, true) => format!("the window titled \"{title}\""),
		_ => "the user's window".into(),
	};
	Output {
		text: format!(
			"Screenshot of {what}, {when}. The title often names the page, video or file. For terminals, read_terminal gives the exact text.{}",
			ocr_note(reader.join().ok().flatten())
		),
		images: vec![image],
		label: format!("looked at {}", if title.is_empty() { "the screen" } else { &title }),
	}
}

/// Text Tesseract finds in an image (Void names the binary tesseract-ocr), so exact words never depend on how well the
/// model reads a downscaled picture. None when it is not installed or finds nothing worth reading.
pub fn ocr(path: &std::path::Path) -> Option<String> {
	let file = path.to_string_lossy();
	let text = ["tesseract-ocr", "tesseract"]
		.iter()
		.find_map(|program| run_text(program, &[&file, "-", "--psm", "3"]))?;
	let text = text
		.lines()
		.map(str::trim_end)
		.filter(|l| !l.trim().is_empty())
		.collect::<Vec<_>>()
		.join("\n");
	(text.chars().filter(|c| c.is_alphanumeric()).count() >= 6).then(|| text.chars().take(6000).collect())
}

fn ocr_note(words: Option<String>) -> String {
	words.map_or(String::new(), |w| {
		format!("\nText in it, read by OCR (exact words; layout and unusual characters may be off):\n{w}")
	})
}

pub fn view_image(path: &str) -> Output {
	let file = crate::exec::expand(path);
	let (image, words) = std::thread::scope(|scope| {
		let words = scope.spawn(|| ocr(&file));
		(png(&[&file.to_string_lossy()], 1600), words.join().ok().flatten())
	});
	match image {
		Some(image) => Output {
			text: format!("{}, attached.{}", file.display(), ocr_note(words)),
			images: vec![image],
			label: format!("looked at {path}"),
		},
		None => Output::text(
			format!("could not open {path}"),
			format!("{} is not a readable image.", file.display()),
		),
	}
}

pub fn read_selection() -> Output {
	let cap = |s: String| s.chars().take(6000).collect::<String>();
	let selected = run_text("xclip", &["-o", "-selection", "primary"]).map(cap);
	let copied = run_text("xclip", &["-o", "-selection", "clipboard"]).map(cap);
	let text = match (selected, copied) {
		(None, None) => "Nothing is selected or copied.".into(),
		(Some(s), None) => format!("Selected text:\n{s}"),
		(None, Some(c)) => format!("Copied text (clipboard):\n{c}"),
		(Some(s), Some(c)) if s == c => format!("Selected text:\n{s}"),
		(Some(s), Some(c)) => format!("Selected text:\n{s}\n\nCopied text (clipboard):\n{c}"),
	};
	Output::text("read the selection", text)
}

pub fn copy(text: &str) -> bool {
	let child = Command::new("xclip")
		.args(["-selection", "clipboard"])
		.stdin(Stdio::piped())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.spawn();
	let Ok(mut child) = child else {
		return false;
	};
	let wrote = child
		.stdin
		.take()
		.is_some_and(|mut stdin| stdin.write_all(text.as_bytes()).is_ok());
	child.wait().is_ok_and(|s| s.success()) && wrote
}

/// Opens a URL in the browser, fully detached: a browser's own warnings must never reach the TUI.
pub fn open_url(url: &str) {
	let _ = Command::new("setsid")
		.args(["-f", "xdg-open", url])
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.status();
}

pub fn notify(title: &str, body: &str) {
	let body: String = body.chars().take(240).collect();
	let _ = Command::new("notify-send")
		.args(["-a", "Local AI Studio", "-i", "utilities-terminal", title, &body])
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.spawn();
}

pub fn fetch_page(url: &str) -> Output {
	let host = url.split('/').nth(2).unwrap_or(url).to_string();
	if !url.starts_with("http://") && !url.starts_with("https://") {
		return Output::text(format!("refused {url}"), "Only http and https URLs can be read.");
	}
	// shortcut: a host name outside ASCII still fails, add an IDNA library if one is ever needed.
	let mut encoded = String::new();
	for c in url.trim().chars() {
		if c.is_ascii_graphic() {
			encoded.push(c);
		} else {
			let bytes = c.to_string().into_bytes();
			encoded.extend(bytes.iter().map(|b| format!("%{b:02X}")));
		}
	}
	let Ok(page) = http::success(http::browser(Duration::from_secs(15)).get(&encoded).call()) else {
		return Output::text(format!("could not open {host}"), "The page could not be fetched.");
	};
	// Without a type a page is plain text, as the old HTTP library assumed.
	let html = page.mime_type().is_some_and(|t| t.contains("html"));
	let mut body = Vec::new();
	let _ = page.into_reader().take(3 << 20).read_to_end(&mut body);
	let raw = String::from_utf8_lossy(&body);
	let text = if html { html_to_text(&raw) } else { raw.into_owned() };
	Output::text(format!("read {host}"), text.chars().take(12000).collect::<String>())
}

fn is_japanese(c: char) -> bool {
	matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xFF66..=0xFF9F)
}

/// Word meanings: Japanese through Jisho (readings, JLPT level, commonness; English words find their Japanese),
/// English through dictionaryapi.dev.
pub fn dictionary(word: &str, language: &str) -> Output {
	let word = word.trim();
	let japanese = match language {
		"japanese" => true,
		"english" => false,
		_ => word.chars().any(is_japanese),
	};
	let agent = http::within(Duration::from_secs(10));
	let (request, site) = if japanese {
		(
			agent
				.get("https://jisho.org/api/v1/search/words")
				.query("keyword", word),
			"Jisho",
		)
	} else if !word.is_empty() && word.chars().all(|c| c.is_ascii_alphabetic() || " -'".contains(c)) {
		let url = format!(
			"https://api.dictionaryapi.dev/api/v2/entries/en/{}",
			word.replace(' ', "%20")
		);
		(agent.get(&url), "the dictionary")
	} else {
		return Output::text(
			format!("could not look up {word}"),
			"English lookups take one plain word; for Japanese set language to japanese.",
		);
	};
	let text = match http::json(request.call()) {
		Ok(value) if japanese => jisho_text(&value),
		Ok(value) => english_text(&value),
		Err(e) if e.status == 404 => format!("{site} has no entry for {word}."),
		Err(e) if e.status > 0 => format!("{site} refused the lookup (HTTP {}).", e.status),
		Err(e) => format!("{site} could not be reached: {}", e.text),
	};
	Output::text(format!("looked up {word}"), text)
}

fn jisho_text(value: &serde_json::Value) -> String {
	let entries: Vec<String> = value["data"]
		.as_array()
		.into_iter()
		.flatten()
		.take(5)
		.map(|entry| {
			let forms = entry["japanese"].as_array().cloned().unwrap_or_default();
			let first = forms.first().cloned().unwrap_or_default();
			let reading = first["reading"].as_str().unwrap_or("");
			let mut head = match first["word"].as_str() {
				Some(word) if !reading.is_empty() => format!("{word} ({reading})"),
				Some(word) => word.to_string(),
				None => reading.to_string(),
			};
			if entry["is_common"].as_bool() == Some(true) {
				head += " · common";
			}
			if let Some(level) = entry["jlpt"][0].as_str() {
				head += &format!(" · {}", level.replace("jlpt-n", "JLPT N"));
			}
			let others: Vec<&str> = forms.iter().skip(1).filter_map(|f| f["word"].as_str()).collect();
			if !others.is_empty() {
				head += &format!(" · also {}", others.join(", "));
			}
			let senses = entry["senses"]
				.as_array()
				.into_iter()
				.flatten()
				.take(3)
				.enumerate()
				.map(|(i, sense)| {
					let list = |key: &str| -> Vec<String> {
						sense[key]
							.as_array()
							.into_iter()
							.flatten()
							.filter_map(|v| v.as_str())
							.map(String::from)
							.collect()
					};
					let kinds = list("parts_of_speech");
					let kinds = if kinds.is_empty() {
						String::new()
					} else {
						format!(" [{}]", kinds.join(", "))
					};
					format!("  {}. {}{kinds}", i + 1, list("english_definitions").join("; "))
				});
			std::iter::once(head).chain(senses).collect::<Vec<_>>().join("\n")
		})
		.collect();
	if entries.is_empty() {
		"Jisho found nothing.".into()
	} else {
		entries.join("\n\n")
	}
}

fn english_text(value: &serde_json::Value) -> String {
	let Some(entry) = value.get(0) else {
		return "The dictionary found nothing.".into();
	};
	let mut out = format!(
		"{} {}",
		entry["word"].as_str().unwrap_or(""),
		entry["phonetic"].as_str().unwrap_or("")
	)
	.trim_end()
	.to_string();
	for meaning in entry["meanings"].as_array().into_iter().flatten().take(4) {
		out += &format!("\n{}:", meaning["partOfSpeech"].as_str().unwrap_or(""));
		for (i, definition) in meaning["definitions"]
			.as_array()
			.into_iter()
			.flatten()
			.take(3)
			.enumerate()
		{
			out += &format!("\n  {}. {}", i + 1, definition["definition"].as_str().unwrap_or(""));
			if let Some(example) = definition["example"].as_str() {
				out += &format!(" (\"{example}\")");
			}
		}
		let synonyms: Vec<&str> = meaning["synonyms"]
			.as_array()
			.into_iter()
			.flatten()
			.filter_map(|s| s.as_str())
			.take(6)
			.collect();
		if !synonyms.is_empty() {
			out += &format!("\n  synonyms: {}", synonyms.join(", "));
		}
	}
	out
}

/// Crude but dependable: drop script/style/nav blocks and tags, decode the common entities, squeeze whitespace.
fn html_to_text(html: &str) -> String {
	let mut text = String::with_capacity(html.len() / 3);
	let lower = html.to_ascii_lowercase();
	let mut i = 0;
	while i < html.len() {
		if html.as_bytes()[i] == b'<' {
			let skip = ["script", "style", "noscript", "svg", "nav", "footer", "header"]
				.iter()
				.find(|t| lower[i + 1..].starts_with(*t))
				.and_then(|t| lower[i..].find(&format!("</{t}")).map(|end| i + end));
			let from = skip.unwrap_or(i);
			i = lower[from..].find('>').map_or(html.len(), |end| from + end + 1);
			text.push(' ');
		} else {
			let next = html[i..].find('<').map_or(html.len(), |n| i + n);
			text.push_str(&html[i..next]);
			i = next;
		}
	}
	let decoded = text
		.replace("&nbsp;", " ")
		.replace("&amp;", "&")
		.replace("&lt;", "<")
		.replace("&gt;", ">")
		.replace("&quot;", "\"")
		.replace("&#39;", "'");
	decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn base64_matches_reference() {
		assert_eq!(base64(b""), "");
		assert_eq!(base64(b"f"), "Zg==");
		assert_eq!(base64(b"fo"), "Zm8=");
		assert_eq!(base64(b"foo"), "Zm9v");
		assert_eq!(base64(b"foobar"), "Zm9vYmFy");
	}

	#[test]
	fn dictionary_entries_read_well() {
		let jisho = serde_json::json!({ "data": [{
			"is_common": true, "jlpt": ["jlpt-n5"],
			"japanese": [{ "word": "食べる", "reading": "たべる" }, { "word": "喰べる", "reading": "たべる" }],
			"senses": [{ "english_definitions": ["to eat"], "parts_of_speech": ["Ichidan verb"] }]
		}, { "japanese": [{ "reading": "たべもの" }], "senses": [] }] });
		assert_eq!(
			jisho_text(&jisho),
			"食べる (たべる) · common · JLPT N5 · also 喰べる\n  1. to eat [Ichidan verb]\n\nたべもの"
		);
		let english = serde_json::json!([{ "word": "serendipity", "phonetic": "/x/", "meanings": [{
			"partOfSpeech": "noun", "synonyms": ["luck"],
			"definitions": [{ "definition": "A happy accident.", "example": "pure serendipity" }]
		}] }]);
		assert_eq!(
			english_text(&english),
			"serendipity /x/\nnoun:\n  1. A happy accident. (\"pure serendipity\")\n  synonyms: luck"
		);
		assert!(is_japanese('た') && is_japanese('食') && !is_japanese('a'));
	}

	#[test]
	fn html_is_reduced_to_text() {
		let html = "<html><head><style>p{}</style><script>var a='<p>';</script></head><body><nav>menu</nav><p>Hello &amp; <b>welcome</b></p></body></html>";
		assert_eq!(html_to_text(html), "Hello & welcome");
	}
}
