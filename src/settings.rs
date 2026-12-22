//! User settings (mode, model choice, thinking), editable instructions, and long-term memory across conversations.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub enum Mode {
	/// Anything that changes something waits for the user's yes.
	Manual,
	/// Everything runs; only risky actions (deleting, sudo, killing, closing) ask.
	Auto,
	/// All actions run without confirmation; sudo still asks for the operating-system password.
	FreeForAll,
	/// Commands and code run in a bubblewrap jail with the real files read-only; nothing outside it can change.
	Sandbox,
}

impl Mode {
	pub fn next(self) -> Mode {
		match self {
			Mode::Manual => Mode::Auto,
			Mode::Auto => Mode::FreeForAll,
			Mode::FreeForAll => Mode::Sandbox,
			Mode::Sandbox => Mode::Manual,
		}
	}

	pub fn name(self) -> &'static str {
		match self {
			Mode::Manual => "manual",
			Mode::Auto => "auto",
			Mode::FreeForAll => "free for all",
			Mode::Sandbox => "sandbox",
		}
	}
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Settings {
	pub mode: Mode,
	/// "auto" routes each request; anything else is a fixed Ollama model.
	pub model: String,
	pub think: bool,
	pub hide_on_blur: bool,
}

impl Default for Settings {
	fn default() -> Self {
		Settings {
			mode: Mode::Auto,
			model: "auto".into(),
			think: true,
			hide_on_blur: true,
		}
	}
}

pub fn dir() -> PathBuf {
	local_ai_studio::stats::data_dir()
}

pub fn history_dir() -> PathBuf {
	dir().join("history")
}

fn path() -> PathBuf {
	dir().join("settings.json")
}

pub fn load() -> Settings {
	std::fs::read_to_string(path())
		.ok()
		.and_then(|t| serde_json::from_str(&t).ok())
		.unwrap_or_default()
}

pub fn save(settings: &Settings) {
	let _ = std::fs::create_dir_all(dir());
	let _ = std::fs::write(path(), serde_json::to_string_pretty(settings).unwrap_or_default());
}

pub fn instructions_path() -> PathBuf {
	dir().join("instructions.md")
}

const DEFAULT_INSTRUCTIONS: &str = "\
# Instructions for Local AI Studio
# Added to the system prompt. Edit freely (Ctrl+P opens it).

- Be direct and brief. Lead with the answer or the result.
- Keep going until the task is actually done: use your tools, check the result, and try another way when something fails.
- Never tell me to run a command or open a file you can run or open yourself. Do it, then report what you found.
- Think tersely: a few short notes, no restating the question, no drafting the answer in your head.
- Write math with Unicode (∫ x⁻¹ dx = ln|x| + C), not LaTeX.
";

/// The user's instructions; creates the file with sensible defaults the first time.
pub fn instructions() -> String {
	let path = instructions_path();
	if !path.exists() {
		let _ = std::fs::create_dir_all(dir());
		let _ = std::fs::write(&path, DEFAULT_INSTRUCTIONS);
	}
	std::fs::read_to_string(path)
		.unwrap_or_default()
		.lines()
		.filter(|l| !l.starts_with('#'))
		.collect::<Vec<_>>()
		.join("\n")
		.trim()
		.to_string()
}

pub fn memory_path() -> PathBuf {
	dir().join("memory.md")
}

const MEMORY_HEADER: &str = "\
# What Local AI Studio remembers between conversations. One fact per line; edit or delete freely.
";
const MEMORY_LIMIT: usize = 6_000;
const MEMORY_FACT_LIMIT: usize = 100;
const MEMORY_ENTRY_LIMIT: usize = 500;

fn facts(path: &Path) -> Vec<String> {
	std::fs::read_to_string(path)
		.unwrap_or_default()
		.lines()
		.filter_map(|l| l.strip_prefix("- "))
		.map(String::from)
		.collect()
}

fn write_facts(path: &Path, facts: &[String]) -> std::io::Result<()> {
	if let Some(parent) = path.parent() {
		std::fs::create_dir_all(parent)?;
	}
	let body: String = facts.iter().map(|f| format!("- {f}\n")).collect();
	std::fs::write(path, format!("{MEMORY_HEADER}{body}"))
}

fn compact_facts(facts: Vec<String>) -> (Vec<String>, usize) {
	let mut kept = facts
		.into_iter()
		.map(|fact| fact.chars().take(MEMORY_ENTRY_LIMIT).collect::<String>())
		.collect::<Vec<_>>();
	let mut pruned = 0;
	while kept.len() > MEMORY_FACT_LIMIT || kept.iter().map(|f| f.len() + 3).sum::<usize>() > MEMORY_LIMIT {
		if kept.is_empty() {
			break;
		}
		kept.remove(0);
		pruned += 1;
	}
	(kept, pruned)
}

/// Remembered facts, newest last; only the newest fit into the prompt so an old pile never crowds it out.
pub fn memory() -> Vec<String> {
	let path = memory_path();
	let original = facts(&path);
	let (all, _) = compact_facts(original.clone());
	if all != original {
		let _ = write_facts(&path, &all);
	}
	all
}

/// Adds a durable fact and returns how many oldest facts had to be pruned to keep memory bounded.
pub fn remember_managed(fact: &str) -> std::io::Result<(bool, usize)> {
	remember_managed_in(&memory_path(), fact)
}

/// Removes every fact containing `text` (any case) and returns them.
pub fn forget(text: &str) -> std::io::Result<Vec<String>> {
	forget_in(&memory_path(), text)
}

fn remember_managed_in(path: &Path, fact: &str) -> std::io::Result<(bool, usize)> {
	let fact = fact.split_whitespace().collect::<Vec<_>>().join(" ");
	let fact: String = fact.chars().take(MEMORY_ENTRY_LIMIT).collect();
	let mut all = facts(path);
	let key = memory_key(&fact);
	if fact.is_empty() || all.iter().any(|f| memory_key(f) == key) {
		return Ok((false, 0));
	}
	all.push(format!("{} {fact}", jiff::ZonedDateTime::now().strftime("%Y-%m-%d")));
	let (all, pruned) = compact_facts(all);
	write_facts(path, &all)?;
	Ok((true, pruned))
}

fn memory_key(fact: &str) -> String {
	let fact = fact.trim();
	let fact = if fact.len() > 11
		&& fact.as_bytes().get(4) == Some(&b'-')
		&& fact.as_bytes().get(7) == Some(&b'-')
		&& fact[..10]
			.bytes()
			.enumerate()
			.all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
	{
		fact[11..].trim_start()
	} else {
		fact
	};
	fact.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn forget_in(path: &Path, text: &str) -> std::io::Result<Vec<String>> {
	let lower = text.trim().to_lowercase();
	if lower.is_empty() {
		return Ok(Vec::new());
	}
	let (gone, kept): (Vec<String>, Vec<String>) =
		facts(path).into_iter().partition(|f| f.to_lowercase().contains(&lower));
	if !gone.is_empty() {
		write_facts(path, &kept)?;
	}
	Ok(gone)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn remember_and_forget() {
		let path = std::env::temp_dir().join(format!("las-memory-test-{}.md", std::process::id()));
		let _ = std::fs::remove_file(&path);
		assert!(remember_managed_in(&path, "Prefers metric units").unwrap().0);
		assert!(
			!remember_managed_in(&path, "prefers metric units").unwrap().0,
			"duplicates are skipped"
		);
		assert!(remember_managed_in(&path, "Prefers short answers").unwrap().0);
		let text = std::fs::read_to_string(&path).unwrap();
		assert!(text.starts_with("# What Local AI Studio remembers"));
		assert_eq!(facts(&path).len(), 2);
		assert_eq!(forget_in(&path, "metric").unwrap().len(), 1);
		assert_eq!(facts(&path).len(), 1);
		assert!(forget_in(&path, "").unwrap().is_empty());
		let _ = std::fs::remove_file(&path);
	}
}
