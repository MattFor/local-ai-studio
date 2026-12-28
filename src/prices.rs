//! What tokens cost at the vendors' public API prices. Plans are billed differently, so the screens call this a list
//! price: it compares models and days, it is not a bill.

use std::collections::BTreeMap;

use crate::agentstats::Row;

/// US dollars per million tokens: input, cache read, 5-minute cache write, 1-hour cache write, output.
pub type Price = [f64; 5];

/// Checked on 2026-12-22 against the vendors' price pages; `prices` in the config adds to it or overrides it.
/// shortcut: a dearer tier for very long prompts (Haiku 5.5, GPT, Grok) is not applied, split requests by prompt size
/// if those models ever carry real weight.
const LIST: &[(&str, Price)] = &[
	// platform.claude.com/docs/en/about-claude/pricing
	("claude-fable-5-2", [8.0, 0.2, 10.0, 16.0, 40.0]),
	("claude-mythos-5-2", [8.0, 0.2, 10.0, 16.0, 40.0]),
	("claude-fable-5-1", [10.0, 0.25, 12.5, 20.0, 50.0]),
	("claude-mythos-5-1", [10.0, 0.25, 12.5, 20.0, 50.0]),
	("claude-fable-5", [10.0, 1.0, 12.5, 20.0, 50.0]),
	("claude-mythos-5", [10.0, 1.0, 12.5, 20.0, 50.0]),
	("claude-opus-5-6", [4.0, 0.2, 5.0, 8.0, 20.0]),
	("claude-opus-5-5", [4.0, 0.2, 5.0, 8.0, 20.0]),
	("claude-opus-5", [5.0, 0.5, 6.25, 10.0, 25.0]),
	("claude-opus-4-8", [5.0, 0.5, 6.25, 10.0, 25.0]),
	("claude-opus-4-7", [5.0, 0.5, 6.25, 10.0, 25.0]),
	("claude-opus-4-6", [5.0, 0.5, 6.25, 10.0, 25.0]),
	("claude-opus-4-5", [5.0, 0.5, 6.25, 10.0, 25.0]),
	("claude-sonnet-5-6", [2.0, 0.1, 2.5, 4.0, 10.0]),
	("claude-sonnet-5-5", [2.0, 0.1, 2.5, 4.0, 10.0]),
	("claude-sonnet-5", [2.0, 0.2, 2.5, 4.0, 10.0]),
	("claude-sonnet-4-6", [3.0, 0.3, 3.75, 6.0, 15.0]),
	("claude-sonnet-4-5", [3.0, 0.3, 3.75, 6.0, 15.0]),
	("claude-haiku-5-5", [0.1, 0.01, 0.125, 0.2, 0.5]),
	("claude-haiku-4-5", [1.0, 0.1, 1.25, 2.0, 5.0]),
	// developers.openai.com/api/docs/pricing
	("gpt-6-luna", [0.1, 0.01, 0.125, 0.125, 0.5]),
	("gpt-5.6-luna", [0.2, 0.02, 0.25, 0.25, 1.2]),
	// docs.x.ai/developers/models/grok-4.7
	("grok-4.7", [2.0, 0.5, 2.0, 2.0, 6.0]),
	// docs.mistral.ai/models/mistral-large-4-0
	("mistral-large-4-0", [0.7, 0.07, 0.7, 0.7, 2.1]),
	// Google's price as docs.perplexity.ai lists it
	("gemini-4-neon", [3.0, 0.15, 3.0, 3.0, 15.0]),
	// docs.github.com, Copilot models and pricing
	("mai-code-1.1-flash", [0.2, 0.02, 0.2, 0.2, 1.2]),
	// api-docs.deepseek.com (peak list prices; off-peak is 50% lower)
	("deepseek-flash", [0.3, 0.006, 0.3, 0.3, 1.2]),
	("deepseek-v4-pro", [1.32, 0.044, 1.32, 1.32, 3.96]),
];

/// Dollars per web search, which only Claude's API bills on its own.
const SEARCH: f64 = 0.01;

/// A model's name without the context suffix (`[1m]`), effort (`-xhigh`) or date (`-20251001`) some apps append.
fn base(model: &str) -> &str {
	let model = model.split('[').next().unwrap_or(model);
	let Some((name, end)) = model.rsplit_once('-') else {
		return model;
	};
	let effort = matches!(end, "low" | "medium" | "high" | "xhigh" | "max");
	let date = end.len() == 8 && end.bytes().all(|b| b.is_ascii_digit());
	if effort || date { name } else { model }
}

fn find(model: &str, own: &BTreeMap<String, Price>) -> Option<Price> {
	let name = base(model);
	own.get(model)
		.or_else(|| own.get(name))
		.or_else(|| LIST.iter().find(|(m, _)| *m == name).map(|(_, p)| p))
		.copied()
}

/// Works out each row's list price; tokens of a model without one are counted as unpriced.
pub fn fill(rows: &mut [Row], own: &BTreeMap<String, Price>) {
	for r in rows {
		let Some([input, read, write, write_1h, output]) = find(&r.model, own) else {
			// Only Ollama's names have a tag after a colon; what runs here has no price.
			if !r.model.contains(':') {
				r.unpriced = r.input + r.output;
			}
			continue;
		};
		let fresh = r.input.saturating_sub(r.cached + r.cache_write);
		let short = r.cache_write.saturating_sub(r.cache_write_1h);
		r.cost = (fresh as f64 * input
			+ r.cached as f64 * read
			+ short as f64 * write
			+ r.cache_write_1h as f64 * write_1h
			+ r.output as f64 * output)
			/ 1e6
			+ r.searches as f64 * SEARCH;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn each_kind_of_token_has_its_price() {
		let row = |model: &str| Row {
			model: model.into(),
			input: 10_000_000,
			cached: 6_000_000,
			cache_write: 3_000_000,
			cache_write_1h: 1_000_000,
			output: 1_000_000,
			searches: 100,
			..Default::default()
		};
		let mut rows = [
			row("claude-opus-5-6"),
			row("claude-opus-5-5-high"),
			row("claude-opus-5-9"),
			row("house-model"),
		];
		fill(
			&mut rows,
			&BTreeMap::from([("house-model".into(), [1.0, 0.0, 0.0, 0.0, 0.0])]),
		);
		// 1M fresh, 6M read, 2M written for 5 minutes, 1M for an hour, 1M out, 100 searches.
		let opus = 4.0 + 1.2 + 10.0 + 8.0 + 20.0 + 1.0;
		assert!((rows[0].cost - opus).abs() < 1e-9 && (rows[1].cost - opus).abs() < 1e-9);
		// A model that is not listed is never guessed from a similar name.
		assert_eq!((rows[2].cost, rows[2].unpriced), (0.0, 11_000_000));
		assert!((rows[3].cost - 2.0).abs() < 1e-9);
	}
}
