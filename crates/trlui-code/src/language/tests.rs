use super::*;

fn of(file: &str, first_line: &str) -> (&'static str, &'static str) {
    let language = detect(Path::new(file), first_line);
    (language.name, language.grammar)
}

#[test]
fn file_names_give_languages() {
    let table: &[(&str, &str, &str)] = &[
        ("a.sh", "Shell", "bash"),
        ("a.bash", "Shell", "bash"),
        (".bashrc", "Shell", "bash"),
        (".zshrc", "Shell", "bash"),
        ("a.c", "C", "c"),
        ("a.h", "C", "c"),
        ("a.H", "C++", "cpp"),
        ("a.C", "C++", "cpp"),
        ("a.cpp", "C++", "cpp"),
        ("a.cc", "C++", "cpp"),
        ("a.hpp", "C++", "cpp"),
        ("a.cs", "C#", "csharp"),
        ("CMakeLists.txt", "CMake", "cmake"),
        ("a.cmake", "CMake", "cmake"),
        ("a.css", "CSS", "css"),
        ("a.scss", "SCSS", "css"),
        ("a.diff", "Diff", "diff"),
        ("a.patch", "Diff", "diff"),
        ("a.ex", "Elixir", "elixir"),
        ("a.exs", "Elixir", "elixir"),
        ("a.go", "Go", "go"),
        ("a.html", "HTML", "html"),
        ("a.HTM", "HTML", "html"),
        ("a.java", "Java", "java"),
        ("a.js", "JavaScript", "javascript"),
        ("a.mjs", "JavaScript", "javascript"),
        ("a.jsx", "JavaScript", "javascript"),
        ("a.json", "JSON", "json"),
        ("a.kt", "Kotlin", "kotlin"),
        ("a.kts", "Kotlin", "kotlin"),
        ("a.lua", "Lua", "lua"),
        ("Makefile", "Makefile", "make"),
        ("GNUmakefile", "Makefile", "make"),
        ("a.mk", "Makefile", "make"),
        ("README.md", "Markdown", "markdown"),
        ("a.php", "PHP", "php"),
        ("a.phtml", "PHP", "php"),
        ("a.proto", "Protobuf", "proto"),
        ("a.py", "Python", "python"),
        ("a.PY", "Python", "python"),
        ("a.pyi", "Python", "python"),
        ("a.rb", "Ruby", "ruby"),
        ("Gemfile", "Ruby", "ruby"),
        ("Rakefile", "Ruby", "ruby"),
        ("a.rs", "Rust", "rust"),
        ("a.scala", "Scala", "scala"),
        ("build.sbt", "Scala", "scala"),
        ("a.sc", "Scala", "scala"),
        ("a.sql", "SQL", "sql"),
        ("a.swift", "Swift", "swift"),
        ("Cargo.toml", "TOML", "toml"),
        ("Cargo.lock", "TOML", "toml"),
        ("a.ts", "TypeScript", "typescript"),
        ("a.tsx", "TSX", "tsx"),
        ("a.yaml", "YAML", "yaml"),
        ("a.yml", "YAML", "yaml"),
        ("a.zig", "Zig", "zig"),
        ("Dockerfile", "Plain text", "text"),
        (".gitignore", "Plain text", "text"),
        ("a.txt", "Plain text", "text"),
        ("LICENSE", "Plain text", "text"),
        ("noext", "Plain text", "text"),
    ];
    assert!(table.len() >= 45);
    for &(file, name, grammar) in table {
        assert_eq!(of(file, ""), (name, grammar), "{file}");
        // A folder before the name changes nothing.
        assert_eq!(
            of(&format!("x.rs/{file}"), ""),
            (name, grammar),
            "x.rs/{file}"
        );
    }
}

#[test]
fn a_first_line_names_the_language_when_the_name_does_not() {
    for (line, name) in [
        ("#!/usr/bin/env python3", "Python"),
        ("#!/usr/bin/python3.12", "Python"),
        ("#!/bin/bash", "Shell"),
        ("#!/bin/sh -e", "Shell"),
        ("#!/usr/bin/env -S node --no-warnings", "JavaScript"),
        ("#! /usr/bin/env FOO=1 ruby", "Ruby"),
        ("#!/usr/bin/env lua\r", "Lua"),
        ("#!/usr/bin/env unknown", "Plain text"),
        ("#!", "Plain text"),
        ("# python", "Plain text"),
    ] {
        assert_eq!(of("run", line).0, name, "{line}");
    }
    assert_eq!(of("a.rs", "#!/usr/bin/env python3").0, "Rust");
}

#[test]
fn comment_markers() {
    let markers = |file| {
        let l = detect(Path::new(file), "");
        (l.line_comment, l.block_comment)
    };
    assert_eq!(markers("a.rs"), (Some("//"), Some(("/*", "*/"))));
    assert_eq!(markers("a.py"), (Some("#"), None));
    assert_eq!(markers("a.lua"), (Some("--"), Some(("--[[", "]]"))));
    assert_eq!(markers("a.sql"), (Some("--"), Some(("/*", "*/"))));
    assert_eq!(markers("a.html"), (None, Some(("<!--", "-->"))));
    assert_eq!(markers("a.css"), (None, Some(("/*", "*/"))));
    assert_eq!(markers("Dockerfile"), (Some("#"), None));
    assert_eq!(markers("a.txt"), (None, None));
    assert_eq!(markers("a.json"), (None, None));
}

#[test]
fn programming_languages_have_keywords() {
    for file in [
        "a.sh", "a.c", "a.cpp", "a.cs", "a.cmake", "a.ex", "a.go", "a.java", "a.js", "a.kt",
        "a.lua", "a.php", "a.proto", "a.py", "a.rb", "a.rs", "a.scala", "a.sql", "a.swift",
        "a.ts", "a.tsx", "a.zig",
    ] {
        let keywords = detect(Path::new(file), "").keywords;
        assert!(keywords.len() >= 10, "{file}");
        assert!(
            keywords.windows(2).all(|w| w[0] < w[1]),
            "{file}: unsorted or repeated"
        );
    }
}
