//! Keyboard, paste and mouse encoding for the PTY (xterm conventions).

use alacritty_terminal::term::TermMode;
use gpui::{Keystroke, Modifiers};

#[derive(Debug, PartialEq, Eq)]
pub enum KeyAction {
    Send(Vec<u8>),
    Copy,
    Paste,
    /// Copy the selection; send the bytes when there is none.
    CopyOrSend(Vec<u8>),
    /// Paste the clipboard's text; send the bytes when there is none.
    PasteOrSend(Vec<u8>),
    /// Not for the terminal; let global shortcuts handle it.
    Propagate,
    Ignore,
}

const ESC: u8 = 0x1b;

fn modifier_param(m: &Modifiers) -> Option<u8> {
    (m.shift || m.alt || m.control)
        .then(|| 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.control as u8)
}

fn csi(body: &str) -> Vec<u8> {
    let mut v = vec![ESC, b'['];
    v.extend_from_slice(body.as_bytes());
    v
}

/// `ESC [ <final>` / `ESC O <final>` (app cursor) / `ESC [ 1 ; p <final>` (modified).
fn cursor_key(final_byte: char, m: &Modifiers, mode: TermMode) -> Vec<u8> {
    match modifier_param(m) {
        Some(p) => csi(&format!("1;{p}{final_byte}")),
        None if mode.contains(TermMode::APP_CURSOR) => vec![ESC, b'O', final_byte as u8],
        None => csi(&final_byte.to_string()),
    }
}

/// `ESC [ n ~` or `ESC [ n ; p ~`.
fn tilde_key(n: u8, m: &Modifiers) -> Vec<u8> {
    match modifier_param(m) {
        Some(p) => csi(&format!("{n};{p}~")),
        None => csi(&format!("{n}~")),
    }
}

fn function_key(n: u8, m: &Modifiers) -> Option<Vec<u8>> {
    let ss3 = |c: u8| match modifier_param(m) {
        Some(p) => csi(&format!("1;{p}{}", c as char)),
        None => vec![ESC, b'O', c],
    };
    Some(match n {
        1 => ss3(b'P'),
        2 => ss3(b'Q'),
        3 => ss3(b'R'),
        4 => ss3(b'S'),
        5 => tilde_key(15, m),
        6 => tilde_key(17, m),
        7 => tilde_key(18, m),
        8 => tilde_key(19, m),
        9 => tilde_key(20, m),
        10 => tilde_key(21, m),
        11 => tilde_key(23, m),
        12 => tilde_key(24, m),
        _ => return None,
    })
}

fn with_alt_prefix(mut bytes: Vec<u8>, alt: bool) -> Vec<u8> {
    if alt {
        bytes.insert(0, ESC);
    }
    bytes
}

fn ctrl_byte(c: char) -> Option<u8> {
    match c {
        'a'..='z' => Some(c as u8 & 0x1f),
        'A'..='Z' => Some(c as u8 & 0x1f),
        ' ' | '@' => Some(0x00),
        '[' => Some(0x1b),
        '\\' => Some(0x1c),
        ']' => Some(0x1d),
        '^' => Some(0x1e),
        '_' | '/' => Some(0x1f),
        _ => None,
    }
}

/// `windows` adds its terminals' `ctrl-c` copy and `ctrl-v` paste.
pub fn key_action(ks: &Keystroke, mode: TermMode, windows: bool) -> KeyAction {
    let m = &ks.modifiers;
    let key = ks.key.as_str();
    if m.platform {
        return match key {
            "c" => KeyAction::Copy,
            "v" => KeyAction::Paste,
            _ => KeyAction::Propagate,
        };
    }
    // Copy and paste as other terminals bind them.
    match key {
        "c" if m.control && m.shift && !m.alt => return KeyAction::Copy,
        "v" if m.control && m.shift && !m.alt => return KeyAction::Paste,
        "insert" if m.control && !m.shift => return KeyAction::Copy,
        "insert" if m.shift && !m.control => return KeyAction::Paste,
        "c" if windows && m.control && !m.shift && !m.alt => {
            return KeyAction::CopyOrSend(vec![0x03]);
        }
        // Without text to paste, the program may want the key (e.g. to paste an image).
        "v" if windows && m.control && !m.shift && !m.alt => {
            return KeyAction::PasteOrSend(vec![0x16]);
        }
        _ => {}
    }
    let alt_only = m.alt && !m.control;
    let named: Option<Vec<u8>> = match key {
        "enter" => Some(with_alt_prefix(vec![b'\r'], alt_only)),
        "escape" => Some(vec![ESC]),
        "tab" if m.shift => Some(csi("Z")),
        "tab" => Some(with_alt_prefix(vec![b'\t'], alt_only)),
        "backspace" if m.control => Some(with_alt_prefix(vec![0x08], alt_only)),
        "backspace" => Some(with_alt_prefix(vec![0x7f], alt_only)),
        "space" if m.control => Some(vec![0x00]),
        "space" => Some(with_alt_prefix(vec![b' '], alt_only)),
        "up" => Some(cursor_key('A', m, mode)),
        "down" => Some(cursor_key('B', m, mode)),
        "right" => Some(cursor_key('C', m, mode)),
        "left" => Some(cursor_key('D', m, mode)),
        "home" => Some(cursor_key('H', m, mode)),
        "end" => Some(cursor_key('F', m, mode)),
        "insert" => Some(tilde_key(2, m)),
        "delete" => Some(tilde_key(3, m)),
        "pageup" => Some(tilde_key(5, m)),
        "pagedown" => Some(tilde_key(6, m)),
        k => k
            .strip_prefix('f')
            .and_then(|n| n.parse::<u8>().ok())
            .and_then(|n| function_key(n, m)),
    };
    if let Some(bytes) = named {
        return KeyAction::Send(bytes);
    }
    let single = {
        let mut it = key.chars();
        match (it.next(), it.next()) {
            (Some(c), None) => Some(c),
            _ => None,
        }
    };
    if m.control
        && let Some(b) = single.and_then(ctrl_byte)
    {
        return KeyAction::Send(with_alt_prefix(vec![b], m.alt));
    }
    if m.control {
        return KeyAction::Ignore;
    }
    match (&ks.key_char, single) {
        (Some(ch), _) if !ch.is_empty() => KeyAction::Send(ch.as_bytes().to_vec()),
        (None, Some(c)) if m.alt => {
            KeyAction::Send(with_alt_prefix(c.to_string().into_bytes(), true))
        }
        _ => KeyAction::Ignore,
    }
}

const PASTE_END: &str = "\x1b[201~";

/// Newlines become `\r`; in bracketed mode the end marker is stripped so the
/// paste can't break out of the bracket.
pub fn paste_bytes(text: &str, mode: TermMode) -> Vec<u8> {
    let mut text = text.to_string();
    if mode.contains(TermMode::BRACKETED_PASTE) {
        while text.contains(PASTE_END) {
            text = text.replace(PASTE_END, "");
        }
    }
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if mode.contains(TermMode::BRACKETED_PASTE) {
        format!("\x1b[200~{text}{PASTE_END}").into_bytes()
    } else {
        text.into_bytes()
    }
}

/// Shift bypasses mouse reporting so the user can still select text.
pub fn should_report_mouse(mode: TermMode, shift: bool) -> bool {
    mode.intersects(TermMode::MOUSE_MODE) && !shift
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseBtn {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseKind {
    Press,
    Release,
    Drag,
}

pub fn mouse_report(
    btn: MouseBtn,
    kind: MouseKind,
    col: usize,
    row: usize,
    mods: Modifiers,
    mode: TermMode,
) -> Option<Vec<u8>> {
    if !should_report_mouse(mode, mods.shift) {
        return None;
    }
    let wheel = matches!(btn, MouseBtn::WheelUp | MouseBtn::WheelDown);
    match kind {
        MouseKind::Drag if !mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) => {
            return None;
        }
        MouseKind::Release if wheel => return None,
        _ => {}
    }
    let mut code: u32 = match btn {
        MouseBtn::Left => 0,
        MouseBtn::Middle => 1,
        MouseBtn::Right => 2,
        MouseBtn::WheelUp => 64,
        MouseBtn::WheelDown => 65,
    };
    if kind == MouseKind::Drag {
        code += 32;
    }
    code += 4 * mods.shift as u32 + 8 * mods.alt as u32 + 16 * mods.control as u32;
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if kind == MouseKind::Release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{code};{};{}{end}", col + 1, row + 1).into_bytes());
    }
    if col + 1 > 223 || row + 1 > 223 {
        return None;
    }
    if kind == MouseKind::Release {
        code = 3 + 4 * mods.shift as u32 + 8 * mods.alt as u32 + 16 * mods.control as u32;
    }
    Some(vec![
        ESC,
        b'[',
        b'M',
        (32 + code) as u8,
        (32 + col + 1) as u8,
        (32 + row + 1) as u8,
    ])
}

/// Carries the fractional line between wheel events.
#[derive(Debug, Default)]
pub struct WheelAccum(f32);

impl WheelAccum {
    /// Whole lines for `delta_px` (positive = scroll up); the remainder carries over.
    pub fn lines(&mut self, delta_px: f32, line_h: f32) -> i32 {
        if !delta_px.is_finite() || !line_h.is_finite() || line_h <= 0.0 {
            return 0;
        }
        self.0 += delta_px / line_h;
        let whole = self.0.trunc();
        self.0 -= whole;
        whole as i32
    }
}

/// In the alternate screen the wheel becomes arrow keys (when mouse reporting is off).
pub fn alt_scroll_bytes(lines: i32, mode: TermMode) -> Option<Vec<u8>> {
    if lines == 0
        || !mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
        || mode.intersects(TermMode::MOUSE_MODE)
    {
        return None;
    }
    let letter = if lines > 0 { b'A' } else { b'B' };
    let seq: [u8; 3] = if mode.contains(TermMode::APP_CURSOR) {
        [ESC, b'O', letter]
    } else {
        [ESC, b'[', letter]
    };
    Some(seq.repeat(lines.unsigned_abs() as usize))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ks(s: &'static str) -> Keystroke {
        Keystroke::parse(s).unwrap()
    }

    #[test]
    fn control_keys() {
        let n = TermMode::empty();
        assert_eq!(key_action(&ks("ctrl-c"), n, false), KeyAction::Send(vec![0x03]));
        assert_eq!(key_action(&ks("ctrl-d"), n, false), KeyAction::Send(vec![0x04]));
        assert_eq!(key_action(&ks("ctrl-z"), n, false), KeyAction::Send(vec![0x1a]));
        assert_eq!(key_action(&ks("escape"), n, false), KeyAction::Send(vec![0x1b]));
        assert_eq!(key_action(&ks("tab"), n, false), KeyAction::Send(b"\t".to_vec()));
        assert_eq!(key_action(&ks("shift-tab"), n, false), KeyAction::Send(b"\x1b[Z".to_vec()));
        assert_eq!(key_action(&ks("enter"), n, false), KeyAction::Send(b"\r".to_vec()));
        assert_eq!(key_action(&ks("backspace"), n, false), KeyAction::Send(vec![0x7f]));
    }

    #[test]
    fn arrows_respect_app_cursor() {
        assert_eq!(
            key_action(&ks("up"), TermMode::empty(), false),
            KeyAction::Send(b"\x1b[A".to_vec())
        );
        assert_eq!(
            key_action(&ks("up"), TermMode::APP_CURSOR, false),
            KeyAction::Send(b"\x1bOA".to_vec())
        );
        assert_eq!(
            key_action(&ks("ctrl-right"), TermMode::empty(), false),
            KeyAction::Send(b"\x1b[1;5C".to_vec())
        );
        assert_eq!(
            key_action(&ks("home"), TermMode::APP_CURSOR, false),
            KeyAction::Send(b"\x1bOH".to_vec())
        );
    }

    #[test]
    fn nav_and_function_keys() {
        let n = TermMode::empty();
        for (k, s) in [
            ("pageup", "\x1b[5~"),
            ("pagedown", "\x1b[6~"),
            ("delete", "\x1b[3~"),
            ("end", "\x1b[F"),
            ("f1", "\x1bOP"),
            ("f4", "\x1bOS"),
            ("f5", "\x1b[15~"),
            ("f10", "\x1b[21~"),
            ("f12", "\x1b[24~"),
        ] {
            assert_eq!(key_action(&ks(k), n, false), KeyAction::Send(s.as_bytes().to_vec()), "{k}");
        }
    }

    #[test]
    fn cmd_chords() {
        let n = TermMode::empty();
        assert_eq!(key_action(&ks("cmd-c"), n, false), KeyAction::Copy);
        assert_eq!(key_action(&ks("cmd-v"), n, false), KeyAction::Paste);
        for k in ["cmd-n", "cmd-t", "cmd-b", "cmd-w", "cmd-q", "cmd-."] {
            assert_eq!(key_action(&ks(k), n, false), KeyAction::Propagate, "{k}");
        }
    }

    #[test]
    fn terminal_copy_and_paste_chords() {
        let n = TermMode::empty();
        for k in ["ctrl-shift-c", "ctrl-insert"] {
            assert_eq!(key_action(&ks(k), n, false), KeyAction::Copy, "{k}");
        }
        for k in ["ctrl-shift-v", "shift-insert"] {
            assert_eq!(key_action(&ks(k), n, false), KeyAction::Paste, "{k}");
        }
    }

    #[test]
    fn windows_copy_and_paste_keys() {
        let n = TermMode::empty();
        assert_eq!(key_action(&ks("ctrl-c"), n, true), KeyAction::CopyOrSend(vec![0x03]));
        assert_eq!(key_action(&ks("ctrl-v"), n, true), KeyAction::PasteOrSend(vec![0x16]));
        assert_eq!(key_action(&ks("ctrl-c"), n, false), KeyAction::Send(vec![0x03]));
        assert_eq!(key_action(&ks("ctrl-v"), n, false), KeyAction::Send(vec![0x16]));
        assert_eq!(key_action(&ks("ctrl-shift-c"), n, true), KeyAction::Copy);
        assert_eq!(key_action(&ks("ctrl-alt-v"), n, true), KeyAction::Send(b"\x1b\x16".to_vec()));
    }

    #[test]
    fn printable_and_alt() {
        let mut a = ks("a");
        a.key_char = Some("a".into());
        assert_eq!(key_action(&a, TermMode::empty(), false), KeyAction::Send(b"a".to_vec()));
        assert_eq!(
            key_action(&ks("alt-backspace"), TermMode::empty(), false),
            KeyAction::Send(b"\x1b\x7f".to_vec())
        );
        assert_eq!(
            key_action(&ks("alt-b"), TermMode::empty(), false),
            KeyAction::Send(b"\x1bb".to_vec())
        );
        let mut composed = ks("alt-s");
        composed.key_char = Some("ß".into());
        assert_eq!(
            key_action(&composed, TermMode::empty(), false),
            KeyAction::Send("ß".as_bytes().to_vec())
        );
    }

    #[test]
    fn plain_paste_normalizes_newlines() {
        assert_eq!(paste_bytes("a\r\nb\nc", TermMode::empty()), b"a\rb\rc".to_vec());
    }

    #[test]
    fn bracketed_paste_strips_terminator_and_normalizes_newlines() {
        assert_eq!(
            paste_bytes("x\x1b[201~y\n", TermMode::BRACKETED_PASTE),
            b"\x1b[200~xy\r\x1b[201~".to_vec()
        );
        assert_eq!(
            paste_bytes("\x1b[20\x1b[201~1~", TermMode::BRACKETED_PASTE),
            b"\x1b[200~\x1b[201~".to_vec()
        );
    }

    #[test]
    fn sgr_mouse() {
        let m = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        let none = Modifiers::default();
        assert_eq!(
            mouse_report(MouseBtn::Left, MouseKind::Press, 4, 9, none, m),
            Some(b"\x1b[<0;5;10M".to_vec())
        );
        assert_eq!(
            mouse_report(MouseBtn::Left, MouseKind::Release, 4, 9, none, m),
            Some(b"\x1b[<0;5;10m".to_vec())
        );
        assert_eq!(
            mouse_report(MouseBtn::WheelUp, MouseKind::Press, 0, 0, none, m),
            Some(b"\x1b[<64;1;1M".to_vec())
        );
        assert_eq!(mouse_report(MouseBtn::Left, MouseKind::Drag, 0, 0, none, m), None);
    }

    #[test]
    fn normal_mouse_encoding_and_limits() {
        let m = TermMode::MOUSE_REPORT_CLICK;
        let none = Modifiers::default();
        assert_eq!(
            mouse_report(MouseBtn::Left, MouseKind::Press, 0, 0, none, m),
            Some(vec![0x1b, b'[', b'M', 32, 33, 33])
        );
        assert_eq!(
            mouse_report(MouseBtn::Left, MouseKind::Release, 0, 0, none, m),
            Some(vec![0x1b, b'[', b'M', 35, 33, 33])
        );
        assert_eq!(mouse_report(MouseBtn::Left, MouseKind::Press, 300, 0, none, m), None);
    }

    #[test]
    fn shift_bypasses_mouse_mode() {
        assert!(!should_report_mouse(TermMode::MOUSE_REPORT_CLICK, true));
        assert!(should_report_mouse(TermMode::MOUSE_REPORT_CLICK, false));
        assert!(!should_report_mouse(TermMode::empty(), false));
    }

    #[test]
    fn wheel_accumulates_fractional_lines() {
        let mut w = WheelAccum::default();
        assert_eq!(w.lines(10.0, 17.0), 0);
        assert_eq!(w.lines(10.0, 17.0), 1);
        assert_eq!(WheelAccum::default().lines(-34.0, 17.0), -2);
    }

    #[test]
    fn alt_screen_wheel_sends_arrows() {
        let m = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
        assert_eq!(alt_scroll_bytes(2, m), Some(b"\x1b[A\x1b[A".to_vec()));
        assert_eq!(alt_scroll_bytes(-1, m), Some(b"\x1b[B".to_vec()));
        assert_eq!(alt_scroll_bytes(1, TermMode::empty()), None);
    }
}
