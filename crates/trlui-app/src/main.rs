mod actions;
mod database;
mod layout;
mod platform;
mod shell;
mod state;
mod theme;
mod ui;

use std::rc::Rc;

use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, Global, IntoElement, ParentElement,
    PromptLevel, Render, Styled, TitlebarOptions, Window, WindowOptions, div, px, size,
};
use trlui_core::TrluiPaths;
use trlui_core::config::{ConfigLoadError, ConfigStore, LoadOutcome};
use trlui_core::ipc::{
    InstanceLock, IpcClient, IpcRequest, IpcResponse, IpcServer, LockOutcome, RequestEnvelope,
};
use trlui_core::logging::init_logging;

use crate::database::screen::DatabaseScreen;
use crate::layout::{DEFAULT_WINDOW, MIN_WINDOW, default_size, restore_bounds};
use crate::shell::quit::{ProcessGuards, request_quit};
use crate::shell::{Screen, Shell};
use crate::state::{AppState, ToastKind};
use crate::theme::{color, tokens};
use crate::ui::sessions_screen::{SESSIONS_ID, SessionsScreen};

struct MainWindow(AnyWindowHandle);
impl Global for MainWindow {}

/// The frame of the main window, for the handlers that live outside it.
struct MainShell(Entity<Shell>);
impl Global for MainShell {}

fn main() {
    let paths = match TrluiPaths::from_home() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("trlui: cannot resolve home directory: {e}");
            std::process::exit(1);
        }
    };
    if let Err(e) = init_logging(&paths) {
        eprintln!("trlui: warning: logging disabled: {e}");
    }
    let lock = match InstanceLock::try_acquire(&paths) {
        Err(e) => {
            tracing::error!(%e, "could not acquire instance lock");
            eprintln!("trlui: {e}");
            std::process::exit(1);
        }
        Ok(LockOutcome::AlreadyRunning) => {
            match smol::block_on(IpcClient::send(&paths, &IpcRequest::Focus)) {
                Ok(resp) => tracing::info!(?resp, "asked running instance to focus"),
                Err(e) => tracing::warn!(%e, "could not reach running instance"),
            }
            std::process::exit(0);
        }
        Ok(LockOutcome::Acquired(lock)) => lock,
    };
    // Read-only: never writes on error.
    let load = ConfigStore::load(&paths);

    let app = gpui_platform::application().with_assets(gpui_kit_assets::AllAssets);
    app.on_reopen(focus_main_window);
    app.run(move |cx| {
        gpui_component::init(cx);
        theme::apply(cx);
        ui::sidebar::bind_keys(cx);
        actions::bind_keys(cx);
        shell::bind_keys(cx);
        database::editor::bind_keys(cx);
        database::grid::bind_keys(cx);
        // After every binding, so menu items show their keys.
        platform::install_menus(cx);

        let (config, recovered) = match load {
            Err(ConfigLoadError::UnsupportedVersion { found, supported }) => {
                show_fatal(
                    cx,
                    "Trlui can't open this configuration",
                    &format!(
                        "~/.trlui/config.json is version {found}, but this version of Trlui supports version {supported}. Update Trlui to continue. The file was not changed."
                    ),
                );
                return;
            }
            Err(ConfigLoadError::Io { path, source }) => {
                show_fatal(
                    cx,
                    "Trlui can't read its configuration",
                    &format!("{}: {source}", path.display()),
                );
                return;
            }
            Ok(LoadOutcome::Loaded(c)) => (c, None),
            Ok(LoadOutcome::RecoveredFromCorruption {
                config,
                backup_path,
            }) => (config, Some(backup_path)),
        };
        let saved_bounds = config.ui.window_bounds;

        let app_state = cx.new(|cx| AppState::new(paths.clone(), config, cx));
        if let Some(backup) = recovered {
            app_state.update(cx, |s, cx| {
                s.push_toast(
                    ToastKind::Error,
                    format!(
                        "config.json was corrupt and was moved to {}. Trlui started with an empty configuration.",
                        backup.display()
                    ),
                    cx,
                )
            });
        }

        let (tx, rx) = smol::channel::unbounded::<RequestEnvelope>();
        let server = match IpcServer::start(&paths, tx) {
            Ok(s) => Some(s),
            Err(e) => {
                tracing::error!(%e, "IPC server failed to start");
                app_state.update(cx, |s, cx| {
                    s.push_toast(
                        ToastKind::Error,
                        format!("The trlui command can't reach this window: {e}"),
                        cx,
                    )
                });
                None
            }
        };
        cx.set_global(ProcessGuards::new(lock, server));
        actions::register_global(app_state.clone(), cx);

        let displays: Vec<_> = cx.displays().iter().map(|d| d.bounds()).collect();
        let primary = cx.primary_display();
        let bounds = restore_bounds(saved_bounds, &displays).unwrap_or_else(|| {
            let primary_size = primary
                .as_ref()
                .map(|d| d.bounds().size)
                .unwrap_or_else(|| size(px(DEFAULT_WINDOW.0), px(DEFAULT_WINDOW.1)));
            Bounds::centered(
                primary.as_ref().map(|d| d.id()),
                default_size(primary_size),
                cx,
            )
        });
        let options = WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(MIN_WINDOW.0), px(MIN_WINDOW.1))),
            titlebar: Some(TitlebarOptions {
                title: Some("Trlui".into()),
                ..gpui_component::TitleBar::title_bar_options()
            }),
            focus: true,
            show: true,
            // Trlui draws its own title bar.
            ..gpui_component::TitleBar::window_options()
        };
        let state_for_window = app_state.clone();
        let opening = cx.open_window(options, move |window, cx| {
            // One line per tab, in the order shown.
            let paths = state_for_window.read(cx).paths().clone();
            let screens: Vec<Rc<dyn Screen>> = vec![
                Rc::new(SessionsScreen::new(state_for_window.clone(), window, cx)),
                Rc::new(DatabaseScreen::new(paths, window, cx)),
            ];
            let prefs = Rc::new(state_for_window);
            let shell = cx.new(|cx| Shell::new(screens, prefs, window, cx));
            cx.set_global(MainShell(shell.clone()));
            let closing = shell.clone();
            window.on_window_should_close(cx, move |window, cx| {
                request_quit(&closing, window, cx);
                false
            });
            cx.new(|cx| gpui_component::Root::new(shell, window, cx))
        });
        cx.spawn(async move |cx| match opening.await {
            Ok(handle) => {
                cx.update(|cx| {
                    cx.set_global(MainWindow(handle.into()));
                    cx.activate(true);
                });
            }
            Err(e) => {
                tracing::error!(%e, "could not open main window");
                eprintln!("trlui: could not open window: {e}");
                std::process::exit(1);
            }
        })
        .detach();

        let ipc_state = app_state.clone();
        cx.spawn(async move |cx| {
            while let Ok((req, reply)) = rx.recv().await {
                if ipc_state.read_with(cx, |s, _| s.is_quitting()) {
                    let _ = reply.send(IpcResponse::error("Trlui is quitting")).await;
                    continue;
                }
                let ipc_state = ipc_state.clone();
                cx.spawn(async move |cx| {
                    let resp = match req {
                        IpcRequest::Focus => {
                            cx.update(focus_main_window);
                            IpcResponse::ok()
                        }
                        IpcRequest::OpenPath { path } => {
                            let task = cx.update(|cx| {
                                ipc_state.update(cx, |s, cx| s.handle_open_path(path, cx))
                            });
                            let r = task.await;
                            cx.update(show_sessions);
                            cx.update(focus_main_window);
                            r
                        }
                    };
                    let _ = reply.send(resp).await;
                })
                .detach();
            }
        })
        .detach();

        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let quit_state = app_state.clone();
        cx.on_app_quit(move |cx| {
            // Done here, not in the future, so the 200 ms shutdown limit does not apply.
            match cx.try_global::<MainShell>().map(|s| s.0.clone()) {
                Some(shell) => shell.update(cx, |s, cx| {
                    if !s.quit_finished() {
                        s.emergency_stop(cx);
                    }
                }),
                // No window was opened, so nothing runs yet.
                None => quit_state.update(cx, |s, cx| s.flush_sync(cx)),
            }
            async {}
        })
        .detach();
    });
}

/// A path opened from outside shows where it was opened.
fn show_sessions(cx: &mut App) {
    let (Some(window), Some(shell)) = (
        cx.try_global::<MainWindow>().map(|w| w.0),
        cx.try_global::<MainShell>().map(|s| s.0.clone()),
    ) else {
        return;
    };
    window
        .update(cx, |_, window, cx| {
            shell.update(cx, |s, cx| s.activate(SESSIONS_ID, window, cx));
        })
        .ok();
}

fn focus_main_window(cx: &mut App) {
    if let Some(MainWindow(handle)) = cx.try_global::<MainWindow>() {
        let handle = *handle;
        handle
            .update(cx, |_, window, _| window.activate_window())
            .ok();
    }
    cx.activate(true);
}

struct FatalView {
    title: String,
    detail: String,
}

impl Render for FatalView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .bg(color(tokens::SURFACE))
            .text_color(color(tokens::TEXT))
            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(self.title.clone()))
            .child(div().text_color(color(tokens::TEXT_MUTED)).child(self.detail.clone()))
    }
}

/// Startup failure before any `AppState` exists; exits `1` once dismissed.
fn show_fatal(cx: &mut App, title: &str, detail: &str) {
    tracing::error!(title, detail, "fatal startup error");
    cx.on_window_closed(|_, _| std::process::exit(1)).detach();
    let (t, d) = (title.to_string(), detail.to_string());
    let bounds = Bounds::centered(None, size(px(480.), px(200.)), cx);
    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
            is_resizable: false,
            titlebar: Some(TitlebarOptions {
                title: Some("Trlui".into()),
                ..Default::default()
            }),
            focus: true,
            show: true,
            ..Default::default()
        },
        move |_, cx| cx.new(|_| FatalView { title: t, detail: d }),
    );
    let (t, d) = (title.to_string(), detail.to_string());
    cx.spawn(async move |cx| {
        let Ok(handle) = opened.await else {
            eprintln!("trlui: {t}: {d}");
            std::process::exit(1);
        };
        let rx = cx.update(|cx| {
            cx.activate(true);
            handle
                .update(cx, |_, window, cx| {
                    window.prompt(PromptLevel::Critical, &t, Some(&d), &["Quit"], cx)
                })
                .ok()
        });
        if let Some(rx) = rx {
            let _ = rx.await;
        }
        std::process::exit(1);
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    /// Each `crate::ui::` use in the Database screen must name only shared helpers.
    fn only_shared_ui(text: &str) -> bool {
        const SHARED: [&str; 4] = ["icon", "icon_button", "status_bar_shell", "status_item"];
        text.split("crate::ui::").skip(1).all(|rest| {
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
    fn screens_do_not_know_each_other() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        rust_files(&src, &mut files);
        assert!(files.len() > 20, "found no sources");
        assert!(only_shared_ui("use crate::ui::{icon, icon_button};"));
        assert!(!only_shared_ui("use crate::ui::modals::confirm;"));
        for path in files {
            let name = path.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
            let text = std::fs::read_to_string(&path).unwrap();
            if name == "main.rs" {
                continue;
            }
            if name.starts_with("database/") {
                assert!(!text.contains("AppState"), "{name} uses AppState");
                assert!(!text.contains("crate::state"), "{name} uses crate::state");
                assert!(only_shared_ui(&text), "{name} uses AI Sessions views");
                continue;
            }
            assert!(!text.contains("crate::database"), "{name} uses the Database screen");
            if name.starts_with("shell/") {
                assert!(!text.contains("AppState"), "{name} uses AppState");
                assert!(!text.contains("crate::state"), "{name} uses crate::state");
            }
        }
    }
}
