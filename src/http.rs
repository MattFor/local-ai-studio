//! HTTP clients for both programs. A refusal is an answer here, not an error, so callers can say what the server said.

use std::time::Duration;

use jiff::Timestamp;
use serde_json::Value;
use ureq::Agent;
use ureq::config::ConfigBuilder;
use ureq::typestate::AgentScope;

pub type Answer = Result<ureq::http::Response<ureq::Body>, ureq::Error>;

/// Why a request gave no usable answer.
#[derive(Debug, Default)]
pub struct Refusal {
	/// The HTTP status; 0 when nothing answered.
	pub status: u16,
	/// Seconds the server asks to wait, from `Retry-After`; 0 when it does not say.
	pub retry_after: i64,
	pub text: String,
}

fn config() -> ConfigBuilder<AgentScope> {
	// No proxy from the environment: it would also get what is meant for Ollama on this machine.
	Agent::config_builder()
		.proxy(None)
		.http_status_as_error(false)
		.timeout_connect(Some(Duration::from_secs(3)))
		.user_agent("local-ai-studio")
}

/// For requests that must end within `limit`, whatever happens.
pub fn within(limit: Duration) -> Agent {
	config().timeout_global(Some(limit)).build().into()
}

/// Like [`within`], for sites that turn unknown programs away.
pub fn browser(limit: Duration) -> Agent {
	config()
		.timeout_global(Some(limit))
		.user_agent("Mozilla/5.0 (X11; Linux x86_64) local-ai-studio")
		.build()
		.into()
}

/// For answers that stream for as long as they like but may not stay silent longer than `silence`.
pub fn streaming(silence: Duration) -> Agent {
	config()
		.timeout_recv_response(Some(silence))
		.timeout_per_read(Some(silence))
		.build()
		.into()
}

/// `Retry-After` in seconds; it may also be a date.
fn seconds(retry_after: &str) -> i64 {
	let text = retry_after.trim();
	let until = || {
		let at = jiff::fmt::rfc2822::parse(text).ok()?.timestamp();
		Some(at.as_second() - Timestamp::now().as_second())
	};
	text.parse().ok().or_else(until).unwrap_or(0).max(0)
}

/// The answer when its status says success, else what the server said.
pub fn success(answer: Answer) -> Result<ureq::Body, Refusal> {
	let response = answer.map_err(|e| Refusal {
		text: e.to_string(),
		..Default::default()
	})?;
	let status = response.status();
	let retry_after = response
		.headers()
		.get("retry-after")
		.and_then(|v| v.to_str().ok())
		.map_or(0, seconds);
	let mut body = response.into_body();
	if status.is_success() {
		return Ok(body);
	}
	Err(Refusal {
		status: status.as_u16(),
		retry_after,
		text: body.read_to_string().unwrap_or_default(),
	})
}

pub fn json(answer: Answer) -> Result<Value, Refusal> {
	success(answer)?.read_json().map_err(|e| Refusal {
		text: e.to_string(),
		..Default::default()
	})
}

#[cfg(test)]
mod tests {
	use std::io::{Read, Write};
	use std::net::TcpListener;

	use super::*;

	/// Serves one canned answer and returns the address that gives it.
	fn serve(answer: &'static str) -> String {
		let listener = TcpListener::bind("127.0.0.1:0").unwrap();
		let url = format!("http://{}", listener.local_addr().unwrap());
		std::thread::spawn(move || {
			let (mut stream, _) = listener.accept().unwrap();
			let _ = stream.read(&mut [0; 4096]);
			let _ = stream.write_all(answer.as_bytes());
		});
		url
	}

	#[test]
	fn a_wait_is_seconds_or_a_date() {
		let soon = jiff::ZonedDateTime::now() + jiff::SignedDuration::from_secs(600);
		let soon = jiff::fmt::rfc2822::to_string(&soon).unwrap();
		assert!((595..=600).contains(&seconds(&soon)));
		assert_eq!(
			(seconds(" 90 "), seconds("Tue, 01 Dec 2020 10:00:00 GMT"), seconds("?")),
			(90, 0, 0)
		);
	}

	#[test]
	fn a_refusal_keeps_its_status_wait_and_text() {
		let url = serve("HTTP/1.1 429 Too Many Requests\r\nRetry-After: 3223\r\nContent-Length: 4\r\n\r\nslow");
		let refusal = json(within(Duration::from_secs(5)).get(&url).call()).unwrap_err();
		assert_eq!(
			(refusal.status, refusal.retry_after, refusal.text.as_str()),
			(429, 3223, "slow")
		);
		let url = serve("HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\n{\"a\":1}");
		assert_eq!(json(within(Duration::from_secs(5)).get(&url).call()).unwrap()["a"], 1);
	}
}
