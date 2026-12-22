//! Usage records, one JSONL file per machine so synced directories never see concurrent writes to the same file.
//! Only timings, sizes and counts are stored, never prompts or replies.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};
use serde::{Deserialize, Serialize};

use crate::config;

/// A unix time on this machine's clock.
pub fn local(ts: i64) -> Option<ZonedDateTime> {
	Some(Timestamp::from_second(ts).ok()?.to_zoned_datetime(TimeZone::system()))
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Record {
	/// "chat" for a reply, "stopped" for one stopped or failed, "agent" for a finished agent, "apply" when its moves
	/// were applied.
	pub kind: String,
	pub ts: i64,
	pub host: String,
	pub model: String,
	pub via: String,
	pub think: bool,
	pub first_token_ms: u64,
	pub think_ms: u64,
	pub total_ms: u64,
	pub prompt_tokens: u64,
	pub output_tokens: u64,
	pub tok_s: f64,
	pub reply_bytes: u64,
	pub thinking_bytes: u64,
	pub routed: bool,
	pub deep: bool,
	pub capped: bool,
	pub commands: u64,
	pub code_runs: u64,
	pub files_read: u64,
	pub files_written: u64,
	pub images: u64,
	pub terminals: u64,
	pub window_actions: u64,
	pub gui_actions: u64,
	pub launches: u64,
	pub tracker: u64,
	pub searches: u64,
	pub pages: u64,
	pub screens: u64,
	pub selections: u64,
	pub agents: u64,
	pub steps: u64,
	pub files_moved: u64,
}

impl Record {
	pub fn is_chat(&self) -> bool {
		self.kind.is_empty() || self.kind == "chat"
	}
}

/// Directory holding settings, instructions, memory, chat archives and stats.
pub fn data_dir() -> PathBuf {
	config::load().data_dir()
}

pub fn dir() -> PathBuf {
	config::load().stats_dir()
}

pub fn append(record: &Record) -> std::io::Result<()> {
	append_to(&dir(), record)
}

pub fn append_to(dir: &Path, record: &Record) -> std::io::Result<()> {
	std::fs::create_dir_all(dir)?;
	let mut file = OpenOptions::new()
		.create(true)
		.append(true)
		.open(dir.join(format!("{}.jsonl", record.host)))?;
	writeln!(file, "{}", serde_json::to_string(record)?)
}

pub fn load() -> Vec<Record> {
	load_from(&dir())
}

pub fn load_from(dir: &Path) -> Vec<Record> {
	let Ok(entries) = std::fs::read_dir(dir) else {
		return Vec::new();
	};
	let mut records: Vec<Record> = entries
		.flatten()
		.filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
		.filter_map(|e| std::fs::read_to_string(e.path()).ok())
		.flat_map(|text| {
			text.lines()
				.filter_map(|l| serde_json::from_str(l).ok())
				.collect::<Vec<Record>>()
		})
		.collect();
	records.sort_by_key(|r| r.ts);
	records
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn append_and_load_round_trip() {
		let root = std::env::temp_dir().join(format!("las-stats-test-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&root);
		let first = Record {
			kind: "chat".into(),
			ts: 200,
			host: "box-a".into(),
			model: "qwen2.5:7b".into(),
			output_tokens: 42,
			..Default::default()
		};
		let second = Record {
			kind: "chat".into(),
			ts: 100,
			host: "box-b".into(),
			model: "qwen2.5:32b".into(),
			deep: true,
			..Default::default()
		};
		append_to(&root, &first).unwrap();
		append_to(&root, &second).unwrap();
		let loaded = load_from(&root);
		assert_eq!(loaded.len(), 2);
		assert_eq!(loaded[0].host, "box-b");
		assert_eq!(loaded[1].host, "box-a");
		assert!(loaded[0].deep);
		let _ = std::fs::remove_dir_all(&root);
	}
}
