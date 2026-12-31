//! The Database tab: everything it needs, and nothing from the other screens.

mod completion;
mod chat_panel;
pub mod claude;
mod connection_form;
pub mod editor;
pub mod export;
pub mod form_model;
pub mod grid;
pub mod json_view;
pub mod login_dialog;
pub mod results;
pub mod run;
pub mod screen;
pub mod selection;
pub mod session;
pub mod state;
pub mod tab_bar;
pub mod top_bar;
pub mod value_panel;
pub mod view;

#[cfg(test)]
pub(crate) mod test_support;
