//! The speed targets that can be timed without a screen. Text is shaped by the
//! test platform, so painting is not in these numbers. Run in release:
//! `cargo test --release -p trlui-app code::bench -- --ignored --nocapture --test-threads=1`

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{
    AppContext as _, Context, Entity, IntoElement, Keystroke, ParentElement as _, Render,
    Styled as _, TestAppContext, VisualTestContext, Window, div, px, size,
};
use gpui_component::input::{Editor, EditorState};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
use trlui_code::tree::{Tree, read_dir};

use super::documents_tests;
use super::editor_tests::{Fixture, open};

/// 50,000 files in 500 folders, with 100 files at the top.
fn large_repository(root: &Path) {
    let body = "fn main() {\n    let value = compute(1, 2);\n}\n";
    fs::create_dir_all(root).unwrap();
    for i in 0..500 {
        let dir = root.join(format!("module_{i:03}"));
        fs::create_dir_all(&dir).unwrap();
        for j in 0..100 {
            fs::write(dir.join(format!("handler_{i:03}_{j:03}.rs")), body).unwrap();
        }
    }
    for j in 0..100 {
        fs::write(root.join(format!("top_{j:03}.rs")), body).unwrap();
    }
}

fn millis(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

fn frame(f: &mut Fixture) -> f64 {
    let started = Instant::now();
    f.cx.update(|window, cx| window.draw(cx).clear(cx));
    millis(started)
}

/// Memory in use, and the share of one core used since `system` last looked.
fn process(system: &mut System) -> (u64, f32) {
    let pid = sysinfo::get_current_pid().unwrap();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        ProcessRefreshKind::new().with_memory().with_cpu(),
    );
    let me = system.process(pid).unwrap();
    (me.memory(), me.cpu_usage())
}

fn summary(mut times: Vec<f64>) -> (f64, f64) {
    times.sort_by(f64::total_cmp);
    (times[times.len() / 2], times[times.len() - 1])
}

/// Sixty keys, each with the frame after it, without background work.
fn typing(f: &mut Fixture) -> (f64, f64) {
    let mut times = Vec::new();
    for _ in 0..60 {
        let started = Instant::now();
        f.cx.update(|window, cx| {
            window.dispatch_keystroke(Keystroke::parse("x").unwrap().with_simulated_ime(), cx);
            window.draw(cx).clear(cx);
        });
        times.push(millis(started));
        f.cx.run_until_parked();
    }
    summary(times)
}

struct Bare(Entity<EditorState>);

impl Render for Bare {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(Editor::new(&self.0))
    }
}

fn bare_typing(cx: &mut VisualTestContext, text: &str) -> (f64, f64) {
    let text = text.to_string();
    let mut built = None;
    let mut test = cx.cx.clone();
    let (_, cx) = test.add_window_view(|window, cx| {
        let state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("rust")
                .line_number(true)
                .soft_wrap(false)
                .searchable(true)
                .folding(true)
                .indent_guides(true)
                .auto_close(true)
                .default_value(text)
        });
        built = Some(state.clone());
        let bare = cx.new(|_| Bare(state));
        gpui_component::Root::new(bare, window, cx)
    });
    let state = built.unwrap();
    cx.simulate_resize(size(px(1280.), px(800.)));
    cx.update(|window, cx| {
        window.activate_window();
        state.update(cx, |s, cx| {
            s.set_selected_range(0..0, cx);
            s.focus(window, cx);
        });
    });
    cx.run_until_parked();
    let mut times = Vec::new();
    for _ in 0..60 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let started = Instant::now();
        cx.update(|window, cx| {
            window.dispatch_keystroke(Keystroke::parse("x").unwrap().with_simulated_ime(), cx);
            window.draw(cx).clear(cx);
        });
        times.push(millis(started));
        cx.run_until_parked();
    }
    summary(times)
}

#[gpui::test]
#[ignore = "a benchmark; run in release"]
fn bench_a_large_repository(cx: &mut TestAppContext) {
    let big = "let number_of_things = 1; // a line of a large file\n".repeat(20_000);
    let medium = "let number_of_things = 1;\n".repeat(8_000);
    let names: Vec<String> = (0..50).map(|n| format!("tab_{n:02}.rs")).collect();
    let mut files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "fn a() {}\n")).collect();
    files.push(("big.rs", &big));
    files.push(("medium.rs", &medium));
    // What measuring costs by itself, to read the idle figure against.
    let mut system = System::new();
    process(&mut system);
    std::thread::sleep(Duration::from_secs(3));
    let (_, nothing) = process(&mut system);
    println!("a test with nothing open, asleep: {nothing:.1} % of one core");

    let mut f = open(cx, &files);
    f.cx.simulate_resize(size(px(1280.), px(800.)));
    f.draw();

    let other = f.root.with_file_name("large");
    large_repository(&other);
    for n in 0..10 {
        fs::write(other.join(format!("open_{n}.rs")), &medium).unwrap();
    }

    // The first rows: listing the top folder, and drawing it.
    let started = Instant::now();
    let entries = read_dir(&other);
    let mut tree = Tree::new(other.clone(), Vec::new());
    tree.set_dir(&other, entries);
    println!("first rows, listing and building: {:.1} ms ({} rows)", millis(started), tree.rows().len());

    let started = Instant::now();
    f.command("p");
    println!("quick open box, to drawn: {:.1} ms", millis(started));
    f.press("escape");

    // Opening: until the editor is there and drawn. Colouring and word lists
    // that carry on in the background aren't waited for.
    let docs = f.docs.clone();
    let path = f.root.join("medium.rs");
    let started = Instant::now();
    f.cx.update(|window, cx| docs.update(cx, |d, cx| d.open(path.clone(), None, window, cx)));
    while !f.cx.update(|_, cx| docs.read(cx).is_loaded(&path, cx)) {
        assert!(f.cx.executor().tick(), "never loaded");
    }
    frame(&mut f);
    println!("open a {} KB file, to drawn: {:.1} ms", medium.len() / 1024, millis(started));
    f.draw();

    f.open("big.rs");
    f.select(0..0);
    let trlui = typing(&mut f);
    println!(
        "typing in a {} KB file, main thread per key with its frame: median {:.1} ms, longest {:.1} ms",
        big.len() / 1024,
        trlui.0,
        trlui.1
    );
    // The same keys in the component's editor with nothing of Trlui around it.
    let bare = bare_typing(f.cx, &big);
    println!("the component's editor alone: median {:.1} ms, longest {:.1} ms", bare.0, bare.1);

    for name in &names {
        f.open(name);
    }
    let mut times = Vec::new();
    for _ in 0..60 {
        let docs = f.docs.clone();
        let started = Instant::now();
        f.cx.update(|window, cx| {
            docs.update(cx, |d, cx| d.step(true, window, cx));
        });
        frame(&mut f);
        let took = millis(started);
        if took > 16.0 {
            let name = f.cx.update(|_, cx| docs.read(cx).active_path().map(Path::to_path_buf));
            println!("  {took:.1} ms onto {}", name.unwrap().file_name().unwrap().display());
        }
        times.push(took);
        f.cx.run_until_parked();
    }
    let (median, longest) = summary(times);
    println!("switching tabs with 52 open: median {median:.1} ms, longest {longest:.1} ms");

    // A large worktree, ten files open and the index built.
    let (before, _) = process(&mut system);
    f.source.change(f.cx, |list| {
        list.push(super::test_support::worktree("p", "large", other.to_str().unwrap()));
    });
    let state = f.cx.update(|_, cx| f.view.read(cx).state().clone());
    let started = Instant::now();
    f.cx.update(|_, cx| state.update(cx, |s, cx| s.select(&other, cx)));
    f.draw();
    println!("choosing a 50,000 file worktree, all background work included: {:.0} ms", millis(started));
    for n in 0..10 {
        let path = other.join(format!("open_{n}.rs"));
        let docs = f.docs.clone();
        f.cx.update(|window, cx| docs.update(cx, |d, cx| d.open(path, None, window, cx)));
        f.draw();
    }
    let indexer = f.cx.update(|_, cx| f.view.read(cx).quick_open().read(cx).indexer().clone());
    let count = f.cx.update(|_, cx| indexer.read(cx).index().files.len());
    let (after, _) = process(&mut system);
    println!(
        "memory with 10 files open and {count} paths indexed: {:.0} MB more",
        after.saturating_sub(before) as f64 / 1e6
    );

    // Idle: nothing redraws, and the process barely runs.
    f.cx.executor().advance_clock(Duration::from_secs(30));
    f.draw();
    let notified = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = notified.clone();
    let view = f.view.clone();
    let _watching = f
        .cx
        .update(|_, cx| cx.observe(&view, move |_, _| seen.set(seen.get() + 1)));
    process(&mut system);
    std::thread::sleep(Duration::from_secs(3));
    let (_, asleep) = process(&mut system);
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(100));
        f.cx.executor().advance_clock(Duration::from_secs(1));
        f.cx.run_until_parked();
    }
    let (_, cpu) = process(&mut system);
    println!(
        "idle for 3 s: {asleep:.1} % of one core left alone, {cpu:.1} % with its timers run; {} redraws asked for",
        notified.get()
    );
}

#[gpui::test]
#[ignore = "a benchmark; run in release"]
fn bench_starting_with_50_tabs(cx: &mut TestAppContext) {
    for tabs in [1usize, 50, 1, 50] {
        let mut second = cx.clone();
        let mut third = cx.clone();
        let mut f = documents_tests::open(&mut second);
        for n in 0..tabs {
            let name = format!("t{n}.rs");
            fs::write(f.file(&name), "fn a() {}\n").unwrap();
            f.open(&name);
        }
        let (docs, state) = (f.docs.clone(), f.state.clone());
        f.cx.update(|_, cx| {
            docs.update(cx, |d, cx| d.remember_now(cx));
            state.update(cx, |s, _| s.flush_sync());
        });
        let (source, paths, root, two, dir) = (f.source, f.paths, f.root, f.other, f.dir);
        let started = Instant::now();
        let mut again = documents_tests::start(&mut third, source, paths, root, two, dir);
        again.park();
        println!("start with {tabs} remembered tabs: {:.1} ms", millis(started));
    }
}
