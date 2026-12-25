//! Native menu bar. Call after every `bind_keys` so key equivalents appear.

use gpui::{App, Menu, MenuItem, OsAction};
use gpui_component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};

use crate::actions::{
    About, AddProject, CloseWindow, HideApp, InstallCli, NewSession, NewTerminal,
    OpenConfigFolder, Quit, ToggleSidebar,
};

pub fn install_menus(cx: &mut App) {
    cx.set_menus([
        Menu::new("Trlui").items([
            MenuItem::action("About Trlui", About),
            MenuItem::separator(),
            MenuItem::action("Install 'trlui' Shell Command…", InstallCli),
            MenuItem::action("Open Config Folder", OpenConfigFolder),
            MenuItem::separator(),
            MenuItem::action("Hide Trlui", HideApp),
            MenuItem::separator(),
            MenuItem::action("Quit Trlui", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Session", NewSession),
            MenuItem::action("New Terminal", NewTerminal),
            MenuItem::action("Add Project…", AddProject),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("View").items([MenuItem::action("Toggle Sidebar", ToggleSidebar)]),
    ]);
}
