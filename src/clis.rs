//! Every AI app the hub knows: how to start it, where it logs what it did, and where its plan limits come from.
//! The menu, `ai NAME`, the stats and the plan screen all read this one table, so an installed CLI shows up
//! everywhere by itself. A CLI without log readers still gets its menu entry and `ai NAME`.

use std::path::{Path, PathBuf};

use crate::agentstats::{self, Row};
use crate::usage;

/// Where an app keeps a record of its use, relative to its folder, or to the home when the path starts with `~/`.
pub enum Log {
	/// Every file under this folder that the test accepts; each is cached until it changes.
	Files(&'static str, fn(&Path) -> bool, fn(&Path) -> Vec<Row>),
	/// One file read whole every time: a prompt history or a database.
	Whole(&'static str, fn(&Path) -> Vec<Row>),
}

/// Reads an app's plan limits.
pub type PlanReader = fn() -> usage::Answer;

pub struct Cli {
	/// Its name on every screen and in the saved stats.
	pub name: &'static str,
	/// `ai ID` starts it; empty for apps that are not started from a terminal.
	pub id: &'static str,
	pub aliases: &'static [&'static str],
	/// Programs that start it, the first one found wins.
	pub bins: &'static [&'static str],
	pub about: &'static str,
	/// Its folder under the home, and the variable that moves it on this machine; empty while it has no log readers.
	pub home: &'static str,
	pub home_var: &'static str,
	pub logs: &'static [Log],
	/// Its plan limits and where they are read from.
	pub plan: Option<(PlanReader, &'static str)>,
}

fn jsonl(path: &Path) -> bool {
	path.extension().is_some_and(|e| e == "jsonl")
}

fn named(path: &Path, name: &str) -> bool {
	path.file_name().is_some_and(|n| n == name)
}

fn cursor_chat(path: &Path) -> bool {
	jsonl(path) && path.components().any(|c| c.as_os_str() == "agent-transcripts")
}

pub const ALL: &[Cli] = &[
	Cli {
		name: "Claude Code",
		id: "claude",
		aliases: &[],
		bins: &["claude"],
		about: "Anthropic's coding agent.",
		home: ".claude",
		home_var: "CLAUDE_CONFIG_DIR",
		logs: &[
			Log::Files("projects", jsonl, agentstats::claude_log),
			Log::Whole("history.jsonl", agentstats::claude_history),
		],
		plan: Some((
			usage::claude,
			"api.anthropic.com/api/oauth/usage with Claude Code's login",
		)),
	},
	Cli {
		name: "Codex",
		id: "codex",
		aliases: &[],
		bins: &["codex"],
		about: "OpenAI's coding agent.",
		home: ".codex",
		home_var: "CODEX_HOME",
		logs: &[
			Log::Files("sessions", jsonl, agentstats::codex_log),
			Log::Whole("history.jsonl", agentstats::codex_history),
		],
		plan: Some((usage::codex, "chatgpt.com/backend-api/wham/usage with Codex's login")),
	},
	Cli {
		name: "Copilot",
		id: "copilot",
		aliases: &[],
		bins: &["copilot"],
		about: "GitHub Copilot's coding agent.",
		home: ".copilot",
		home_var: "COPILOT_HOME",
		logs: &[Log::Whole("session-store.db", agentstats::copilot)],
		plan: Some((usage::copilot, "gh api /copilot_internal/user with the GitHub login")),
	},
	Cli {
		name: "Cursor",
		id: "cursor",
		aliases: &["cursor-agent"],
		bins: &["agent", "cursor-agent"],
		about: "Cursor's coding agent. Only its newer versions keep token counts on disk.",
		home: ".cursor",
		home_var: "",
		logs: &[
			Log::Files("projects", cursor_chat, agentstats::cursor_log),
			Log::Files("~/.grok/agent-host/projects", cursor_chat, agentstats::cursor_log),
			Log::Files(
				"~/.grok/agent-host/sessions",
				|p| named(p, "usage.json"),
				agentstats::cursor_usage,
			),
		],
		plan: Some((
			usage::cursor,
			"agent about (the Cursor CLI reports its plan, not its usage)",
		)),
	},
	Cli {
		name: "Antigravity",
		id: "agy",
		aliases: &["antigravity"],
		bins: &["agy"],
		about: "Google Antigravity's coding agent.",
		home: ".gemini/antigravity-cli",
		home_var: "",
		logs: &[Log::Files(
			"brain",
			|p| named(p, "transcript.jsonl"),
			agentstats::antigravity_log,
		)],
		plan: Some((usage::antigravity, "agy -p /usage and /credits (no model call)")),
	},
	Cli {
		name: "Vibe",
		id: "vibe",
		aliases: &["mistral"],
		bins: &["vibe"],
		about: "Mistral's coding agent.",
		home: ".vibe",
		home_var: "VIBE_HOME",
		logs: &[Log::Files(
			"logs/session/unified",
			|p| named(p, "CURRENT"),
			agentstats::vibe_session,
		)],
		plan: Some((usage::vibe, "Vibe's app server, account/read (the login Vibe keeps)")),
	},
	Cli {
		name: "Gemini CLI",
		id: "gemini",
		aliases: &[],
		bins: &["gemini"],
		about: "Google's Gemini CLI.",
		home: "",
		home_var: "",
		logs: &[],
		plan: None,
	},
	Cli {
		name: "OpenCode",
		id: "opencode",
		aliases: &["oc"],
		bins: &["opencode"],
		about: "OpenCode, the open source coding agent.",
		home: "",
		home_var: "",
		logs: &[],
		plan: None,
	},
	Cli {
		name: "Aider",
		id: "aider",
		aliases: &[],
		bins: &["aider"],
		about: "Aider, pair programming in the terminal.",
		home: "",
		home_var: "",
		logs: &[],
		plan: None,
	},
	Cli {
		name: "Goose",
		id: "goose",
		aliases: &[],
		bins: &["goose"],
		about: "Block's Goose agent.",
		home: "",
		home_var: "",
		logs: &[],
		plan: None,
	},
	Cli {
		name: "Crush",
		id: "crush",
		aliases: &[],
		bins: &["crush"],
		about: "Charm's Crush agent.",
		home: "",
		home_var: "",
		logs: &[],
		plan: None,
	},
	Cli {
		name: "Amp",
		id: "amp",
		aliases: &[],
		bins: &["amp"],
		about: "Sourcegraph's Amp agent.",
		home: "",
		home_var: "",
		logs: &[],
		plan: None,
	},
	Cli {
		name: "Cline",
		id: "cline",
		aliases: &[],
		bins: &["cline"],
		about: "The Cline agent's CLI.",
		home: "",
		home_var: "",
		logs: &[],
		plan: None,
	},
	Cli {
		name: "Kimi CLI",
		id: "kimi",
		aliases: &[],
		bins: &["kimi"],
		about: "Moonshot's Kimi coding agent.",
		home: "",
		home_var: "",
		logs: &[],
		plan: None,
	},
	Cli {
		name: "Kiro CLI",
		id: "kiro",
		aliases: &["kiro-cli"],
		bins: &["kiro-cli"],
		about: "AWS's Kiro agent.",
		home: "",
		home_var: "",
		logs: &[],
		plan: None,
	},
	Cli {
		name: "Qwen Code",
		id: "qwen",
		aliases: &[],
		bins: &["qwen"],
		about: "Alibaba's Qwen Code agent.",
		home: "",
		home_var: "",
		logs: &[],
		plan: None,
	},
];

/// The program on PATH that starts it, if it is installed.
pub fn program(cli: &Cli) -> Option<&'static str> {
	let path = std::env::var_os("PATH")?;
	let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
	cli.bins
		.iter()
		.copied()
		.find(|bin| dirs.iter().any(|d| d.join(bin).is_file()))
}

/// The CLIs installed here, in table order, each with the program that starts it.
pub fn installed() -> Vec<(&'static Cli, &'static str)> {
	ALL.iter().filter_map(|c| Some((c, program(c)?))).collect()
}

/// Root folder of extra accounts (`$AGENT_ACCOUNTS_DIR`, else `$XDG_CONFIG_HOME/agent-accounts`).
pub fn accounts_dir(home: &Path, local: bool) -> PathBuf {
	if local && let Some(dir) = std::env::var_os("AGENT_ACCOUNTS_DIR").filter(|s| !s.is_empty()) {
		return PathBuf::from(dir);
	}
	if local && let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|s| !s.is_empty()) {
		return PathBuf::from(xdg).join("agent-accounts");
	}
	home.join(".config/agent-accounts")
}

/// Every account directory for `cli` as `(account_name, account_root_dir)`: `"default"` first, then extra accounts.
pub fn account_dirs(cli: &Cli, home: &Path, local: bool) -> Vec<(String, PathBuf)> {
	let default_dir = if cli.home.is_empty() {
		PathBuf::new()
	} else if local && !cli.home_var.is_empty() {
		std::env::var_os(cli.home_var)
			.filter(|s| !s.is_empty())
			.map_or_else(|| home.join(cli.home), PathBuf::from)
	} else if cli.id == "agy" {
		if local && let Some(g) = std::env::var_os("ANTIGRAVITY_GEMINI_DIR").filter(|s| !s.is_empty()) {
			PathBuf::from(g)
		} else {
			home.join(".gemini")
		}
	} else if cli.id == "cursor" {
		if local && let Some(g) = std::env::var_os("GROK_HOME").filter(|s| !s.is_empty()) {
			PathBuf::from(g)
		} else {
			home.join(".grok")
		}
	} else {
		home.join(cli.home)
	};
	let mut out = vec![("default".to_string(), default_dir)];
	if cli.id.is_empty() {
		return out;
	}
	let extra_root = accounts_dir(home, local).join(cli.id);
	let mut extras: Vec<(String, PathBuf)> = std::fs::read_dir(extra_root)
		.into_iter()
		.flatten()
		.flatten()
		.filter_map(|e| {
			let name = e.file_name().to_string_lossy().into_owned();
			if name.starts_with('.') || name == "default" || !e.path().is_dir() {
				return None;
			}
			Some((name, e.path()))
		})
		.collect();
	extras.sort_by(|a, b| a.0.cmp(&b.0));
	out.extend(extras);
	out
}

/// The CLIs used on this machine: installed, or with their folder in the home. The Studio popup starts from a
/// keyboard shortcut without the shell's PATH (no nvm, so no Codex), so a folder counts too.
pub fn present() -> Vec<&'static Cli> {
	let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
	ALL.iter()
		.filter(|c| !c.id.is_empty())
		.filter(|c| {
			program(c).is_some()
				|| (!c.home.is_empty() && home.join(c.home).is_dir())
				|| account_dirs(c, &home, true).len() > 1
		})
		.collect()
}

/// The CLI `ai NAME` means, by its id or an alias.
pub fn find(name: &str) -> Option<&'static Cli> {
	ALL.iter()
		.find(|c| !c.id.is_empty() && (c.id == name || c.aliases.contains(&name)))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn names_and_ids_are_unique() {
		let mut seen = std::collections::HashSet::new();
		for c in ALL {
			assert!(seen.insert(c.name), "{}", c.name);
			for id in std::iter::once(&c.id).chain(c.aliases).filter(|i| !i.is_empty()) {
				assert!(seen.insert(id), "{id}");
			}
		}
		assert_eq!(find("antigravity").map(|c| c.name), Some("Antigravity"));
		assert!(find("").is_none());
	}
}
