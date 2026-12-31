//! The pattern a search box stands for, with its case, word and regex switches.

use regex::{Regex, RegexBuilder};

/// The error is shown under the input.
pub fn pattern(text: &str, case: bool, word: bool, regex: bool) -> Result<Regex, String> {
    let mut pattern = if regex { text.to_string() } else { regex::escape(text) };
    if word {
        pattern = format!(r"\b{{start-half}}(?:{pattern})\b{{end-half}}");
    }
    RegexBuilder::new(&pattern)
        .case_insensitive(!case)
        .multi_line(true)
        .crlf(true)
        .build()
        .map_err(|e| {
            // The last line says what is wrong; the others draw where.
            let text = e.to_string();
            let last = text.lines().last().unwrap_or_default();
            last.trim_start_matches("error: ").to_string()
        })
}
