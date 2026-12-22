//! One reply: routing to a model, streaming with a thinking budget, and running tools until the job is done.

use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::AppEvent;
use crate::context::Output;
use crate::exec::{self, Act};
use crate::ollama::{self, Endpoint, Tier};
use crate::tools::{self, Counts, Toolbox};
use local_ai_studio::{http, stats};

/// Enough for real multi-step jobs; the user can always stop a reply with Esc.
const MAX_ROUNDS: usize = 30;
/// After a tool result the model mostly needs to read and act, not re-plan, so it gets a smaller budget.
const TOOL_ROUND_BUDGET: usize = 300;

pub enum Gen {
	Routed(String, Tier),
	Thinking(String),
	Capped,
	Content(String),
	Tool(String),
	/// Notes the user added while it worked, now handed to the model; a new reply section follows them.
	Steered(Vec<String>),
	Done(Box<Done>),
	Failed(String),
}

pub struct Done {
	pub reply: String,
	/// Assistant tool calls, tool results (text only) and the final answer, for the conversation history.
	pub history: Vec<Value>,
	pub prompt_tokens: u64,
	pub output_tokens: u64,
	pub eval_secs: f64,
	pub first_token: Option<f64>,
	pub think_secs: Option<f64>,
	pub total: f64,
}

pub struct Request {
	pub id: u64,
	pub endpoint: Endpoint,
	/// "auto" or a fixed model.
	pub model: String,
	pub models: Vec<String>,
	pub think: bool,
	pub prompt: String,
	pub messages: Vec<Value>,
	pub toolbox: Toolbox,
	pub cancel: Arc<AtomicBool>,
	/// What the user typed while this reply runs; it is read between steps, or cuts thinking short.
	pub inbox: Arc<Mutex<Vec<String>>>,
	pub tx: Sender<AppEvent>,
}

enum Stream {
	Finished { content: String, calls: Vec<Value> },
	OverBudget { thinking: String },
	Interrupted { thinking: String },
	Failed(String),
	Stopped,
}

/// Token timing shared by every round of one reply.
#[derive(Default)]
struct Clock {
	first_token: Option<f64>,
	first_content: Option<f64>,
	think_started: Option<f64>,
	think_last: f64,
	think_total: f64,
	thinking_bytes: u64,
}

impl Clock {
	fn token(&mut self, now: f64, thinking: bool, bytes: usize) {
		self.first_token.get_or_insert(now);
		if thinking {
			self.think_started.get_or_insert(now);
			self.think_last = now;
			self.thinking_bytes += bytes as u64;
		} else {
			self.first_content.get_or_insert(now);
			self.end_thinking();
		}
	}

	/// Only time spent producing thoughts counts as thinking, not the tools in between.
	fn end_thinking(&mut self) {
		if let Some(start) = self.think_started.take() {
			self.think_total += self.think_last - start;
		}
	}
}

/// Tools that only look at things can run side by side; anything that may ask the user runs alone.
fn parallel_safe(call: &Value) -> bool {
	let args = &call["function"]["arguments"];
	match call["function"]["name"].as_str().unwrap_or("") {
		"read_file" | "view_image" => {
			exec::path_act(&exec::expand(args["path"].as_str().unwrap_or(""))) == Act::Observe
		}
		"run_command" | "run_remote" => exec::classify(args["command"].as_str().unwrap_or("")) == Act::Observe,
		"read_terminal" | "list_terminals" | "list_windows" | "web_search" | "fetch_page" | "read_selection"
		| "read_app" | "calculate" | "dictionary" | "system_status" => true,
		"media" => args["action"] == "status",
		"tracker" => exec::tracker_act(&exec::split_args(args["args"].as_str().unwrap_or(""))) == Act::Observe,
		_ => false,
	}
}

pub fn reply(mut req: Request) {
	let send = |event: Gen| {
		let _ = req.tx.send(AppEvent::Gen(req.id, event));
	};
	let started = Instant::now();
	let (model, tier) = if req.model == "auto" {
		ollama::route(&req.models, &req.prompt)
	} else {
		(req.model.clone(), ollama::tier_of(&req.model))
	};
	send(Gen::Routed(model.clone(), tier));
	req.toolbox.model = model.clone();
	let skills = ollama::skills(&req.endpoint.base, &model);
	req.toolbox.vision = skills.vision;
	let tools = tools::schemas(&req.toolbox);
	let has_mail = || !req.inbox.lock().unwrap().is_empty();
	let steer = |messages: &mut Vec<Value>, history: &mut Vec<Value>| {
		let notes = std::mem::take(&mut *req.inbox.lock().unwrap());
		if notes.is_empty() {
			return;
		}
		for note in &notes {
			let message = json!({ "role": "user", "content": format!("(Added while you were working) {note}") });
			messages.push(message.clone());
			history.push(message);
		}
		send(Gen::Steered(notes));
	};

	let mut clock = Clock::default();
	let (mut prompt_tokens, mut output_tokens, mut eval_ns) = (0, 0, 0u64);
	let mut counts = Counts::default();
	let mut capped = false;
	let mut failed = None;
	let mut reply = String::new();
	let mut reply_bytes = 0u64;
	let mut history = Vec::new();
	let mut think = req.think && skills.thinking;
	let mut budget = tier.budget();
	let mut messages = req.messages.clone();
	let mut round = 0;
	// Each round's thinking starts on its own line, and a reply that ends silent is asked for its answer once.
	let mut new_round = false;
	let mut nudged = false;
	while round <= MAX_ROUNDS {
		let mut body = json!({ "model": model, "messages": messages, "stream": true, "think": think });
		if round < MAX_ROUNDS && skills.tools {
			body["tools"] = tools.clone();
		}
		let mut stats = |chunk: &Value| {
			prompt_tokens = chunk["prompt_eval_count"].as_u64().unwrap_or(prompt_tokens);
			output_tokens += chunk["eval_count"].as_u64().unwrap_or(0);
			eval_ns += chunk["eval_duration"].as_u64().unwrap_or(0);
		};
		let mut on_token = |thinking: bool, text: &str| {
			clock.token(started.elapsed().as_secs_f64(), thinking, text.len());
			send(if thinking {
				let text = if std::mem::take(&mut new_round) {
					format!("\n\n{text}")
				} else {
					text.to_string()
				};
				Gen::Thinking(text)
			} else {
				Gen::Content(text.to_string())
			});
		};
		let limit = if think { budget } else { usize::MAX };
		let outcome = stream(
			&req.endpoint.base,
			&body,
			limit,
			&req.cancel,
			&has_mail,
			&mut on_token,
			&mut stats,
		);
		clock.end_thinking();
		new_round = clock.thinking_bytes > 0;
		match outcome {
			Stream::Stopped => {
				failed = Some("Stopped.".to_string());
				break;
			}
			Stream::Failed(why) => {
				failed = Some(why);
				break;
			}
			Stream::OverBudget { thinking } => {
				// Out of thinking budget: carry the notes over and have it act or answer without more deliberation.
				send(Gen::Capped);
				capped = true;
				think = false;
				messages.push(json!({ "role": "system", "content": format!(
					"Stop deliberating. Your notes so far:\n{}\nNow act with your tools or give the answer directly.",
					last_chars(&thinking, 4000)
				) }));
				continue;
			}
			Stream::Interrupted { thinking } => {
				// The user said more mid-thought: keep the notes, add what they said, and think again from there.
				messages.push(json!({ "role": "system", "content": format!(
					"Your notes so far:\n{}\nThe user just added something; take it into account.",
					last_chars(&thinking, 4000)
				) }));
				steer(&mut messages, &mut history);
				new_round = false;
				continue;
			}
			Stream::Finished { content, calls } => {
				reply.push_str(&content);
				reply = after_think(&reply).to_string();
				let content = after_think(&content).to_string();
				if calls.is_empty() {
					let answer = json!({ "role": "assistant", "content": content });
					// Something the user added during this answer gets its own follow-up instead of being dropped.
					if has_mail() {
						messages.push(answer.clone());
						history.push(answer);
						steer(&mut messages, &mut history);
						reply_bytes += reply.len() as u64;
						reply.clear();
						new_round = false;
						think = req.think;
						round += 1;
						continue;
					}
					// Qwen sometimes puts its final words in the thinking channel after tool calls, leaving the reply empty.
					if reply.trim().is_empty() && round > 0 && !nudged {
						nudged = true;
						think = false;
						messages.push(json!({ "role": "system", "content":
							"You have not replied yet. Tell the user the result now, briefly." }));
						continue;
					}
					history.push(answer);
					break;
				}
				let call_message = json!({ "role": "assistant", "content": content, "tool_calls": calls });
				messages.push(call_message.clone());
				history.push(call_message);
				let outputs = run_calls(&calls, &req.toolbox, &mut counts, &req.cancel);
				if req.cancel.load(Ordering::Relaxed) {
					failed = Some("Stopped.".to_string());
					break;
				}
				for (call, output) in calls.iter().zip(outputs) {
					let name = call["function"]["name"].as_str().unwrap_or("");
					send(Gen::Tool(output.label.clone()));
					// History keeps the text but not images, so later turns stay small.
					let short: String = output.text.chars().take(4000).collect();
					history.push(json!({ "role": "tool", "tool_name": name, "content": short }));
					let mut result = json!({ "role": "tool", "tool_name": name, "content": output.text });
					if !output.images.is_empty() {
						result["images"] = json!(output.images);
					}
					messages.push(result);
				}
				if has_mail() {
					steer(&mut messages, &mut history);
					reply_bytes += reply.len() as u64;
					reply.clear();
					new_round = false;
				}
				think = req.think;
				budget = TOOL_ROUND_BUDGET;
				round += 1;
			}
		}
	}
	if failed.is_none() && round > MAX_ROUNDS && reply.trim().is_empty() {
		failed = Some(format!(
			"Stopped after {MAX_ROUNDS} tool rounds without a final answer."
		));
	}
	let total = started.elapsed().as_secs_f64();
	let eval_secs = eval_ns as f64 / 1e9;
	// Sent apart from the reply's generation, so a reply the user stopped still counts.
	let _ = req.tx.send(AppEvent::Spent(Box::new(stats::Record {
		kind: if failed.is_some() { "stopped" } else { "chat" }.into(),
		model: model.clone(),
		via: req.endpoint.via.clone(),
		think: req.think,
		routed: req.model == "auto",
		deep: tier == Tier::Deep,
		capped,
		first_token_ms: clock.first_token.map_or(0, |t| (t * 1000.0) as u64),
		think_ms: (clock.think_total * 1000.0) as u64,
		total_ms: (total * 1000.0) as u64,
		prompt_tokens,
		output_tokens,
		tok_s: if eval_secs > 0.0 {
			output_tokens as f64 / eval_secs
		} else {
			0.0
		},
		reply_bytes: reply_bytes + reply.len() as u64,
		thinking_bytes: clock.thinking_bytes,
		commands: counts.commands,
		code_runs: counts.code_runs,
		files_read: counts.files_read,
		files_written: counts.files_written,
		images: counts.images,
		terminals: counts.terminals,
		window_actions: counts.windows,
		gui_actions: counts.gui,
		launches: counts.launches,
		tracker: counts.tracker,
		searches: counts.searches,
		pages: counts.pages,
		screens: counts.screens,
		selections: counts.selections,
		agents: counts.agents,
		..Default::default()
	})));
	if let Some(why) = failed {
		return send(Gen::Failed(why));
	}
	send(Gen::Done(Box::new(Done {
		reply,
		history,
		prompt_tokens,
		output_tokens,
		eval_secs,
		first_token: clock.first_token,
		think_secs: (clock.think_total > 0.0).then_some(clock.think_total),
		total,
	})));
}

fn last_chars(text: &str, n: usize) -> String {
	let skip = text.chars().count().saturating_sub(n);
	text.chars().skip(skip).collect()
}

/// Qwen sometimes thinks in the reply itself and closes with a stray `</think>`; only what follows it is the answer.
pub fn after_think(text: &str) -> &str {
	text.rsplit_once("</think>")
		.map_or(text, |(_, answer)| answer.trim_start())
}

/// Read-only calls run on threads at the same time; the rest run one by one so their questions come in order.
fn run_calls(calls: &[Value], toolbox: &Toolbox, counts: &mut Counts, cancel: &AtomicBool) -> Vec<Output> {
	let mut outputs: Vec<Option<Output>> = calls.iter().map(|_| None).collect();
	let parallel: Vec<usize> = (0..calls.len()).filter(|&i| parallel_safe(&calls[i])).collect();
	if parallel.len() > 1 {
		let results: Vec<(usize, Output, Counts)> = std::thread::scope(|scope| {
			let handles: Vec<_> = parallel
				.iter()
				.map(|&i| {
					scope.spawn(move || {
						let mut local = Counts::default();
						let out = tools::run(
							calls[i]["function"]["name"].as_str().unwrap_or(""),
							&calls[i]["function"]["arguments"],
							toolbox,
							&mut local,
						);
						(i, out, local)
					})
				})
				.collect();
			handles.into_iter().filter_map(|h| h.join().ok()).collect()
		});
		for (i, out, local) in results {
			counts.add(&local);
			outputs[i] = Some(out);
		}
	}
	for (i, call) in calls.iter().enumerate() {
		if outputs[i].is_none() && !cancel.load(Ordering::Relaxed) {
			outputs[i] = Some(tools::run(
				call["function"]["name"].as_str().unwrap_or(""),
				&call["function"]["arguments"],
				toolbox,
				counts,
			));
		}
	}
	outputs
		.into_iter()
		.map(|o| o.unwrap_or_else(|| Output::text("skipped", "Stopped before this ran.")))
		.collect()
}

/// Loads the model and caches the system prompt plus tool list in Ollama, so the user's first question starts
/// from a warm cache instead of re-reading ~2-3k tokens.
pub fn prewarm(base: &str, model: &str, system: Value, toolbox: &Toolbox) {
	let body = json!({
		"model": model,
		"messages": [system, { "role": "user", "content": "." }],
		"tools": tools::schemas(toolbox),
		"stream": false,
		"think": false,
		"options": { "num_predict": 1 }
	});
	let _ = http::streaming(Duration::from_secs(300))
		.post(format!("{base}/api/chat"))
		.send_json(body);
}

fn stream(
	base: &str,
	body: &Value,
	budget: usize,
	cancel: &AtomicBool,
	has_mail: &impl Fn() -> bool,
	on_token: &mut impl FnMut(bool, &str),
	stats: &mut impl FnMut(&Value),
) -> Stream {
	let answer = http::streaming(Duration::from_secs(900))
		.post(format!("{base}/api/chat"))
		.send_json(body);
	let answer = match http::success(answer) {
		Ok(body) => body,
		Err(e) if e.status > 0 => {
			let mut why = format!("Ollama answered {}: {}", e.status, e.text.trim());
			if e.text.contains("context length") {
				why += "\nStart Ollama with `ai-cli on`, or set OLLAMA_CONTEXT_LENGTH to 32768 or more.";
			}
			return Stream::Failed(why);
		}
		Err(e) => return Stream::Failed(format!("Ollama is not reachable: {}", e.text)),
	};
	let mut content = String::new();
	let mut thinking = String::new();
	let mut thinking_tokens = 0;
	let mut calls = Vec::new();
	let mut think_parser = ThinkParser::default();
	for line in BufReader::new(answer.into_reader()).lines() {
		// Returning drops the response, which closes the connection and makes Ollama stop generating.
		if cancel.load(Ordering::Relaxed) {
			return Stream::Stopped;
		}
		// Only thinking is cut short; an answer or tool call already under way finishes first.
		if content.is_empty() && calls.is_empty() && has_mail() {
			return Stream::Interrupted { thinking };
		}
		let Ok(line) = line else {
			return Stream::Failed("The connection to Ollama broke.".into());
		};
		let Ok(chunk) = serde_json::from_str::<Value>(&line) else {
			continue;
		};
		if let Some(error) = chunk["error"].as_str() {
			return Stream::Failed(error.to_string());
		}
		let message = &chunk["message"];
		if let Some(text) = message["thinking"].as_str().filter(|t| !t.is_empty()) {
			thinking.push_str(text);
			thinking_tokens += 1;
			on_token(true, text);
			if thinking_tokens > budget && content.is_empty() {
				return Stream::OverBudget { thinking };
			}
		}
		if let Some(text) = message["content"].as_str().filter(|t| !t.is_empty()) {
			for (is_thinking, part) in think_parser.push(text) {
				if is_thinking {
					thinking.push_str(&part);
					thinking_tokens += 1;
					on_token(true, &part);
					if thinking_tokens > budget && content.is_empty() {
						return Stream::OverBudget { thinking };
					}
				} else {
					content.push_str(&part);
					on_token(false, &part);
				}
			}
		}
		if let Some(tool_calls) = message["tool_calls"].as_array() {
			calls.extend(tool_calls.iter().cloned());
		}
		if chunk["done"].as_bool() == Some(true) {
			stats(&chunk);
		}
	}
	for (is_thinking, part) in think_parser.finish() {
		if is_thinking {
			thinking.push_str(&part);
			on_token(true, &part);
		} else {
			content.push_str(&part);
			on_token(false, &part);
		}
	}
	Stream::Finished { content, calls }
}

/// Separates inline Qwen-style thought tags from answer text, even when Ollama splits a tag
/// between streamed chunks. `true` in each result means the text belongs in the thinking panel.
#[derive(Default)]
struct ThinkParser {
	buffer: String,
	in_thinking: bool,
}

impl ThinkParser {
	fn push(&mut self, text: &str) -> Vec<(bool, String)> {
		self.buffer.push_str(text);
		self.drain(false)
	}

	fn finish(&mut self) -> Vec<(bool, String)> {
		self.drain(true)
	}

	fn drain(&mut self, finishing: bool) -> Vec<(bool, String)> {
		let mut out = Vec::new();
		loop {
			let marker = if self.in_thinking { "</think>" } else { "<think>" };
			if let Some(index) = self.buffer.find(marker) {
				if index > 0 {
					out.push((self.in_thinking, self.buffer[..index].to_string()));
				}
				self.buffer.drain(..index + marker.len());
				self.in_thinking = !self.in_thinking;
				continue;
			}
			if finishing {
				if !self.buffer.is_empty() {
					out.push((self.in_thinking, std::mem::take(&mut self.buffer)));
				}
			} else {
				let hold = (1..marker.len())
					.rev()
					.find(|&n| self.buffer.ends_with(&marker[..n]))
					.unwrap_or(0);
				let safe_len = self.buffer.len().saturating_sub(hold);
				if safe_len > 0 {
					let tail = self.buffer.split_off(safe_len);
					out.push((self.in_thinking, std::mem::replace(&mut self.buffer, tail)));
				}
			}
			break;
		}
		out
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn stray_think_tags_are_cut() {
		assert_eq!(after_think("Got it.\n</think>\nGot it."), "Got it.");
		assert_eq!(after_think("plain answer"), "plain answer");
	}
}
