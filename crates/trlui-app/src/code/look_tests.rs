//! Wrapping and text size: the buttons of the top bar.

use std::fmt::Write as _;

use gpui::TestAppContext;

use super::editor_tests::{Fixture, open};

/// Numbered lines, each `width` letters longer than its number.
fn lines(count: usize, width: usize) -> String {
    let mut text = String::new();
    for n in 0..count {
        writeln!(text, "{n} {}", "word ".repeat(width / 5)).unwrap();
    }
    text
}

impl Fixture<'_> {
    fn row_height(&mut self) -> f32 {
        let state = self.state();
        self.cx
            .update(|_, cx| f32::from(state.read(cx).line_height().unwrap()))
    }

    /// Rows the text takes on screen.
    fn rows(&mut self) -> usize {
        let height = f64::from(self.row_height());
        let state = self.state();
        self.cx
            .update(|_, cx| (state.read(cx).content_height_f64() / height).round() as usize)
    }

    fn first_line(&mut self) -> usize {
        let state = self.state();
        self.cx
            .update(|_, cx| state.read(cx).visible_row_range().unwrap().start)
    }

    fn scroll_to_row(&mut self, row: usize) {
        let y = -f64::from(self.row_height()) * row as f64;
        let state = self.state();
        self.cx
            .update(|_, cx| state.update(cx, |s, cx| s.set_scroll_y_f64(y, cx)));
        self.draw();
    }

    /// Past every pause between a change and the layout that follows it.
    fn settle(&mut self) {
        for _ in 0..40 {
            self.cx
                .executor()
                .advance_clock(std::time::Duration::from_millis(16));
            self.draw();
        }
    }
}

#[gpui::test]
fn the_wrap_button_wraps_every_file_and_back(cx: &mut TestAppContext) {
    let long = lines(100, 600);
    let mut f = open(cx, &[("a.txt", &long), ("b.txt", &long)]);
    f.open("a.txt");
    let unwrapped = f.rows();
    f.click("code-wrap");
    f.settle();
    let wrapped = f.rows();
    assert!(wrapped > unwrapped + 3, "{wrapped} rows from {unwrapped}");
    f.open("b.txt");
    f.settle();
    assert_eq!(f.rows(), wrapped, "a file opened afterwards wraps too");
    f.click("code-wrap");
    f.settle();
    assert_eq!(f.rows(), unwrapped);
    f.open("a.txt");
    f.settle();
    assert_eq!(f.rows(), unwrapped);
}

#[gpui::test]
fn the_size_buttons_change_the_text_within_limits(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    f.open("a.txt");
    assert_eq!(f.row_height(), 20.0, "13 px");
    f.click("code-font-larger");
    assert_eq!(f.row_height(), 21.0, "14 px");
    f.open("b.txt");
    assert_eq!(f.row_height(), 21.0, "a file opened afterwards too");
    for _ in 0..5 {
        f.click("code-font-smaller");
    }
    assert_eq!(f.row_height(), 18.0, "no smaller than 12 px");
    for _ in 0..20 {
        f.click("code-font-larger");
    }
    assert_eq!(f.row_height(), 36.0, "no larger than 24 px");
}

#[gpui::test]
fn the_buttons_leave_the_focus_in_the_editor(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.txt", "a\n")]);
    f.open("a.txt");
    for button in ["code-wrap", "code-font-larger", "code-font-smaller"] {
        f.click(button);
        f.type_text("x");
    }
    assert_eq!(f.text(), "xxxa\n");
}

#[gpui::test]
fn a_new_size_keeps_the_place_in_every_tab(cx: &mut TestAppContext) {
    let text = lines(600, 10);
    let mut f = open(cx, &[("a.txt", &text), ("b.txt", &text)]);
    f.open("a.txt");
    f.scroll_to_row(300);
    f.open("b.txt");
    f.scroll_to_row(200);
    // Twice, so that the hidden tab is changed again before it is drawn.
    f.click("code-font-larger");
    f.click("code-font-larger");
    f.settle();
    assert_eq!(f.first_line(), 200);
    f.open("a.txt");
    f.settle();
    assert_eq!(f.first_line(), 300);
}

#[gpui::test]
fn wrapping_keeps_the_first_line_in_place(cx: &mut TestAppContext) {
    let text = lines(400, 600);
    let mut f = open(cx, &[("a.txt", &text)]);
    f.open("a.txt");
    f.scroll_to_row(150);
    assert_eq!(f.first_line(), 150);
    f.click("code-wrap");
    f.settle();
    assert_eq!(f.first_line(), 150, "wrapped");
    f.click("code-wrap");
    f.settle();
    assert_eq!(f.first_line(), 150, "unwrapped");
}

#[gpui::test]
fn the_theme_is_picked_from_the_bar(cx: &mut TestAppContext) {
    let mut f = open(cx, &[("a.rs", "fn main() {}\n")]);
    f.open("a.rs");
    let view = f.view.clone();
    let code = f.cx.update(|_, cx| view.read(cx).state().clone());
    let theme = |f: &mut Fixture| code.read_with(f.cx, |s, _| s.theme().to_string());
    assert_eq!(theme(&mut f), "trlui");
    let button = f.cx.debug_bounds("code-theme").expect("no picker").center();
    f.cx.simulate_click(button, gpui::Modifiers::default());
    f.draw();
    f.press("down down enter");
    assert_eq!(theme(&mut f), "github-light");
}
