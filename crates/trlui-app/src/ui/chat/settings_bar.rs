//! The session's model, effort and mode pickers under the composer text (Spec §7.4).

use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, px};
use gpui_component::Disableable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::h_flex;
use gpui_component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use trlui_core::claude::ModelInfo;
use trlui_core::config::{SessionMode, SessionSettings};

use super::ChatView;
use crate::state::DEFAULT_MODEL;
use crate::theme::{META_FONT_SIZE, color, tokens};

const DEFAULT_MODEL_LABEL: &str = "Default model";
const DEFAULT_EFFORT_LABEL: &str = "Default effort";
const OLDER_LABEL: &str = "Older models";
const LOADING_LABEL: &str = "Loading models…";

fn find<'a>(models: &'a [ModelInfo], picked: Option<&str>) -> Option<&'a ModelInfo> {
    models.iter().find(|m| m.value == picked.unwrap_or(DEFAULT_MODEL))
}

fn model_label(models: &[ModelInfo], picked: Option<&str>) -> String {
    match picked {
        None | Some(DEFAULT_MODEL) => DEFAULT_MODEL_LABEL.into(),
        Some(v) => find(models, picked).map_or_else(|| v.to_string(), |m| m.display_name.clone()),
    }
}

fn effort_label(level: &str) -> String {
    match level {
        "xhigh" => "Extra high".into(),
        other => {
            let mut c = other.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        }
    }
}

/// The effort levels to offer. `None` hides the picker: the model has none.
fn efforts(models: &[ModelInfo], picked: &SessionSettings) -> Option<Vec<String>> {
    match find(models, picked.model.as_deref()) {
        Some(m) => (!m.effort_levels.is_empty()).then(|| m.effort_levels.clone()),
        // Not listed (yet): keep showing a saved level.
        None => picked.effort.is_some().then(Vec::new),
    }
}

/// `settings` with another model, without an effort that model cannot take.
fn with_model(mut settings: SessionSettings, value: &str, models: &[ModelInfo]) -> SessionSettings {
    settings.model = (value != DEFAULT_MODEL).then(|| value.to_string());
    if let Some(m) = find(models, settings.model.as_deref())
        && settings.effort.as_ref().is_some_and(|e| !m.effort_levels.contains(e))
    {
        settings.effort = None;
    }
    settings
}

fn picker(id: &'static str, label: String, disabled: bool) -> Button {
    Button::new(id)
        .ghost()
        .label(label)
        .dropdown_caret(true)
        .disabled(disabled)
        .h(px(28.0))
        .px(px(8.0))
        .text_size(px(META_FONT_SIZE))
        .text_color(color(tokens::TEXT_MUTED))
}

impl ChatView {
    /// A menu row that saves `next` as this session's settings.
    fn choice(
        &self,
        label: impl Into<gpui::SharedString>,
        checked: bool,
        next: SessionSettings,
    ) -> impl Fn(&ChatView) -> PopupMenuItem {
        let label = label.into();
        move |view: &ChatView| {
            let (state, id, next) = (view.app_state.clone(), view.session_id.clone(), next.clone());
            PopupMenuItem::new(label.clone()).checked(checked).on_click(move |_, _, cx| {
                state.update(cx, |s, cx| s.set_session_settings(&id, next.clone(), cx));
            })
        }
    }

    fn model_items(&self, models: &[ModelInfo], now: &SessionSettings, older: bool) -> Vec<PopupMenuItem> {
        models
            .iter()
            .filter(|m| m.older == older)
            .map(|m| {
                let value = now.model.as_deref().unwrap_or(DEFAULT_MODEL);
                let next = with_model(now.clone(), &m.value, models);
                self.choice(m.display_name.clone(), m.value == value, next)(self)
            })
            .collect()
    }

    pub(super) fn render_settings_bar(&mut self, running: bool, cx: &mut Context<Self>) -> AnyElement {
        let state = self.app_state.read(cx);
        let models = state.models().to_vec();
        let picked = state.session_settings(&self.session_id);
        let mode = state.defaults().session_mode(picked.mode);
        let view = cx.entity();

        let model = picker("pick-model", model_label(&models, picked.model.as_deref()), running)
            .dropdown_menu({
                let (view, models, now) = (view.clone(), models.clone(), picked.clone());
                move |mut menu: PopupMenu, window, cx| {
                    if models.is_empty() {
                        return menu.label(LOADING_LABEL);
                    }
                    for item in view.read(cx).model_items(&models, &now, false) {
                        menu = menu.item(item);
                    }
                    if models.iter().any(|m| m.older) {
                        let (view, models, now) = (view.clone(), models.clone(), now.clone());
                        menu = menu.separator().submenu(OLDER_LABEL, window, cx, move |mut sub, _, cx| {
                            for item in view.read(cx).model_items(&models, &now, true) {
                                sub = sub.item(item);
                            }
                            sub
                        });
                    }
                    menu
                }
            });

        let effort = efforts(&models, &picked).map(|levels| {
            let label = picked.effort.as_deref().map_or(DEFAULT_EFFORT_LABEL.into(), effort_label);
            picker("pick-effort", label, running).dropdown_menu({
                let (view, now) = (view.clone(), picked.clone());
                move |mut menu: PopupMenu, _, cx| {
                    let this = view.read(cx);
                    let default = SessionSettings { effort: None, ..now.clone() };
                    menu = menu.item(this.choice(DEFAULT_EFFORT_LABEL, now.effort.is_none(), default)(this));
                    for level in &levels {
                        let next = SessionSettings { effort: Some(level.clone()), ..now.clone() };
                        let checked = now.effort.as_ref() == Some(level);
                        menu = menu.item(this.choice(effort_label(level), checked, next)(this));
                    }
                    menu
                }
            })
        });

        let mode_label = match mode {
            SessionMode::Auto => "Auto",
            SessionMode::Plan => "Plan",
        };
        let mode_picker = picker("pick-mode", mode_label.into(), running).dropdown_menu({
            let now = picked.clone();
            move |mut menu: PopupMenu, _, cx| {
                let this = view.read(cx);
                for (label, value) in [
                    ("Auto: work without asking", SessionMode::Auto),
                    ("Plan: propose before changing", SessionMode::Plan),
                ] {
                    let next = SessionSettings { mode: Some(value), ..now.clone() };
                    menu = menu.item(this.choice(label, mode == value, next)(this));
                }
                menu
            }
        });

        h_flex()
            .min_w_0()
            .gap_1()
            .child(model)
            .children(effort)
            .child(mode_picker)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models() -> Vec<ModelInfo> {
        let m = |value: &str, name: &str, efforts: &[&str]| ModelInfo {
            value: value.into(),
            display_name: name.into(),
            effort_levels: efforts.iter().map(|e| e.to_string()).collect(),
            older: false,
        };
        vec![
            m("default", "Default", &["low", "high"]),
            m("opus", "Opus 5.6", &["low", "max"]),
            m("haiku-old", "Haiku 4.5", &[]),
        ]
    }

    #[test]
    fn labels() {
        assert_eq!(model_label(&models(), None), "Default model");
        assert_eq!(model_label(&models(), Some("opus")), "Opus 5.6");
        assert_eq!(model_label(&[], Some("opus")), "opus");
        assert_eq!(effort_label("low"), "Low");
        assert_eq!(effort_label("xhigh"), "Extra high");
    }

    #[test]
    fn picking_a_model_drops_an_effort_it_lacks() {
        let high = SessionSettings { effort: Some("high".into()), ..Default::default() };
        assert_eq!(with_model(high.clone(), "opus", &models()).effort, None);
        assert_eq!(with_model(high.clone(), "default", &models()), high);
        let low = SessionSettings { effort: Some("low".into()), ..Default::default() };
        let picked = with_model(low, "opus", &models());
        assert_eq!((picked.model.as_deref(), picked.effort.as_deref()), (Some("opus"), Some("low")));
    }

    #[test]
    fn effort_is_hidden_for_models_without_it() {
        let pick = |model: Option<&str>, effort: Option<&str>| SessionSettings {
            model: model.map(String::from),
            effort: effort.map(String::from),
            mode: None,
        };
        assert_eq!(efforts(&models(), &pick(Some("haiku-old"), None)), None);
        assert_eq!(efforts(&models(), &pick(None, None)).unwrap(), ["low", "high"]);
        assert_eq!(efforts(&[], &pick(None, None)), None);
        assert_eq!(efforts(&[], &pick(None, Some("low"))), Some(Vec::new()));
    }
}
