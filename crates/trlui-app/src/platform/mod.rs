//! OS integration: menu bar, Finder reveal and the config folder.

use std::path::Path;

use gpui::App;
use trlui_core::TrluiPaths;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::install_menus;

#[cfg(not(target_os = "macos"))]
mod fallback;
#[cfg(not(target_os = "macos"))]
pub use fallback::install_menus;

pub fn reveal_in_finder(path: &Path, cx: &App) {
    cx.reveal_path(path);
}

pub fn open_config_folder(paths: &TrluiPaths, cx: &App) {
    cx.open_with_system(paths.base());
}
