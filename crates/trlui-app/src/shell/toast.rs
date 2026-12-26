//! A message a screen shows as a window notification.

use gpui::SharedString;
use gpui_component::notification::Notification;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Error,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub kind: ToastKind,
    pub message: SharedString,
}

impl Toast {
    /// Errors stay until dismissed.
    pub fn notification(self) -> Notification {
        match self.kind {
            ToastKind::Error => Notification::error(self.message).autohide(false),
            ToastKind::Info => Notification::info(self.message),
        }
    }
}
