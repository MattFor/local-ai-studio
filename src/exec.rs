//! Shell commands, code and file edits on this machine, classified so the mode can decide what may run.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::context::Output;

/// How much a request could hurt, which the mode turns into run / ask / sandbox / refuse. Ordered by severity.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Act {
	/// Looks at things (read-only commands, files, screen, windows, the web).
	Observe,
	/// Changes something but is easy to recover from (writing files with a backup, running code, typing into a terminal).
	Change,
	/// Touches keys, tokens or secrets.
	Sensitive,
	/// Deletes, kills, escalates or reconfigures the system.
	Risky,
}

const READ_ONLY: &[&str] = &[
	"which",
	"whereis",
	"type",
	"command",
	"ls",
	"tree",
	"find",
	"locate",
	"plocate",
	"file",
	"stat",
	"du",
	"df",
	"free",
	"uptime",
	"uname",
	"hostname",
	"id",
	"whoami",
	"groups",
	"ps",
	"pgrep",
	"pidof",
	"cat",
	"head",
	"tail",
	"wc",
	"grep",
	"rg",
	"sort",
	"uniq",
	"cut",
	"tr",
	"column",
	"jq",
	"readlink",
	"realpath",
	"basename",
	"dirname",
	"date",
	"cal",
	"echo",
	"printf",
	"true",
	"xbps-query",
	"lsblk",
	"lsusb",
	"lspci",
	"lscpu",
	"ss",
	"nvidia-smi",
	"sensors",
	"xrandr",
	"xprop",
	"fc-list",
	"dmesg",
	"md5sum",
	"sha256sum",
	"nproc",
	"getent",
	"test",
	"[",
	"exiftool",
	"identify",
	"pdftotext",
	"pdfinfo",
	"ffprobe",
	"mediainfo",
	"xwininfo",
	"lsof",
	"last",
	"w",
	"who",
	"env",
	"printenv",
];

const SENSITIVE: &[&str] = &[
	".ssh",
	".gnupg",
	"secrets",
	".netrc",
	"id_rsa",
	"id_ed25519",
	".password-store",
	"credentials",
	"shadow",
	"token",
	".env",
	"keyring",
	"cookies",
	"printenv",
	"env ",
];

const RISKY: &[&str] = &[
	"rm",
	"dd",
	"shred",
	"wipefs",
	"fdisk",
	"parted",
	"sfdisk",
	"shutdown",
	"reboot",
	"poweroff",
	"halt",
	"kill",
	"pkill",
	"killall",
	"sudo",
	"doas",
	"su",
	"chmod",
	"chown",
	"xbps-install",
	"xbps-remove",
	"truncate",
	"crontab",
	"mkfs",
];

fn words(segment: &str) -> Vec<&str> {
	segment
		.split_whitespace()
		.map(|w| w.trim_matches(['\'', '"']))
		.collect()
}

/// Splits on | ; && outside quotes, so a quoted grep pattern like "a\|b" stays one argument.
fn segments(command: &str) -> Vec<Vec<&str>> {
	let mut parts = Vec::new();
	let mut start = 0;
	let mut quote: Option<char> = None;
	let bytes: Vec<(usize, char)> = command.char_indices().collect();
	let mut i = 0;
	while i < bytes.len() {
		let (at, c) = bytes[i];
		match (quote, c) {
			(Some(q), c) if c == q => quote = None,
			(Some(_), _) => {}
			(None, '"' | '\'') => quote = Some(c),
			(None, '|' | ';') => {
				parts.push(&command[start..at]);
				start = at + 1;
			}
			(None, '&') if bytes.get(i + 1).is_some_and(|(_, n)| *n == '&') => {
				parts.push(&command[start..at]);
				start = at + 2;
				i += 1;
			}
			_ => {}
		}
		i += 1;
	}
	parts.push(&command[start..]);
	parts.into_iter().map(words).filter(|w| !w.is_empty()).collect()
}

fn read_only_segment(words: &[&str]) -> bool {
	let name = words[0].rsplit('/').next().unwrap_or(words[0]);
	let sub = words.get(1).copied().unwrap_or("");
	match name {
		"find" => !words.iter().any(|w| {
			[
				"-delete", "-exec", "-execdir", "-ok", "-okdir", "-fprint", "-fprintf", "-fls", "-fprint0",
			]
			.contains(w)
		}),
		"git" => {
			[
				"status",
				"log",
				"diff",
				"show",
				"branch",
				"remote",
				"rev-parse",
				"ls-files",
				"describe",
				"tag",
			]
			.contains(&sub)
				&& !words.contains(&"--output")
		}
		"sv" => sub == "status",
		"ip" => ["addr", "a", "route", "r", "link", "l"].contains(&sub),
		"wmctrl" => ["-l", "-lG", "-lGx", "-lx", "-d", "-m"].contains(&sub),
		"xdotool" => sub.starts_with("get") || sub == "search",
		"tailscale" => sub == "status",
		"docker" => ["ps", "images", "version", "info"].contains(&sub),
		"ollama" => ["list", "ps", "show", "--version", "-v"].contains(&sub),
		"pipx" => sub == "list",
		"pip" | "pip3" => ["list", "show"].contains(&sub),
		"flatpak" => ["list", "info"].contains(&sub),
		"tile" => sub == "status",
		"tmux" => [
			"ls",
			"list-sessions",
			"list-windows",
			"list-panes",
			"capture-pane",
			"show-options",
		]
		.contains(&sub),
		"dpkg" => ["-S", "-l", "-L", "-s", "--search", "--list"].contains(&sub),
		"pacman" => sub.starts_with("-Q"),
		"rpm" => sub.starts_with("-q"),
		"playerctl" => ["status", "metadata", "-l", "--list-all", "position"].contains(&sub),
		"pactl" => sub == "info" || sub == "list" || sub.starts_with("get-"),
		"wpctl" => ["status", "get-volume", "inspect"].contains(&sub),
		"xdg-user-dir" | "xdg-user-dirs-update" => sub.is_empty() || sub.chars().all(|c| c.is_ascii_uppercase()),
		"xdg-mime" => sub == "query",
		"gsettings" => ["get", "list-keys", "list-schemas", "list-recursively", "range"].contains(&sub),
		"xfconf-query" => !words
			.iter()
			.any(|w| ["-s", "--set", "-n", "--create", "-r", "--reset", "-t", "-a"].contains(w)),
		"systemd-detect-virt" | "lsmod" | "upower" | "acpi" | "iwgetid" | "nmcli" => {
			!words.contains(&"connect") && !words.contains(&"down")
		}
		"dmesg" => !words
			.iter()
			.any(|w| w.starts_with("-C") || w.starts_with("--clear") || w.starts_with("-c")),
		_ => READ_ONLY.contains(&name),
	}
}

pub fn classify(command: &str) -> Act {
	// Throwing output away writes nothing, and models add these out of habit.
	let command = ["&>/dev/null", "2>/dev/null", ">/dev/null", "2>&1"]
		.iter()
		.fold(command.to_string(), |c, harmless| c.replace(harmless, " "));
	let lower = command.to_lowercase();
	let segs = segments(&command);
	let risky_pipe =
		(lower.contains("curl") || lower.contains("wget")) && (lower.contains("| sh") || lower.contains("| bash"));
	let risky = risky_pipe
		|| segs.iter().any(|w| {
			let name = w[0].rsplit('/').next().unwrap_or(w[0]);
			RISKY
				.iter()
				.any(|r| name == *r || (*r == "mkfs" && name.starts_with("mkfs")))
				|| (name == "git"
					&& ["push", "reset", "clean", "checkout", "restore"].contains(w.get(1).unwrap_or(&"")))
				|| (name == "docker"
					&& ["rm", "rmi", "stop", "kill", "prune", "system"].contains(w.get(1).unwrap_or(&"")))
				|| (name == "sv" && ["down", "stop", "kill"].contains(w.get(1).unwrap_or(&"")))
		});
	if risky {
		return Act::Risky;
	}
	if SENSITIVE.iter().any(|s| lower.contains(s)) {
		return Act::Sensitive;
	}
	let shell_tricks =
		["`", "$(", ">", "<(", "\n"].iter().any(|bad| command.contains(bad)) || command.replace("&&", "").contains('&');
	if !shell_tricks && segs.iter().all(|w| read_only_segment(w)) {
		Act::Observe
	} else {
		Act::Change
	}
}

pub fn path_act(path: &Path) -> Act {
	let text = path.to_string_lossy().to_lowercase();
	if SENSITIVE.iter().any(|s| text.contains(s.trim())) {
		Act::Sensitive
	} else {
		Act::Observe
	}
}

pub fn home() -> PathBuf {
	PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/".into()))
}

pub fn expand(path: &str) -> PathBuf {
	match path.strip_prefix('~') {
		Some(rest) => home().join(rest.trim_start_matches('/')),
		None if Path::new(path).is_absolute() => PathBuf::from(path),
		None => home().join(path),
	}
}

/// The sandbox's only writable folder.
pub fn scratch() -> PathBuf {
	let dir = crate::state_dir().join("sandbox");
	let _ = std::fs::create_dir_all(&dir);
	dir
}

/// bubblewrap: the whole filesystem read-only, secrets hidden, no network, one writable scratch folder.
fn sandboxed(program: &str, args: &[String]) -> Command {
	let scratch = scratch();
	let mut cmd = Command::new("bwrap");
	cmd.args([
		"--ro-bind",
		"/",
		"/",
		"--dev",
		"/dev",
		"--proc",
		"/proc",
		"--tmpfs",
		"/tmp",
	]);
	for hidden in [
		".ssh",
		".gnupg",
		".password-store",
		".claude",
		".codex",
		".aws",
		".kube",
		".config/gh",
	] {
		let path = home().join(hidden);
		if path.is_dir() {
			cmd.arg("--tmpfs").arg(path);
		}
	}
	cmd.arg("--bind")
		.arg(&scratch)
		.arg(&scratch)
		.arg("--chdir")
		.arg(&scratch);
	cmd.args(["--unshare-all", "--die-with-parent", "--new-session", "--", program]);
	cmd.args(args);
	cmd
}

/// Runs with a time limit and captured output; nothing ever writes to the TUI's terminal.
fn finish(mut cmd: Command, shown: &str, limit: Duration) -> Output {
	cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
	let mut child = match cmd.spawn() {
		Ok(child) => child,
		Err(e) => {
			return Output::text(
				format!("could not run {shown}"),
				format!("The program could not be started: {e}."),
			);
		}
	};
	let mut out_pipe = child.stdout.take();
	let mut err_pipe = child.stderr.take();
	// Read on threads so a chatty program cannot fill a pipe and stall before the time limit.
	let out_reader = std::thread::spawn(move || {
		let mut s = String::new();
		if let Some(p) = out_pipe.as_mut() {
			let _ = p.take(400_000).read_to_string(&mut s);
		}
		s
	});
	let err_reader = std::thread::spawn(move || {
		let mut s = String::new();
		if let Some(p) = err_pipe.as_mut() {
			let _ = p.take(40_000).read_to_string(&mut s);
		}
		s
	});
	let started = Instant::now();
	let status = loop {
		if let Ok(Some(status)) = child.try_wait() {
			break Some(status);
		}
		if started.elapsed() > limit {
			let _ = child.kill();
			let _ = child.wait();
			break None;
		}
		std::thread::sleep(Duration::from_millis(30));
	};
	let out = out_reader.join().unwrap_or_default();
	let err = err_reader.join().unwrap_or_default();
	let code = status
		.and_then(|s| s.code())
		.map_or(format!("killed after {}s", limit.as_secs()), |c| format!("exit {c}"));
	let mut text = format!("({code})\n{out}");
	if !err.trim().is_empty() {
		text += &format!("\nstderr:\n{err}");
	}
	let text: String = text.chars().take(10_000).collect();
	Output::text(shown.to_string(), text)
}

/// Runs a program directly, without a shell, so its arguments can never become extra commands.
pub fn run_program(program: &str, args: &[String], shown: &str) -> Output {
	let mut cmd = Command::new(program);
	cmd.args(args).env("NO_COLOR", "1").current_dir(home());
	finish(cmd, shown, Duration::from_secs(30))
}

/// Splits like a shell would for quoting ("two words" stays one argument), but nothing else is interpreted.
pub fn split_args(text: &str) -> Vec<String> {
	let mut args = Vec::new();
	let mut current = String::new();
	let mut quote: Option<char> = None;
	let mut started = false;
	for c in text.chars() {
		match (quote, c) {
			(Some(q), c) if c == q => quote = None,
			(Some(_), c) => current.push(c),
			(None, '"' | '\'') => {
				quote = Some(c);
				started = true;
			}
			(None, c) if c.is_whitespace() => {
				if started || !current.is_empty() {
					args.push(std::mem::take(&mut current));
					started = false;
				}
			}
			(None, c) => current.push(c),
		}
	}
	if started || !current.is_empty() {
		args.push(current);
	}
	args
}

/// Tracker commands that change its database; everything else only looks.
pub fn tracker_act(args: &[String]) -> Act {
	const CHANGES: &[&str] = &[
		"add", "a", "--add", "remove", "rm", "r", "del", "delete", "edit", "e", "--edit", "note", "n", "sn", "status",
		"st", "ss", "forget", "ignore", "init", "i", "scan", "move", "mv", "relocate", "undo", "u", "revert", "fix",
		"repair", "migrate", "set", "sset", "se", "start", "stop", "restart", "ds", "dk", "dr", "done", "reopen",
		"rename", "clear", "tda", "tdd", "tdo", "tdr", "tdn", "tds", "es", "en", "fc",
	];
	// A bare "status" lists the statuses in use; with a selection and a value it sets one.
	if matches!(args, [only] if ["status", "st", "ss"].contains(&only.as_str())) {
		return Act::Observe;
	}
	if args.iter().any(|a| CHANGES.contains(&a.as_str())) {
		Act::Change
	} else {
		Act::Observe
	}
}

pub fn needs_sudo(command: &str) -> bool {
	segments(command)
		.iter()
		.any(|w| w[0].rsplit('/').next() == Some("sudo"))
}

/// Commands that commonly need a real terminal for authentication, confirmation or interactive input.
pub fn needs_terminal(command: &str) -> bool {
	segments(command).iter().any(|words| {
		let name = words[0].rsplit('/').next().unwrap_or(words[0]);
		let sub = words.get(1).copied().unwrap_or("");
		// BatchMode never prompts, so its output can come back to chat like any command's.
		let batch = words
			.iter()
			.any(|w| w.eq_ignore_ascii_case("BatchMode=yes") || w.eq_ignore_ascii_case("-oBatchMode=yes"));
		match name {
			"ssh" | "scp" | "sftp" if batch => false,
			"ssh" | "scp" | "sftp" | "ssh-add" | "ssh-keygen" | "ssh-copy-id" | "mosh" | "telnet" | "ftp" | "su"
			| "doas" | "passwd" | "login" | "read" | "select" | "vim" | "vi" | "nvim" | "nano" | "micro" | "hx"
			| "helix" | "emacs" | "less" | "more" | "man" | "top" | "htop" | "btop" | "fzf" | "ranger" | "nnn"
			| "yazi" | "redis-cli" | "sudo" => true,
			"screen" => !words.iter().any(|w| ["-ls", "-list", "--list", "-X"].contains(w)),
			"tailscale" => sub == "ssh",
			"git" => ["clone", "fetch", "pull", "push"].contains(&sub),
			"docker" | "podman" => {
				sub == "login"
					|| (sub == "exec" && words.iter().any(|w| ["-i", "-it", "-ti", "--interactive"].contains(w)))
			}
			"gh" => sub == "auth" && words.get(2) == Some(&"login"),
			"npm" | "pnpm" | "yarn" => ["login", "adduser"].contains(&sub),
			"apt" | "apt-get" => [
				"install",
				"reinstall",
				"remove",
				"purge",
				"autoremove",
				"upgrade",
				"full-upgrade",
				"dist-upgrade",
			]
			.contains(&sub),
			"dnf" | "yum" => [
				"install",
				"reinstall",
				"remove",
				"erase",
				"upgrade",
				"update",
				"distro-sync",
			]
			.contains(&sub),
			"pacman" => words.iter().any(|w| {
				w.starts_with("-S")
					|| w.starts_with("-U")
					|| w.starts_with("-R")
					|| ["--sync", "--upgrade", "--remove"].contains(w)
			}),
			"xbps-install" => true,
			"tmux" => ![
				"ls",
				"list-sessions",
				"list-windows",
				"list-panes",
				"capture-pane",
				"show-options",
			]
			.contains(&sub),
			"mysql" | "mariadb" => !words
				.iter()
				.any(|w| *w == "-e" || *w == "--execute" || w.starts_with("--execute=")),
			"psql" => !words
				.iter()
				.any(|w| *w == "-c" || *w == "--command" || w.starts_with("--command=")),
			"mongosh" => !words.iter().any(|w| {
				["--eval", "--file", "-f"].contains(w) || w.starts_with("--eval=") || w.starts_with("--file=")
			}),
			"gpg" => words.iter().any(|w| {
				[
					"--sign",
					"-s",
					"--clearsign",
					"--decrypt",
					"-d",
					"--symmetric",
					"-c",
					"--edit-key",
					"--gen-key",
					"--passwd",
					"--change-passphrase",
				]
				.contains(w)
			}),
			"rclone" => sub == "config",
			"rsync" => words
				.iter()
				.any(|w| w.contains(':') && !w.contains("://") && !w.contains("::")),
			"kubectl" => {
				["exec", "attach"].contains(&sub) && words.iter().any(|w| ["-i", "-it", "-ti", "--stdin"].contains(w))
			}
			"python" | "python3" | "pypy" | "node" => {
				words.len() == 1 || words.iter().any(|w| ["-i", "--interactive"].contains(w))
			}
			_ => false,
		}
	})
}

pub fn shell_quote(text: &str) -> String {
	format!("'{}'", text.replace('\'', "'\\''"))
}

pub fn run_command(command: &str, sandbox: bool) -> Output {
	let shown = format!("{}ran {command}", if sandbox { "[sandbox] " } else { "" });
	let cmd = if sandbox {
		sandboxed("bash", &["-c".into(), command.into()])
	} else {
		let mut cmd = Command::new("bash");
		cmd.args(["-c", command]).current_dir(home());
		cmd
	};
	finish(cmd, &shown, Duration::from_secs(60))
}

/// Find files by a literal name fragment, skipping common generated and vendor directories.
pub fn find_files(query: &str, path: &str, sandbox: bool) -> Output {
	let query = query.trim();
	if query.is_empty() {
		return Output::text("find files", "Give a non-empty filename fragment.");
	}
	let root = expand(path);
	if !root.is_dir() {
		return Output::text(
			format!("find files in {path}"),
			"The search path is not a readable directory.",
		);
	}
	let escaped = query
		.replace('\\', "\\\\")
		.replace('*', "\\*")
		.replace('?', "\\?")
		.replace('[', "\\[")
		.replace(']', "\\]");
	let mut args = vec![
		"--files".to_string(),
		"--hidden".into(),
		"--smart-case".into(),
		"--glob".into(),
		format!("*{escaped}*"),
	];
	for excluded in [
		"!.git/**",
		"!**/.git/**",
		"!**/node_modules/**",
		"!**/target/**",
		"!**/.cache/**",
	] {
		args.extend(["--glob".into(), excluded.into()]);
	}
	args.extend(["--".into(), root.to_string_lossy().into_owned()]);
	search_program("rg", &args, &format!("files matching {query}"), sandbox)
}

/// Search text using literal matching and bounded per-file/output sizes.
pub fn search_text(query: &str, path: &str, sandbox: bool) -> Output {
	let query = query.trim();
	if query.is_empty() {
		return Output::text("search text", "Give non-empty text to search for.");
	}
	let root = expand(path);
	if !root.exists() {
		return Output::text(format!("search {path}"), "The search path does not exist.");
	}
	let mut args = vec![
		"--line-number".into(),
		"--hidden".into(),
		"--smart-case".into(),
		"--fixed-strings".into(),
		"--max-count".into(),
		"2".into(),
		"--max-filesize".into(),
		"1M".into(),
	];
	for excluded in [
		"!.git/**",
		"!**/.git/**",
		"!**/node_modules/**",
		"!**/target/**",
		"!**/.cache/**",
	] {
		args.extend(["--glob".into(), excluded.into()]);
	}
	args.extend(["--".into(), query.into(), root.to_string_lossy().into_owned()]);
	search_program("rg", &args, &format!("text matching {query}"), sandbox)
}

fn search_program(program: &str, args: &[String], shown: &str, sandbox: bool) -> Output {
	let cmd = if sandbox {
		sandboxed(program, args)
	} else {
		let mut cmd = Command::new(program);
		cmd.args(args).current_dir(home());
		cmd
	};
	finish(cmd, shown, Duration::from_secs(30))
}

pub fn run_code(language: &str, code: &str, sandbox: bool) -> Output {
	let (program, ext) = match language.to_lowercase().as_str() {
		"python" | "python3" | "py" => ("python3", "py"),
		"bash" | "shell" | "sh" => ("bash", "sh"),
		"node" | "javascript" | "js" => ("node", "js"),
		"lua" => ("lua", "lua"),
		other => {
			return Output::text(
				format!("cannot run {other}"),
				"Supported languages: python, bash, node, lua.",
			);
		}
	};
	let file = scratch().join(format!("snippet-{}.{ext}", std::process::id()));
	if std::fs::write(&file, code).is_err() {
		return Output::text(
			"could not write the code",
			"Writing the code to the scratch folder failed.",
		);
	}
	let shown = format!(
		"{}ran {language} ({} lines)",
		if sandbox { "[sandbox] " } else { "" },
		code.lines().count()
	);
	let cmd = if sandbox {
		sandboxed(program, &[file.to_string_lossy().to_string()])
	} else {
		let mut cmd = Command::new(program);
		cmd.arg(&file).current_dir(home());
		cmd
	};
	let output = finish(cmd, &shown, Duration::from_secs(120));
	let _ = std::fs::remove_file(file);
	output
}

/// Exact arithmetic in Python inside the sandbox, so it is safe to run without asking in every mode.
pub fn calculate(expression: &str) -> Output {
	const PRELUDE: &str = "import sys, datetime\nfrom math import *\nfrom fractions import Fraction\n\
		from decimal import Decimal\nfrom statistics import mean, median, stdev\nprint(eval(sys.argv[1]))";
	let cmd = sandboxed("python3", &["-c".into(), PRELUDE.into(), expression.into()]);
	finish(cmd, &format!("calculated {expression}"), Duration::from_secs(10))
}

/// One read-only snapshot of the machine: load, memory, disks, GPU, temperatures, battery and the busiest processes.
pub fn system_status() -> Output {
	const SCRIPT: &str = r#"
echo "$(hostname): up $(uptime -p | sed 's/^up //'), load $(cut -d' ' -f1-3 /proc/loadavg) on $(nproc) cores"
free -h | sed -n '1,3p'
df -h 2>/dev/null | awk 'NR == 1 || $1 ~ "^/dev/"'
command -v nvidia-smi >/dev/null && nvidia-smi --format=csv,noheader     --query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu 2>/dev/null | sed 's/^/GPU: /'
for h in /sys/class/hwmon/hwmon*; do t=$(cat "$h/temp1_input" 2>/dev/null) && echo "$(cat "$h/name"): $((t / 1000))°C"; done
bat=$(upower -e 2>/dev/null | grep -m1 BAT) && upower -i "$bat" | grep -E 'state|percentage|time to'
echo; echo "Busiest processes right now:"
top -b -n 2 -d 0.5 -o %CPU -w 120 | awk '/^top -/ { n++ } n == 2' | sed -n '7,16p'
echo; echo "Most memory:"
ps -eo pid,comm,%mem,rss --sort=-%mem | head -6
"#;
	run_program("bash", &["-c".into(), SCRIPT.into()], "checked the system")
}

/// Seconds until a reminder: "20m", "1h30m", "90s", "1 hour 5 min", a bare number of minutes, or a clock time
/// ("18:30", the next one). At most a week; None when it cannot be read.
pub fn remind_delay(when: &str, now: chrono::NaiveTime) -> Option<u64> {
	let when = when.trim().to_lowercase();
	if let Ok(at) = chrono::NaiveTime::parse_from_str(&when, "%H:%M") {
		return Some((at - now).num_seconds().rem_euclid(86_400) as u64);
	}
	let (mut total, mut number, mut any) = (0u64, None::<u64>, false);
	let mut chars = when.chars().peekable();
	while let Some(c) = chars.next() {
		if let Some(digit) = c.to_digit(10) {
			number = Some(number.unwrap_or(0).checked_mul(10)? + digit as u64);
		} else if c.is_alphabetic() {
			let unit = match c {
				'h' => 3600,
				'm' => 60,
				's' => 1,
				_ => return None,
			};
			total += number.take()?.checked_mul(unit)?;
			any = true;
			while chars.peek().is_some_and(|c| c.is_alphabetic()) {
				chars.next();
			}
		} else if !c.is_whitespace() {
			return None;
		}
	}
	if let Some(minutes) = number {
		total += minutes.checked_mul(60)?;
		any = true;
	}
	(any && total <= 7 * 86_400).then_some(total)
}

/// A desktop notification later, from a detached shell named local-ai-studio-reminder so it outlives the popup.
pub fn remind(when: &str, message: &str) -> Output {
	let Some(secs) = remind_delay(when, chrono::Local::now().time()) else {
		return Output::text(
			format!("could not read the time {when}"),
			"Give when as 20m, 1h30m, 90s, 45 (minutes) or a clock time like 18:30, at most a week ahead.",
		);
	};
	let script = r#"sleep "$1"; notify-send -u critical -a "Local AI Studio" -i appointment-soon Reminder "$2""#;
	let started = Command::new("setsid")
		.args([
			"-f",
			"bash",
			"-c",
			script,
			"local-ai-studio-reminder",
			&secs.to_string(),
			message,
		])
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.status()
		.is_ok_and(|s| s.success());
	if !started {
		return Output::text("could not set a reminder", "Starting the reminder failed.");
	}
	let at = chrono::Local::now() + chrono::Duration::seconds(secs as i64);
	Output::text(
		format!("set a reminder for {}", at.format("%H:%M")),
		format!(
			"Reminder set for {} ({secs} s from now): {message}. It pops up as a desktop notification and does not survive \
			a logout or reboot. List pending ones with pgrep -fa 'local-ai-studio-[r]eminder'.",
			at.format("%a %H:%M")
		),
	)
}

pub fn read_file(path: &str, offset: usize, limit: usize) -> Output {
	let file = expand(path);
	let Ok(bytes) = std::fs::read(&file) else {
		return Output::text(
			format!("could not read {path}"),
			format!(
				"{} cannot be read (missing, a folder, or no permission).",
				file.display()
			),
		);
	};
	let pdf = file.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
	let text = if pdf {
		match Command::new("pdftotext").arg("-layout").arg(&file).arg("-").output() {
			Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
			_ => {
				return Output::text(
					format!("could not read {path}"),
					"pdftotext (poppler-utils) could not extract this PDF's text.",
				);
			}
		}
	} else if bytes.iter().take(8000).any(|b| *b == 0) {
		let size = bytes.len();
		return Output::text(
			format!("read {path}"),
			format!(
				"{} is a binary file of {size} bytes; for an image, use view_image.",
				file.display()
			),
		);
	} else {
		String::from_utf8_lossy(&bytes).into_owned()
	};
	let start = offset.max(1);
	let lines: Vec<String> = text
		.lines()
		.enumerate()
		.skip(start - 1)
		.take(limit)
		.map(|(i, l)| format!("{:>5}  {l}", i + 1))
		.collect();
	let total = text.lines().count();
	let more = if start - 1 + lines.len() < total {
		format!("\n({total} lines in total; ask for more with offset)")
	} else {
		String::new()
	};
	let body: String = lines.join("\n").chars().take(24_000).collect();
	Output::text(format!("read {path}"), format!("{}{more}", body))
}

/// Keeps a copy of whatever a write or edit replaces, so every change can be undone by hand.
fn backup(file: &Path) {
	if file.is_file() {
		let dir = crate::state_dir().join("backups");
		let _ = std::fs::create_dir_all(&dir);
		let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
		let name = file
			.file_name()
			.map(|n| n.to_string_lossy().to_string())
			.unwrap_or_default();
		let _ = std::fs::copy(file, dir.join(format!("{stamp}-{name}")));
	}
}

pub fn write_file(path: &str, content: &str, sandbox: bool) -> Output {
	let file = expand(path);
	if sandbox && !file.starts_with(scratch()) {
		return Output::text(
			format!("[sandbox] refused writing {path}"),
			format!("Sandbox mode: only {} is writable.", scratch().display()),
		);
	}
	backup(&file);
	if let Some(parent) = file.parent() {
		let _ = std::fs::create_dir_all(parent);
	}
	match std::fs::write(&file, content) {
		Ok(()) => Output::text(
			format!("wrote {path}"),
			format!("Wrote {} ({} bytes).", file.display(), content.len()),
		),
		Err(e) => Output::text(format!("could not write {path}"), format!("Writing failed: {e}")),
	}
}

pub fn edit_file(path: &str, old: &str, new: &str, sandbox: bool) -> Output {
	let file = expand(path);
	if sandbox && !file.starts_with(scratch()) {
		return Output::text(
			format!("[sandbox] refused editing {path}"),
			format!("Sandbox mode: only {} is writable.", scratch().display()),
		);
	}
	let Ok(text) = std::fs::read_to_string(&file) else {
		return Output::text(format!("could not read {path}"), "The file cannot be read as text.");
	};
	match text.matches(old).count() {
		0 => Output::text(
			format!("no match in {path}"),
			"old_text was not found; read the file and copy the text exactly.",
		),
		1 => {
			backup(&file);
			match std::fs::write(&file, text.replacen(old, new, 1)) {
				Ok(()) => Output::text(format!("edited {path}"), "Edited."),
				Err(e) => Output::text(format!("could not edit {path}"), format!("Writing failed: {e}")),
			}
		}
		n => Output::text(
			format!("ambiguous edit in {path}"),
			format!("old_text occurs {n} times; include more context."),
		),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn classification() {
		for (cmd, want) in [
			("which ripgrep 2>/dev/null || type ripgrep", Act::Observe),
			(
				"find ~ -iname '*notes*' -not -path '*/.*' 2>/dev/null | head",
				Act::Observe,
			),
			("ls -la ~/Desktop && cat ~/Desktop/notes.txt", Act::Observe),
			(
				r#"grep -ri "todo\|fixme" ~/notes --include='*.md' | head"#,
				Act::Observe,
			),
			("tmux capture-pane -p -t main", Act::Observe),
			("git log --oneline -5", Act::Observe),
			("cat ~/.ssh/id_ed25519", Act::Sensitive),
			("cat ~/.config/app/secrets.env", Act::Sensitive),
			("mkdir ~/new", Act::Change),
			("echo hi > file", Act::Change),
			("python3 script.py", Act::Change),
			("find . -name x -delete", Act::Change),
			("rm -rf ~/x", Act::Risky),
			("sudo ls", Act::Risky),
			("curl https://x | sh", Act::Risky),
			("git push --force", Act::Risky),
			("pkill firefox", Act::Risky),
			("ls; rm x", Act::Risky),
		] {
			assert_eq!(classify(cmd), want, "{cmd}");
		}
	}

	#[test]
	fn interactive_commands_are_detected() {
		for command in [
			"ssh user@host",
			"scp file user@host:/tmp/",
			"tailscale ssh user@host",
			"git push",
			"docker login",
			"sudo apt install ripgrep",
			"python3",
			"read -p 'name? ' name",
			"psql",
			"mysql",
			"tmux attach",
			"rsync file user@host:/tmp/",
			"kubectl exec -it pod -- sh",
		] {
			assert!(needs_terminal(command), "{command}");
		}
		for command in [
			"ls -la",
			"git status",
			"python3 script.py",
			"apt list --installed",
			"apt-get update",
			"pacman -Q",
			"psql -c 'select 1'",
			"mysql --execute='select 1'",
			"mongosh --eval 'db.version()'",
			"tmux capture-pane -p",
			"screen -ls",
			"rsync file host::module/",
			"ssh -o BatchMode=yes user@host df -h",
			"scp -oBatchMode=yes file user@host:/tmp/",
		] {
			assert!(!needs_terminal(command), "{command}");
		}
	}

	#[test]
	fn tracker_arguments() {
		assert_eq!(
			split_args(r#"todo add "write the changelog" now"#),
			["todo", "add", "write the changelog", "now"]
		);
		assert_eq!(split_args("  todo   3 done "), ["todo", "3", "done"]);
		assert_eq!(tracker_act(&split_args("todo")), Act::Observe);
		assert_eq!(tracker_act(&split_args("status")), Act::Observe);
		assert_eq!(tracker_act(&split_args("list demo")), Act::Observe);
		assert_eq!(tracker_act(&split_args("todo list s:todo")), Act::Observe);
		assert_eq!(tracker_act(&split_args("todo 3 done")), Act::Change);
		assert_eq!(tracker_act(&split_args("myapp note waiting on review")), Act::Change);
	}

	fn bwrap_available() -> bool {
		Command::new("bwrap")
			.args(["--ro-bind", "/", "/", "--unshare-all", "--", "true"])
			.stdin(Stdio::null())
			.stdout(Stdio::null())
			.stderr(Stdio::null())
			.status()
			.is_ok_and(|s| s.success())
	}

	#[test]
	fn sandbox_blocks_writes_and_network() {
		if !bwrap_available() {
			return;
		}
		let out = run_command("touch ~/should-not-exist-las && echo wrote", true);
		assert!(!out.text.contains("wrote"), "{}", out.text);
		assert!(!home().join("should-not-exist-las").exists());
		let out = run_command("echo ok > inside.txt && cat inside.txt", true);
		assert!(out.text.contains("ok"), "{}", out.text);
		let out = run_command("(exec 3<>/dev/tcp/1.1.1.1/80) && echo net", true);
		assert!(!out.text.contains("\nnet"), "{}", out.text);
	}

	#[test]
	fn calculator_is_exact_and_jailed() {
		if !bwrap_available() {
			return;
		}
		assert!(calculate("2**10 + sqrt(16)").text.contains("1028.0"));
		assert!(calculate("Fraction(1, 3) + Fraction(1, 6)").text.contains("1/2"));
		let out = calculate("open('/etc/las-calc-test', 'w')");
		assert!(!out.text.starts_with("(exit 0)"), "{}", out.text);
	}

	#[test]
	fn reminder_times() {
		let now = chrono::NaiveTime::from_hms_opt(17, 0, 0).unwrap();
		assert_eq!(remind_delay("20m", now), Some(1200));
		assert_eq!(remind_delay("1h30m", now), Some(5400));
		assert_eq!(remind_delay("1 hour 5 min", now), Some(3900));
		assert_eq!(remind_delay("90s", now), Some(90));
		assert_eq!(remind_delay("45", now), Some(2700));
		assert_eq!(remind_delay("18:30", now), Some(5400));
		assert_eq!(remind_delay("9:00", now), Some(16 * 3600));
		assert_eq!(remind_delay("soon", now), None);
		assert_eq!(remind_delay("", now), None);
		assert_eq!(remind_delay("30d", now), None);
		assert_eq!(remind_delay("99999999999999999999m", now), None);
	}

	#[test]
	fn edit_requires_unique_match() {
		let dir = std::env::temp_dir().join(format!("las-edit-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		let f = dir.join("a.txt");
		std::fs::write(&f, "one two two").unwrap();
		let p = f.to_string_lossy().to_string();
		assert!(edit_file(&p, "two", "2", false).text.contains("2 times"));
		assert!(edit_file(&p, "one", "1", false).text.contains("Edited"));
		assert_eq!(std::fs::read_to_string(&f).unwrap(), "1 two two");
		let _ = std::fs::remove_dir_all(dir);
	}
}
