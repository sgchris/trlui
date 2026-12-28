//! File name → language, comment markers and keywords.

use std::path::Path;

mod words;

use words::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Language {
    /// Shown in the status bar: "C++".
    pub name: &'static str,
    /// The editor component's name: "cpp"; "text" when there is none.
    pub grammar: &'static str,
    pub line_comment: Option<&'static str>,
    pub block_comment: Option<(&'static str, &'static str)>,
    pub keywords: &'static [&'static str],
}

pub const PLAIN: Language = Language {
    name: "Plain text",
    grammar: "text",
    line_comment: None,
    block_comment: None,
    keywords: &[],
};

/// By full name (`Makefile`, `CMakeLists.txt`, `.bashrc`), then extension, then a `#!` line.
pub fn detect(path: &Path, first_line: &str) -> &'static Language {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if let Some(language) = by_name(&name) {
        return language;
    }
    let extension = path.extension().and_then(|e| e.to_str());
    // `.H` and `.C` are C++, so the case counts before it is ignored.
    extension
        .and_then(|e| by_extension(e).or_else(|| by_extension(&e.to_ascii_lowercase())))
        .or_else(|| by_shebang(first_line))
        .unwrap_or(&PLAIN)
}

fn by_name(name: &str) -> Option<&'static Language> {
    Some(match name {
        "Makefile" | "makefile" | "GNUmakefile" => &MAKEFILE,
        "CMakeLists.txt" => &CMAKE,
        ".bashrc" | ".bash_profile" | ".bash_aliases" | ".bash_logout" | ".profile" | ".zshrc"
        | ".zshenv" | ".zprofile" => &SHELL_LANG,
        "Gemfile" | "Rakefile" => &RUBY,
        "Cargo.lock" => &TOML,
        "Dockerfile" | "Containerfile" | ".gitignore" | ".dockerignore" | ".gitattributes"
        | ".env" | ".editorconfig" => &HASH_PLAIN,
        _ => return None,
    })
}

fn by_extension(extension: &str) -> Option<&'static Language> {
    Some(match extension {
        "sh" | "bash" | "zsh" => &SHELL_LANG,
        "c" | "h" => &C_LANG,
        "C" | "H" | "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" | "ipp" => &CPP,
        "cs" => &CSHARP,
        "cmake" => &CMAKE,
        "css" => &CSS,
        "scss" => &SCSS,
        "diff" | "patch" => &DIFF,
        "ex" | "exs" => &ELIXIR,
        "go" => &GO,
        "html" | "htm" => &HTML,
        "java" => &JAVA,
        "js" | "jsx" | "mjs" | "cjs" => &JAVASCRIPT,
        "json" | "jsonc" => &JSON,
        "kt" | "kts" => &KOTLIN,
        "lua" => &LUA,
        "mk" => &MAKEFILE,
        "md" | "markdown" => &MARKDOWN,
        "php" | "phtml" => &PHP,
        "proto" => &PROTOBUF,
        "py" | "pyi" | "pyw" => &PYTHON,
        "rb" => &RUBY,
        "rs" => &RUST,
        "scala" | "sc" | "sbt" => &SCALA,
        "sql" => &SQL,
        "swift" => &SWIFT,
        "toml" => &TOML,
        "ts" | "mts" | "cts" => &TYPESCRIPT,
        "tsx" => &TSX,
        "yaml" | "yml" => &YAML,
        "zig" => &ZIG,
        _ => return None,
    })
}

/// `#!/bin/sh`, `#!/usr/bin/env -S node --flag`.
fn by_shebang(line: &str) -> Option<&'static Language> {
    let mut words = line.strip_prefix("#!")?.split_whitespace();
    let mut program = words.next()?.rsplit('/').next()?;
    if program == "env" {
        program = words.find(|w| !w.starts_with('-') && !w.contains('='))?;
    }
    // `python3.12` is Python.
    Some(
        match program.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.') {
            "sh" | "bash" | "zsh" | "dash" => &SHELL_LANG,
            "python" => &PYTHON,
            "node" | "nodejs" => &JAVASCRIPT,
            "ruby" => &RUBY,
            "php" => &PHP,
            "lua" => &LUA,
            "scala" => &SCALA,
            _ => return None,
        },
    )
}

const SHELL_LANG: Language = Language {
    name: "Shell",
    grammar: "bash",
    line_comment: Some("#"),
    block_comment: None,
    keywords: SHELL_WORDS,
};

const C_LANG: Language = Language {
    name: "C",
    grammar: "c",
    line_comment: Some("//"),
    block_comment: Some(("/*", "*/")),
    keywords: C_WORDS,
};

const CPP: Language = Language {
    name: "C++",
    grammar: "cpp",
    line_comment: Some("//"),
    block_comment: Some(("/*", "*/")),
    keywords: CPP_WORDS,
};

const CSHARP: Language = Language {
    name: "C#",
    grammar: "csharp",
    line_comment: Some("//"),
    block_comment: Some(("/*", "*/")),
    keywords: CSHARP_WORDS,
};

const CMAKE: Language = Language {
    name: "CMake",
    grammar: "cmake",
    line_comment: Some("#"),
    block_comment: Some(("#[[", "]]")),
    keywords: CMAKE_WORDS,
};

const CSS: Language = Language {
    name: "CSS",
    grammar: "css",
    line_comment: None,
    block_comment: Some(("/*", "*/")),
    keywords: &[],
};

const SCSS: Language = Language {
    name: "SCSS",
    grammar: "css",
    line_comment: Some("//"),
    block_comment: Some(("/*", "*/")),
    keywords: &[],
};

const DIFF: Language = Language {
    name: "Diff",
    grammar: "diff",
    line_comment: None,
    block_comment: None,
    keywords: &[],
};

const ELIXIR: Language = Language {
    name: "Elixir",
    grammar: "elixir",
    line_comment: Some("#"),
    block_comment: None,
    keywords: ELIXIR_WORDS,
};

const GO: Language = Language {
    name: "Go",
    grammar: "go",
    line_comment: Some("//"),
    block_comment: Some(("/*", "*/")),
    keywords: GO_WORDS,
};

const HTML: Language = Language {
    name: "HTML",
    grammar: "html",
    line_comment: None,
    block_comment: Some(("<!--", "-->")),
    keywords: &[],
};

const JAVA: Language = Language {
    name: "Java",
    grammar: "java",
    line_comment: Some("//"),
    block_comment: Some(("/*", "*/")),
    keywords: JAVA_WORDS,
};

const JAVASCRIPT: Language = Language {
    name: "JavaScript",
    grammar: "javascript",
    line_comment: Some("//"),
    block_comment: Some(("/*", "*/")),
    keywords: JAVASCRIPT_WORDS,
};

const JSON: Language = Language {
    name: "JSON",
    grammar: "json",
    line_comment: None,
    block_comment: None,
    keywords: &[],
};

const KOTLIN: Language = Language {
    name: "Kotlin",
    grammar: "kotlin",
    line_comment: Some("//"),
    block_comment: Some(("/*", "*/")),
    keywords: KOTLIN_WORDS,
};

const LUA: Language = Language {
    name: "Lua",
    grammar: "lua",
    line_comment: Some("--"),
    block_comment: Some(("--[[", "]]")),
    keywords: LUA_WORDS,
};

const MAKEFILE: Language = Language {
    name: "Makefile",
    grammar: "make",
    line_comment: Some("#"),
    block_comment: None,
    keywords: &[],
};

const MARKDOWN: Language = Language {
    name: "Markdown",
    grammar: "markdown",
    line_comment: None,
    block_comment: Some(("<!--", "-->")),
    keywords: &[],
};

const PHP: Language = Language {
    name: "PHP",
    grammar: "php",
    line_comment: Some("//"),
    block_comment: Some(("/*", "*/")),
    keywords: PHP_WORDS,
};

const PROTOBUF: Language = Language {
    name: "Protobuf",
    grammar: "proto",
    line_comment: Some("//"),
    block_comment: Some(("/*", "*/")),
    keywords: PROTO_WORDS,
};

const PYTHON: Language = Language {
    name: "Python",
    grammar: "python",
    line_comment: Some("#"),
    block_comment: None,
    keywords: PYTHON_WORDS,
};

const RUBY: Language = Language {
    name: "Ruby",
    grammar: "ruby",
    line_comment: Some("#"),
    block_comment: Some(("=begin", "=end")),
    keywords: RUBY_WORDS,
};

const RUST: Language = Language {
    name: "Rust",
    grammar: "rust",
    line_comment: Some("//"),
    block_comment: Some(("/*", "*/")),
    keywords: RUST_WORDS,
};

const SCALA: Language = Language {
    name: "Scala",
    grammar: "scala",
    line_comment: Some("//"),
    block_comment: Some(("/*", "*/")),
    keywords: SCALA_WORDS,
};

const SQL: Language = Language {
    name: "SQL",
    grammar: "sql",
    line_comment: Some("--"),
    block_comment: Some(("/*", "*/")),
    keywords: SQL_WORDS,
};

const SWIFT: Language = Language {
    name: "Swift",
    grammar: "swift",
    line_comment: Some("//"),
    block_comment: Some(("/*", "*/")),
    keywords: SWIFT_WORDS,
};

const TOML: Language = Language {
    name: "TOML",
    grammar: "toml",
    line_comment: Some("#"),
    block_comment: None,
    keywords: &[],
};

const TYPESCRIPT: Language = Language {
    name: "TypeScript",
    grammar: "typescript",
    line_comment: Some("//"),
    block_comment: Some(("/*", "*/")),
    keywords: TYPESCRIPT_WORDS,
};

const TSX: Language = Language {
    name: "TSX",
    grammar: "tsx",
    line_comment: Some("//"),
    block_comment: Some(("/*", "*/")),
    keywords: TYPESCRIPT_WORDS,
};

const YAML: Language = Language {
    name: "YAML",
    grammar: "yaml",
    line_comment: Some("#"),
    block_comment: None,
    keywords: &[],
};

const ZIG: Language = Language {
    name: "Zig",
    grammar: "zig",
    line_comment: Some("//"),
    block_comment: None,
    keywords: ZIG_WORDS,
};

/// Plain text whose comments start with `#`: Dockerfiles, ignore files and the like.
const HASH_PLAIN: Language = Language {
    line_comment: Some("#"),
    ..PLAIN
};

#[cfg(test)]
mod tests;
