//! Suggestions from the words of open files and a language's keywords.

use std::collections::HashMap;
use std::sync::Arc;

use crate::language::Language;

/// The words of one text.
#[derive(Debug, Default)]
pub struct WordIndex {
    /// word -> how often, and where first
    words: HashMap<Box<str>, (u32, usize)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub text: String,
    pub keyword: bool,
}

/// How many suggestions are offered.
const LIMIT: usize = 50;

/// How long a word may be, in characters.
const LENGTHS: std::ops::RangeInclusive<usize> = 3..=80;

fn starts_a_word(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

pub fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

impl WordIndex {
    pub fn of(text: &str) -> Self {
        let mut words: HashMap<Box<str>, (u32, usize)> = HashMap::new();
        let mut at = 0;
        // Whole runs, so that `1abc` gives no `abc`.
        for run in text.split(|c| !is_word(c)) {
            if run.starts_with(starts_a_word) && LENGTHS.contains(&run.chars().count()) {
                match words.get_mut(run) {
                    Some(seen) => seen.0 += 1,
                    None => {
                        words.insert(run.into(), (1, at));
                    }
                }
            }
            // Where the next run starts; a separator may be several bytes.
            at += run.len();
            at += text[at..].chars().next().map_or(0, char::len_utf8);
        }
        Self { words }
    }

    /// How often `word` is in the text.
    pub fn count(&self, word: &str) -> u32 {
        self.words.get(word).map_or(0, |seen| seen.0)
    }
}

/// 0 for a prefix in the same case, 1 in any case, 2 for the letters in order.
fn rank(word: &str, prefix: &str, lower: &str) -> Option<u8> {
    if word.starts_with(prefix) {
        return Some(0);
    }
    let mut letters = word.chars().flat_map(char::to_lowercase).peekable();
    let mut wanted = lower.chars();
    let mut rank = 1;
    let mut next = wanted.next();
    while let Some(want) = next {
        // A letter skipped means it is no prefix any more.
        match letters.next() {
            Some(c) if c == want => next = wanted.next(),
            Some(_) => rank = 2,
            None => return None,
        }
    }
    Some(rank)
}

/// Exact-case prefix, then any-case prefix, then letters in order; within each,
/// keywords and words of this file before words of other files; then shorter first.
pub fn suggest(
    prefix: &str,
    lang: &Language,
    here: &WordIndex,
    others: &[Arc<WordIndex>],
) -> Vec<Suggestion> {
    let lower: String = prefix.chars().flat_map(char::to_lowercase).collect();
    // (match, other file, length, first position, word), and whether a keyword.
    let mut found: HashMap<&str, (u8, bool, usize, usize, bool)> = HashMap::new();
    let mut offer = |word, elsewhere: bool, at: usize, keyword: bool| {
        if let Some(rank) = rank(word, prefix, &lower) {
            found
                .entry(word)
                .or_insert((rank, elsewhere, word.chars().count(), at, keyword));
        }
    };
    for keyword in lang.keywords {
        offer(keyword, false, 0, true);
    }
    for (word, &(count, at)) in &here.words {
        // Met once, and it is what is being typed.
        let typed = count == 1 && &**word == prefix;
        if !typed {
            offer(word, false, at, false);
        }
    }
    for other in others {
        for word in other.words.keys() {
            offer(word, true, 0, false);
        }
    }
    let mut all: Vec<_> = found.into_iter().collect();
    all.sort_unstable_by(|(a, x), (b, y)| (x, a).cmp(&(y, b)));
    all.truncate(LIMIT);
    all.into_iter()
        .map(|(word, (.., keyword))| Suggestion {
            text: word.to_string(),
            keyword,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Instant;

    use super::*;
    use crate::language::{PLAIN, detect};

    fn words(prefix: &str, here: &str, others: &[&str]) -> Vec<String> {
        let others: Vec<_> = others.iter().map(|t| Arc::new(WordIndex::of(t))).collect();
        suggest(prefix, &PLAIN, &WordIndex::of(here), &others)
            .into_iter()
            .map(|s| s.text)
            .collect()
    }

    #[test]
    fn the_order_is_by_match_then_file_then_length() {
        let here = "getClassName get_count Getter gXcXn";
        let others = ["getX gcnOther"];
        // Exact prefix (this file, then others; shorter first), then any case.
        assert_eq!(
            words("get", here, &others),
            ["get_count", "getClassName", "getX", "Getter"]
        );
        // Letters in order.
        assert_eq!(
            words("gcn", here, &others),
            ["gcnOther", "gXcXn", "get_count", "getClassName"]
        );
    }

    #[test]
    fn words_start_with_a_letter_and_are_3_to_80_long() {
        let long = "a".repeat(81);
        let here = format!("ab abc 1abc 12 x_y $var _é1 שלום {long}");
        let index = WordIndex::of(&here);
        for (word, count) in [
            ("ab", 0),
            ("abc", 1),
            ("x_y", 1),
            ("$var", 1),
            ("var", 0),
            ("_é1", 1),
            ("שלום", 1),
            (long.as_str(), 0),
        ] {
            assert_eq!(index.count(word), count, "{word}");
        }
        assert_eq!(words("של", &here, &[]), ["שלום"]);
    }

    #[test]
    fn a_php_variable_keeps_its_dollar() {
        let php = detect(Path::new("a.php"), "");
        let index = WordIndex::of("<?php $name = 1; namespace_x");
        let found = suggest("$na", php, &index, &[]);
        assert_eq!(found, [suggestion("$name", false)]);
    }

    fn suggestion(text: &str, keyword: bool) -> Suggestion {
        Suggestion {
            text: text.into(),
            keyword,
        }
    }

    #[test]
    fn keywords_of_the_language_are_offered_once() {
        let scala = detect(Path::new("a.scala"), "");
        let index = WordIndex::of("implicit implicitly_mine");
        assert_eq!(
            suggest("impli", scala, &index, &[]),
            [
                suggestion("implicit", true),
                suggestion("implicitly_mine", false)
            ]
        );
    }

    #[test]
    fn the_word_being_typed_is_offered_only_from_elsewhere() {
        assert!(words("thing", "thing", &[]).is_empty());
        assert_eq!(words("thing", "thing thing", &[]), ["thing"]);
        assert_eq!(words("thing", "thing", &["thing"]), ["thing"]);
        assert!(words("zz", "abc", &["def"]).is_empty());
    }

    #[test]
    fn at_most_50_the_best_ones() {
        let here: String = (0..80).map(|n| format!("word{n:02} ")).collect();
        let found = words("wo", &here, &[]);
        assert_eq!(found.len(), 50);
        assert_eq!(found[0], "word00");
        assert_eq!(found[49], "word49");
        // With nothing typed, everything matches.
        assert_eq!(words("", &here, &[]).len(), 50);
    }

    #[test]
    fn a_megabyte_is_indexed_quickly() {
        let line = "let some_value = other.method_name(argument, 42); // é\n";
        let text = line.repeat((1 << 20) / line.len() + 1);
        let started = Instant::now();
        let index = WordIndex::of(&text);
        let taken = started.elapsed();
        assert!(index.count("method_name") > 1_000);
        if !cfg!(debug_assertions) {
            assert!(taken.as_millis() < 50, "{taken:?}");
        }
    }
}
