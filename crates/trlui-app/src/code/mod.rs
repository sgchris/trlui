//! The Code tab: everything it needs, and nothing from the other screens.

mod bars;
mod close_dialog;
mod completion;
mod document;
mod documents;
mod editor;
mod file_tabs;
mod grammars;
mod indexer;
mod marks;
mod name_input;
mod quick_open;
pub mod screen;
mod search_view;
mod state;
mod themes;
mod top_bar;
mod tree_view;
mod view;
pub mod worktrees;

/// The last part of a path, as it is shown.
fn name_of(path: &std::path::Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod bench_tests;
#[cfg(test)]
mod documents_tests;
#[cfg(test)]
mod editor_tests;
#[cfg(test)]
mod follow_tests;
#[cfg(test)]
mod look_tests;
#[cfg(test)]
mod quick_open_tests;
#[cfg(test)]
mod scenario_tests;
#[cfg(test)]
mod search_view_tests;
#[cfg(test)]
pub(crate) mod test_support;

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use gpui_component::Rope;
    use gpui_component::highlighter::{HighlightTheme, LanguageRegistry, SyntaxHighlighter};
    use trlui_code::language::detect;

    fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    /// Each use of `crate::ui` here must name only shared helpers.
    fn only_shared_ui(text: &str) -> bool {
        const SHARED: [&str; 7] = [
            "icon",
            "icon_button",
            "status_bar_shell",
            "status_item",
            "cut_text",
            "cut_styled",
            "line_commands",
        ];
        // Spelt in pieces, so that these tests don't name what they forbid.
        text.split(concat!("crate::", "ui::")).skip(1).all(|rest| {
            let names = match rest.strip_prefix('{') {
                Some(list) => list.split('}').next().unwrap_or(list),
                None => rest
                    .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .next()
                    .unwrap_or(rest),
            };
            names
                .split(',')
                .map(str::trim)
                .all(|n| n.is_empty() || SHARED.contains(&n))
        })
    }

    #[test]
    fn the_code_tab_stands_alone() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        rust_files(&src, &mut files);
        assert!(files.len() > 20, "found no sources");
        assert!(only_shared_ui(concat!(
            "use crate::",
            "ui::{icon, icon_button};"
        )));
        assert!(!only_shared_ui(concat!(
            "use crate::",
            "ui::modals::confirm;"
        )));
        for path in files {
            let name = path
                .strip_prefix(&src)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let text = std::fs::read_to_string(&path).unwrap();
            if name.starts_with("code/") {
                for banned in [
                    concat!("App", "State"),
                    concat!("crate::", "state"),
                    concat!("crate::", "database"),
                ] {
                    assert!(!text.contains(banned), "{name} uses {banned}");
                }
                assert!(only_shared_ui(&text), "{name} uses AI Sessions views");
            } else if name != "main.rs" {
                assert!(
                    !text.contains(concat!("crate::", "code")),
                    "{name} uses the Code tab"
                );
            }
        }
    }

    /// How many pieces of `text` get a colour.
    fn coloured(grammar: &str, text: &str) -> usize {
        let mut highlighter = SyntaxHighlighter::new(grammar);
        highlighter.update(None, &Rope::from(text), None);
        highlighter
            .styles(&(0..text.len()), &*HighlightTheme::default_light())
            .iter()
            .filter(|(_, style)| style.color.is_some())
            .count()
    }

    #[test]
    fn every_grammar_is_built_in() {
        let files = [
            "a.sh", "a.c", "a.cpp", "a.cs", "a.cmake", "a.css", "a.scss", "a.diff", "a.ex", "a.go",
            "a.html", "a.java", "a.js", "a.json", "a.kt", "a.lua", "Makefile", "a.md", "a.php",
            "a.proto", "a.py", "a.rb", "a.rs", "a.scala", "a.sql", "a.swift", "a.toml", "a.ts",
            "a.tsx", "a.yaml", "a.zig", "a.txt",
        ];
        let registered = LanguageRegistry::singleton().languages();
        for file in files {
            let grammar = detect(Path::new(file), "").grammar;
            // SQL is coloured by the database crate's own lexer.
            if grammar != "text" && grammar != "sql" {
                assert!(
                    registered.iter().any(|r| r == grammar),
                    "{file}: {grammar} is missing"
                );
            }
        }
    }

    #[test]
    fn line_comments_are_coloured() {
        super::grammars::install();
        let mut plain = Vec::new();
        for file in [
            "a.sh", "a.c", "a.cpp", "a.cs", "a.cmake", "a.ex", "a.go", "a.java", "a.js", "a.kt",
            "a.lua", "Makefile", "a.php", "a.proto", "a.py", "a.rb", "a.rs", "a.scala", "a.swift",
            "a.toml", "a.ts", "a.tsx", "a.yaml", "a.zig",
        ] {
            let language = detect(Path::new(file), "");
            let comment = format!("{} note", language.line_comment.unwrap());
            let open = if language.grammar == "php" {
                "<?php\n"
            } else {
                ""
            };
            let text = format!("{open}{comment}\n");
            let mut highlighter = SyntaxHighlighter::new(language.grammar);
            highlighter.update(None, &Rope::from(text.as_str()), None);
            let at = text.find(&comment).unwrap() + comment.len() - 1;
            let coloured = highlighter
                .styles(&(0..text.len()), &*HighlightTheme::default_light())
                .iter()
                .any(|(range, style)| range.contains(&at) && style.color.is_some());
            if !coloured {
                plain.push(file);
            }
        }
        assert!(plain.is_empty(), "comments without colour: {plain:?}");
    }

    #[test]
    fn samples_are_coloured() {
        let samples = [
            (
                "scala",
                "object A {\n  def f(x: Int): String = \"a\" // c\n}\n",
            ),
            ("php", "<?php\nfunction f($x) { return \"a\"; } // c\n"),
            ("python", "def f(x):\n    return \"a\"  # c\n"),
            (
                "go",
                "package a\nfunc f(x int) string { return \"a\" } // c\n",
            ),
            (
                "java",
                "class A { String f(int x) { return \"a\"; } } // c\n",
            ),
            (
                "make",
                "CC := gcc\n.PHONY: all clean\n\nall: main.o\n\t$(CC) -o app $^\n\n%.o: %.c\n\t$(CC) -c $< -o $@\n\nifeq ($(DEBUG),1)\nCFLAGS += -g\nendif\n\n# tidy\nclean:\n\trm -f *.o app\n",
            ),
        ];
        for (grammar, text) in samples {
            let pieces = coloured(grammar, text);
            assert!(pieces >= 4, "{grammar}: {pieces} coloured pieces");
        }
    }
}
