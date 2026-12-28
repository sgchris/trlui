use super::*;

fn write(root: &Path, path: &str, bytes: &[u8]) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn options(text: &str) -> SearchOptions {
    SearchOptions {
        text: text.into(),
        ..Default::default()
    }
}

fn matcher(text: &str) -> Matcher {
    Matcher::new(&options(text)).unwrap()
}

fn regex(text: &str) -> Matcher {
    let regex = true;
    Matcher::new(&SearchOptions {
        regex,
        ..options(text)
    })
    .unwrap()
}

fn run(
    root: &Path,
    m: &Matcher,
    open: &HashMap<PathBuf, String>,
) -> (Vec<FileMatches>, Option<SearchEvent>) {
    let (tx, rx) = smol::channel::unbounded();
    search(root, m, open, tx, Arc::default());
    let (mut files, mut done) = (Vec::new(), None);
    while let Ok(event) = rx.try_recv() {
        match event {
            SearchEvent::File(file) => files.push(file),
            other => done = Some(other),
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    (files, done)
}

/// The matched pieces of every file, as `name:line:piece`.
fn found(root: &Path, m: &Matcher) -> Vec<String> {
    let (files, _) = run(root, m, &HashMap::new());
    let mut out = Vec::new();
    for file in files {
        let name = file.path.strip_prefix(root).unwrap();
        let name = name.to_string_lossy().replace('\\', "/");
        for line in file.lines {
            for range in line.ranges {
                out.push(format!("{name}:{}:{}", line.line, &line.text[range]));
            }
        }
    }
    out
}

fn one(text: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.txt", text.as_bytes());
    dir
}

#[test]
fn case_counts_only_when_asked() {
    let dir = one("Load load\n");
    assert_eq!(
        found(dir.path(), &matcher("load")),
        ["a.txt:0:Load", "a.txt:0:load"]
    );
    let case = SearchOptions {
        case: true,
        ..options("load")
    };
    let m = Matcher::new(&case).unwrap();
    assert_eq!(found(dir.path(), &m), ["a.txt:0:load"]);
}

#[test]
fn a_whole_word_has_no_letters_beside_it() {
    let dir = one("café caf é éa a.b\n");
    let word = |text: &str| {
        let word = SearchOptions {
            word: true,
            ..options(text)
        };
        found(dir.path(), &Matcher::new(&word).unwrap()).len()
    };
    // `caf` in `café` is part of a word.
    assert_eq!(word("caf"), 1);
    assert_eq!(word("é"), 1);
    assert_eq!(word("a.b"), 1);
}

#[test]
fn a_pattern_is_literal_unless_it_is_a_regex() {
    let dir = one("a.c abc\n");
    assert_eq!(found(dir.path(), &matcher("a.c")), ["a.txt:0:a.c"]);
    assert_eq!(found(dir.path(), &regex("a.c")).len(), 2);
}

#[test]
fn a_bad_pattern_says_why() {
    let bad = |text: &str, regex: bool| {
        Matcher::new(&SearchOptions {
            regex,
            ..options(text)
        })
        .map(|_| ())
        .unwrap_err()
    };
    assert!(bad("(", true).contains("unclosed"), "{}", bad("(", true));
    assert!(!bad("(", true).contains('\n'));
    assert!(bad(r"a\nb", true).contains("line break"));
    assert!(bad("a\nb", false).contains("line break"));
    assert!(!bad("", false).is_empty());
    // An escaped backslash before an `n` is no line break.
    assert!(
        Matcher::new(&SearchOptions {
            regex: true,
            ..options(r"a\\nb")
        })
        .is_ok()
    );
    assert!(Matcher::new(&options(r"a\nb")).is_ok());
    assert!(
        Matcher::new(&SearchOptions {
            include: "[".into(),
            ..options("a")
        })
        .is_err()
    );
}

#[test]
fn globs_choose_the_files() {
    let dir = tempfile::tempdir().unwrap();
    for file in ["a.rs", "a.txt", "src/b.rs", "src/b.txt", "doc/c.txt"] {
        write(dir.path(), file, b"x\n");
    }
    let files = |include: &str, exclude: &str| {
        let m = Matcher::new(&SearchOptions {
            include: include.into(),
            exclude: exclude.into(),
            ..options("x")
        })
        .unwrap();
        found(dir.path(), &m)
            .iter()
            .map(|f| f.split(':').next().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(files("*.rs,src/**", ""), ["a.rs", "src/b.rs", "src/b.txt"]);
    assert_eq!(files("", "*.txt"), ["a.rs", "src/b.rs"]);
    // A folder's name stands for what it holds.
    assert_eq!(files("src", ""), ["src/b.rs", "src/b.txt"]);
    assert_eq!(files("*.rs", "src/"), ["a.rs"]);
}

#[test]
fn ignored_binary_and_large_files_are_left_out() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), ".gitignore", b"skip\n");
    write(dir.path(), "skip", b"needle");
    write(dir.path(), ".git/x", b"needle");
    write(dir.path(), "bin", b"needle\0");
    write(dir.path(), "latin", b"needle \xff");
    let large = "needle\n".repeat(SEARCH_LIMIT as usize / 7 + 1);
    write(dir.path(), "large", large.as_bytes());
    write(dir.path(), ".hidden", b"needle");
    assert_eq!(found(dir.path(), &matcher("needle")), [".hidden:0:needle"]);
}

#[test]
fn lines_have_no_cr_and_positions_agree_with_the_editor() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "a.txt",
        b"\xef\xbb\xbfone\r\ntwo two\r\n\r\ntwo\r\n",
    );
    let (files, done) = run(dir.path(), &regex("two$"), &HashMap::new());
    let loaded = file::load(&dir.path().join("a.txt")).unwrap();
    assert_eq!(files[0].stamp, loaded.stamp);
    let lines = &files[0].lines;
    assert_eq!(lines.iter().map(|l| l.line).collect::<Vec<_>>(), [1, 3]);
    for line in lines {
        assert!(!line.text.contains('\r'));
        for r in &line.ranges {
            let at = line.start + r.start..line.start + r.end;
            assert_eq!(&loaded.text[at], "two");
        }
    }
    assert_eq!(
        done,
        Some(SearchEvent::Done {
            files: 1,
            matches: 2,
            cut: false
        })
    );
}

#[test]
fn a_very_long_line_is_cut_around_the_first_match() {
    let text = format!("{}needle{}needle", "é".repeat(5000), "é".repeat(5000));
    let dir = one(&text);
    let (files, _) = run(dir.path(), &matcher("needle"), &HashMap::new());
    let line = &files[0].lines[0];
    assert_eq!(line.text.chars().count(), 300);
    assert_eq!(&line.text[line.ranges[0].clone()], "needle");
    assert_eq!(line.ranges.len(), 2);
    assert!(line.ranges[1].start > line.text.len());
    for r in &line.ranges {
        assert_eq!(&text[line.start + r.start..line.start + r.end], "needle");
    }
}

#[test]
fn unsaved_text_is_searched_instead_of_the_disk() {
    let dir = one("on disk\n");
    let path = dir.path().join("a.txt");
    let open = HashMap::from([(path, "in the editor\n".to_string())]);
    let (files, _) = run(dir.path(), &matcher("editor"), &open);
    assert_eq!(files[0].stamp, UNSAVED);
    assert_eq!(files[0].lines[0].text, "in the editor");
    assert!(run(dir.path(), &matcher("disk"), &open).0.is_empty());
}

#[test]
fn empty_matches_are_not_listed() {
    let dir = one("ab\nxx\n");
    assert_eq!(found(dir.path(), &regex("x*")), ["a.txt:1:xx"]);
}

#[test]
fn a_cancelled_search_says_nothing_more() {
    let dir = one("x\n");
    let (tx, rx) = smol::channel::unbounded();
    let cancel = Arc::new(AtomicBool::new(true));
    search(dir.path(), &matcher("x"), &HashMap::new(), tx, cancel);
    assert!(rx.try_recv().is_err());
}

#[test]
fn a_search_stops_at_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    for n in 0..3 {
        write(dir.path(), &format!("{n}"), "x\n".repeat(4_000).as_bytes());
    }
    let (files, done) = run(dir.path(), &matcher("x"), &HashMap::new());
    let listed: usize = files
        .iter()
        .flat_map(|f| &f.lines)
        .map(|l| l.ranges.len())
        .sum();
    assert_eq!(listed, MAX_MATCHES);
    assert!(matches!(
        done,
        Some(SearchEvent::Done {
            matches: MAX_MATCHES,
            cut: true,
            ..
        })
    ));
}

fn edited(text: &str, m: &Matcher, with: &str) -> String {
    apply(text, &replace_edits(text, m, with)).0
}

#[test]
fn a_dollar_is_a_group_only_with_a_regex() {
    let m = regex(r"(\w+)=(\w+)");
    assert_eq!(edited("a=b", &m, "$2=$1"), "b=a");
    assert_eq!(edited("a=b", &m, "$1x ${2}y $$"), "ax by $");
    assert_eq!(edited("a=b", &matcher("a=b"), "$1"), "$1");
    assert_eq!(edited("xx", &regex("x*"), "y"), "y");
    assert_eq!(edited("ab", &regex("x*"), "y"), "ab");
    assert_eq!(edited("a\r\nb\r\n", &regex("$|a"), "z"), "z\r\nb\r\n");
}

#[test]
fn edits_can_be_kept_to_some_lines_and_undone() {
    let text = "x one\nx two\nx three\n";
    let edits = replace_edits(text, &matcher("x"), "long");
    let edits = on_lines(text, edits, &BTreeSet::from([0, 2]));
    let (new, back) = apply(text, &edits);
    assert_eq!(new, "long one\nx two\nlong three\n");
    assert_eq!(apply(&new, &back).0, text);
}

fn chosen(root: &Path, m: &Matcher) -> Vec<Chosen> {
    run(root, m, &HashMap::new())
        .0
        .into_iter()
        .map(|file| Chosen {
            lines: file.lines.iter().map(|l| l.line).collect(),
            stamp: file.stamp,
            path: file.path,
        })
        .collect()
}

fn skipped(root: &Path, report: &[(PathBuf, String)]) -> Vec<String> {
    let mut names: Vec<String> = report
        .iter()
        .map(|(path, why)| {
            let name = path.strip_prefix(root).unwrap().to_string_lossy();
            format!("{name}: {why}")
        })
        .collect();
    names.sort();
    names
}

#[test]
fn a_crlf_file_with_a_bom_changes_only_at_the_matches() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    write(dir.path(), "a.txt", b"\xef\xbb\xbfold\r\n\tkeep \r\nold");
    let m = matcher("old");
    let files = chosen(dir.path(), &m);
    let report = replace_on_disk(&files, &m, "new");
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    assert_eq!(
        fs::read(&path).unwrap(),
        b"\xef\xbb\xbfnew\r\n\tkeep \r\nnew"
    );
    assert!(undo_replace(&report.done).is_empty());
    assert_eq!(
        fs::read(&path).unwrap(),
        b"\xef\xbb\xbfold\r\n\tkeep \r\nold"
    );
}

#[test]
fn only_the_chosen_lines_are_replaced() {
    let dir = one("old\nold\n");
    let m = matcher("old");
    let mut files = chosen(dir.path(), &m);
    files[0].lines = BTreeSet::from([1]);
    replace_on_disk(&files, &m, "new");
    let text = fs::read_to_string(dir.path().join("a.txt")).unwrap();
    assert_eq!(text, "old\nnew\n");
}

#[test]
fn a_file_changed_or_read_only_is_left_and_named() {
    let dir = tempfile::tempdir().unwrap();
    for file in ["changed", "locked", "fine"] {
        write(dir.path(), file, b"old\n");
    }
    let m = matcher("old");
    let files = chosen(dir.path(), &m);
    write(dir.path(), "changed", b"old!\n");
    let locked = dir.path().join("locked");
    let was = fs::metadata(&locked).unwrap().permissions();
    let mut read_only = was.clone();
    read_only.set_readonly(true);
    fs::set_permissions(&locked, read_only).unwrap();
    let report = replace_on_disk(&files, &m, "new");
    fs::set_permissions(&locked, was).unwrap();
    assert_eq!(
        skipped(dir.path(), &report.skipped),
        [
            "changed: it changed since the search",
            "locked: it is read-only"
        ]
    );
    assert_eq!(report.done.len(), 1);
    assert_eq!(fs::read(&locked).unwrap(), b"old\n");
    assert_eq!(fs::read(dir.path().join("fine")).unwrap(), b"new\n");
    assert_eq!(fs::read(dir.path().join("changed")).unwrap(), b"old!\n");
}

#[test]
fn undo_leaves_a_file_edited_since() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a", b"old\n");
    write(dir.path(), "b", b"old\n");
    let m = matcher("old");
    let report = replace_on_disk(&chosen(dir.path(), &m), &m, "new");
    write(dir.path(), "b", b"new and more\n");
    assert_eq!(
        skipped(dir.path(), &undo_replace(&report.done)),
        ["b: it changed since the replacement"]
    );
    assert_eq!(fs::read(dir.path().join("a")).unwrap(), b"old\n");
    assert_eq!(fs::read(dir.path().join("b")).unwrap(), b"new and more\n");
}

#[test]
fn above_50_mb_nothing_is_kept_to_undo() {
    let file = |len| Chosen {
        path: "a".into(),
        stamp: Stamp { len, hash: 0 },
        lines: BTreeSet::new(),
    };
    assert!(can_undo(&[file(UNDO_LIMIT)]));
    assert!(!can_undo(&[file(UNDO_LIMIT), file(1)]));
    let report = [Replaced {
        path: "a".into(),
        before: Vec::new(),
        after: UNSAVED,
    }];
    assert_eq!(undo_replace(&report).len(), 1);
}

#[test]
#[ignore = "a benchmark; run in release"]
fn bench_first_results_in_50_000_files() {
    let dir = tempfile::tempdir().unwrap();
    let body = "fn main() {\n    let value = compute(1, 2);\n}\n".repeat(40);
    for n in 0..50_000 {
        // About one file in a hundred holds what is looked for, in every folder.
        let end = if n % 97 == 0 { "// needle\n" } else { "" };
        let path = format!("p{}/m{}/f{n}.rs", n % 20, n % 250);
        write(dir.path(), &path, format!("{body}{end}").as_bytes());
    }
    let started = std::time::Instant::now();
    let files = index::build(dir.path(), &AtomicBool::new(false)).files.len();
    println!("indexed {files} files: {:?}", started.elapsed());
    let root = dir.path().to_path_buf();
    let (tx, rx) = smol::channel::unbounded();
    let m = matcher("needle");
    let started = std::time::Instant::now();
    let walk = std::thread::spawn(move || {
        search(&root, &m, &HashMap::new(), tx, Arc::default());
    });
    rx.recv_blocking().unwrap();
    let first = started.elapsed();
    walk.join().unwrap();
    println!("first result: {first:?}, all: {:?}", started.elapsed());
    assert!(first.as_millis() < 200, "{first:?}");
}

#[test]
fn one_file_with_more_than_the_limit_says_it_is_cut() {
    let dir = one(&"old\n".repeat(MAX_MATCHES + 2_000));
    let m = matcher("old");
    let (files, done) = run(dir.path(), &m, &HashMap::new());
    assert_eq!(count(&files[0].lines), MAX_MATCHES);
    assert!(matches!(done, Some(SearchEvent::Done { cut: true, .. })));
    let path = dir.path().join("a.txt");
    let (file, cut) = search_file(dir.path(), &path, &m, None).unwrap();
    assert_eq!((count(&file.lines), cut), (MAX_MATCHES, true));
}
