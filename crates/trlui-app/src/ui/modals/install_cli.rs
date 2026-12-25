//! Install the `trlui` shell command (Spec §12.2).

use std::path::{Path, PathBuf};

use gpui::{
    App, AppContext as _, ClipboardItem, Context, Entity, IntoElement, ParentElement, Render,
    Styled, Task, Window,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::radio::Radio;
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use trlui_core::shell_command::{
    ADMIN_LINK, AdminOutcome, CliSource, INSTALLED_BUNDLE, InstallError, PATH_SNIPPET,
    admin_osascript_arg, admin_outcome, check_replaceable, install_symlink, locate_cli,
    path_contains, user_link, verify_link,
};

use crate::state::AppState;
use crate::theme::{MONO_FONT_SIZE, Status, color, tokens};

/// Warning shown above the choices, if the CLI's location calls for one.
pub fn notice(source: &CliSource) -> Option<String> {
    match source {
        CliSource::Ready(_) => None,
        CliSource::Temporary(_) => Some("Trlui is running from a temporary location. Copy Trlui.app to /Applications first, or the command will stop working when this copy is removed.".into()),
        CliSource::NotBundled => Some("This is a development build without a bundled trlui command. Run scripts/bundle-macos.sh and open Trlui.app to install it.".into()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    User,
    Admin,
}

enum Phase {
    Choosing { error: Option<String> },
    Working,
    Done { path_missing: bool },
}

struct InstallCliModal {
    app_state: Entity<AppState>,
    source: CliSource,
    target: Target,
    phase: Phase,
    _task: Option<Task<()>>,
}

pub fn open(state: Entity<AppState>, window: &mut Window, cx: &mut App) {
    let source = match std::env::current_exe() {
        Ok(exe) => locate_cli(&exe, Path::new(INSTALLED_BUNDLE)),
        Err(e) => {
            tracing::warn!(%e, "cannot locate the running executable");
            CliSource::NotBundled
        }
    };
    let modal = cx.new(|_| InstallCliModal {
        app_state: state,
        source,
        target: Target::User,
        phase: Phase::Choosing { error: None },
        _task: None,
    });
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.title("Install 'trlui' Shell Command").child(modal.clone())
    });
}

fn install_user(cli: &Path) -> Result<PathBuf, String> {
    let home = dirs::home_dir().ok_or_else(|| "Cannot find your home directory.".to_string())?;
    let link = user_link(&home);
    install_symlink(cli, &link).map_err(|e| e.to_string())?;
    verified(&link, cli)?;
    Ok(link)
}

fn verified(link: &Path, cli: &Path) -> Result<(), String> {
    if verify_link(link, cli) {
        Ok(())
    } else {
        Err(format!("{} does not point at the trlui command.", link.display()))
    }
}

/// `Ok(false)` when the user cancels the password prompt.
async fn install_admin(cli: PathBuf) -> Result<bool, String> {
    if !cfg!(unix) {
        return Err(InstallError::Unsupported.to_string());
    }
    let link = Path::new(ADMIN_LINK);
    check_replaceable(link).map_err(|e| e.to_string())?;
    let out = smol::process::Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(admin_osascript_arg(&cli))
        .output()
        .await
        .map_err(|e| format!("Could not run osascript: {e}"))?;
    match admin_outcome(out.status.success(), &String::from_utf8_lossy(&out.stderr)) {
        AdminOutcome::Installed => verified(link, &cli).map(|()| true),
        AdminOutcome::Cancelled => Ok(false),
        AdminOutcome::Failed(e) => Err(e),
    }
}

impl InstallCliModal {
    fn install(&mut self, cx: &mut Context<Self>) {
        let cli = match &self.source {
            CliSource::Ready(p) | CliSource::Temporary(p) => p.clone(),
            CliSource::NotBundled => return,
        };
        let target = self.target;
        let toolchain = self.app_state.update(cx, |s, _| s.wait_for_toolchain());
        self.phase = Phase::Working;
        cx.notify();
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = match target {
                Target::User => {
                    let installed =
                        cx.background_spawn(async move { install_user(&cli) }).await;
                    match installed {
                        // Judge by the login shell's PATH, not this process's.
                        Ok(link) => {
                            let path_missing = match (toolchain.await, link.parent()) {
                                (Some(status), Some(dir)) => !status
                                    .env
                                    .get("PATH")
                                    .is_some_and(|p| path_contains(p, dir)),
                                _ => false,
                            };
                            Ok(Phase::Done { path_missing })
                        }
                        Err(e) => Err(e),
                    }
                }
                Target::Admin => cx
                    .background_spawn(install_admin(cli))
                    .await
                    .map(|installed| {
                        if installed {
                            Phase::Done { path_missing: false }
                        } else {
                            Phase::Choosing { error: None }
                        }
                    }),
            };
            this.update(cx, |this, cx| {
                this.phase = result.unwrap_or_else(|e| Phase::Choosing { error: Some(e) });
                cx.notify();
            })
            .ok();
        }));
    }

    fn choice(
        &self,
        id: &'static str,
        target: Target,
        label: &'static str,
        hint: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        v_flex()
            .child(
                Radio::new(id)
                    .label(label)
                    .checked(self.target == target)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.target = target;
                        cx.notify();
                    })),
            )
            .child(gpui::div().pl_6().text_color(color(tokens::TEXT_MUTED)).child(hint))
    }
}

impl Render for InstallCliModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close = |id: &'static str, label: &'static str| {
            Button::new(id).label(label).on_click(|_, window, cx| window.close_dialog(cx))
        };
        if let Phase::Done { path_missing } = self.phase {
            let mut col = v_flex()
                .gap_3()
                .child("Installed. Open a new terminal and run trlui.");
            if path_missing {
                col = col
                    .child("~/.local/bin is not on your PATH. Add this line to your shell profile:")
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                gpui::div()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_size(gpui::px(MONO_FONT_SIZE))
                                    .child(PATH_SNIPPET),
                            )
                            .child(Button::new("cli-copy").small().label("Copy").on_click(
                                |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        PATH_SNIPPET.to_string(),
                                    ))
                                },
                            )),
                    );
            }
            return col.child(h_flex().justify_end().child(close("cli-done", "OK")));
        }

        let working = matches!(self.phase, Phase::Working);
        let mut col = v_flex().gap_3();
        if let Some(text) = notice(&self.source) {
            col = col.child(gpui::div().text_color(color(Status::Waiting.hex())).child(text));
        }
        col = col
            .child(self.choice(
                "cli-user",
                Target::User,
                "~/.local/bin/trlui",
                "No admin rights needed",
                cx,
            ))
            .child(self.choice(
                "cli-admin",
                Target::Admin,
                "/usr/local/bin/trlui",
                "Asks for an administrator password",
                cx,
            ));
        if let Phase::Choosing { error: Some(e) } = &self.phase {
            col = col.child(gpui::div().text_color(color(Status::Error.hex())).child(e.clone()));
        }
        let mut footer = h_flex().gap_2().justify_end();
        if working {
            footer = footer.child(Spinner::new().small());
        }
        col.child(
            footer.child(close("cli-cancel", "Cancel")).child(
                Button::new("cli-install")
                    .primary()
                    .label("Install")
                    .disabled(working || self.source == CliSource::NotBundled)
                    .on_click(cx.listener(|this, _, _, cx| this.install(cx))),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices() {
        assert_eq!(notice(&CliSource::Ready("/x".into())), None);
        assert_eq!(
            notice(&CliSource::Temporary("/x".into())).unwrap(),
            "Trlui is running from a temporary location. Copy Trlui.app to /Applications first, or the command will stop working when this copy is removed."
        );
        assert_eq!(
            notice(&CliSource::NotBundled).unwrap(),
            "This is a development build without a bundled trlui command. Run scripts/bundle-macos.sh and open Trlui.app to install it."
        );
    }
}
