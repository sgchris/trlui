//! Auto-title for a session's first prompt (Spec §6.1).

const MAX_CHARS: usize = 45;

pub fn extract_auto_title(prompt: &str) -> String {
    let line = prompt
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    let stripped = strip_markdown(line);
    let collapsed = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    cut_on_word_boundary(&collapsed)
}

fn strip_markdown(line: &str) -> String {
    let mut s = line.trim_start();
    // Leading block markers: headings, quotes, bullets, numbered lists.
    loop {
        let before = s;
        s = s.trim_start_matches(['#', '>']).trim_start();
        for marker in ["- ", "* ", "+ "] {
            if let Some(rest) = s.strip_prefix(marker) {
                s = rest.trim_start();
            }
        }
        let digits = s.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && s[digits..].starts_with(". ") {
            s = s[digits + 2..].trim_start();
        }
        if s == before {
            break;
        }
    }
    let linked = replace_links(s);
    let chars: Vec<char> = linked.chars().collect();
    let mut out = String::with_capacity(linked.len());
    for (i, &c) in chars.iter().enumerate() {
        match c {
            '*' | '`' => {}
            // Emphasis underscores only; keep snake_case intact.
            '_' => {
                let prev = i.checked_sub(1).map(|p| chars[p]);
                let next = chars.get(i + 1).copied();
                let inner = prev.is_some_and(char::is_alphanumeric)
                    && next.is_some_and(char::is_alphanumeric);
                if inner {
                    out.push(c);
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// `[text](url)` -> `text`.
fn replace_links(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let link = after.find("](").and_then(|close| {
            let url_part = &after[close + 2..];
            url_part
                .find(')')
                .map(|end| (&after[..close], close + 2 + end + 1))
        });
        match link {
            Some((text, consumed)) if !text.contains('[') => {
                out.push_str(&rest[..open]);
                out.push_str(text);
                rest = &after[consumed..];
            }
            _ => {
                out.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn cut_on_word_boundary(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= MAX_CHARS {
        return s.to_string();
    }
    let head = &chars[..MAX_CHARS];
    let cut = if chars[MAX_CHARS].is_whitespace() {
        MAX_CHARS
    } else {
        head.iter()
            .rposition(|c| c.is_whitespace())
            .filter(|&i| i > 0)
            .unwrap_or(MAX_CHARS)
    };
    let mut out: String = chars[..cut].iter().collect();
    out.truncate(out.trim_end().len());
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_non_empty_line() {
        assert_eq!(extract_auto_title("\n\n  \nFix the bug\nmore"), "Fix the bug");
        assert_eq!(extract_auto_title(""), "");
    }

    #[test]
    fn strips_markdown() {
        assert_eq!(extract_auto_title("# Heading here"), "Heading here");
        assert_eq!(extract_auto_title("> quoted *text*"), "quoted text");
        assert_eq!(extract_auto_title("- item one"), "item one");
        assert_eq!(extract_auto_title("* item two"), "item two");
        assert_eq!(extract_auto_title("12. numbered item"), "numbered item");
        assert_eq!(extract_auto_title("Use `cargo test` now"), "Use cargo test now");
        assert_eq!(extract_auto_title("__bold__ and _it_"), "bold and it");
        assert_eq!(
            extract_auto_title("See [the docs](https://x.y/z) please"),
            "See the docs please"
        );
        assert_eq!(extract_auto_title("rename my_var_name"), "rename my_var_name");
    }

    #[test]
    fn collapses_whitespace() {
        assert_eq!(extract_auto_title("  a \t b   c  "), "a b c");
    }

    #[test]
    fn cuts_on_word_boundary() {
        let t = extract_auto_title("the quick brown fox jumps over the lazy dog again and again");
        assert_eq!(t, "the quick brown fox jumps over the lazy dog…");
        assert!(t.chars().count() <= 46);
    }

    #[test]
    fn exact_fit_is_untouched() {
        let s = "a".repeat(45);
        assert_eq!(extract_auto_title(&s), s);
        // 45 chars followed by a space and more: cut at the boundary.
        let s = format!("{} tail", "a".repeat(45));
        assert_eq!(extract_auto_title(&s), format!("{}…", "a".repeat(45)));
    }

    #[test]
    fn single_long_token_is_hard_cut() {
        let t = extract_auto_title(&"x".repeat(100));
        assert_eq!(t, format!("{}…", "x".repeat(45)));
    }

    #[test]
    fn multibyte_safe() {
        let t = extract_auto_title(&"é".repeat(60));
        assert_eq!(t.chars().count(), 46);
    }
}
