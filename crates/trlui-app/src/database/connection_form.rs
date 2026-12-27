//! The dialog that creates and edits a connection.

use std::cell::Cell;
use std::collections::HashMap;

use gpui::{
    App, AppContext as _, Context, ElementId, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, PathPromptOptions, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div, px,
    prelude::FluentBuilder as _,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::switch::Switch;
use gpui_component::{Disableable as _, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use trlui_core::ids::ConnectionId;
use trlui_db::driver::Database;
use trlui_db::model::{ConnectionConfig, SslMode, Target};

use super::form_model::{Field, FormKind, FormValues, parse_url, root_cert_applies};
use super::run::elapsed_text;
use super::state::DbState;
use crate::shell::confirm::{ConfirmSpec, open_confirm};
use crate::theme::{META_FONT_SIZE, Status, color, tokens};

/// The dialog's width.
const WIDTH: f32 = 520.0;
/// Room for the dialog's title and buttons around its scrolling fields.
const AROUND_FIELDS: f32 = 220.0;

const FIELDS: [Field; 12] = [
    Field::Name,
    Field::Host,
    Field::Port,
    Field::Database,
    Field::Username,
    Field::Password,
    Field::RootCert,
    Field::ClientCert,
    Field::ClientKey,
    Field::Timeout,
    Field::Path,
    Field::BusyTimeout,
];

const SSL_MODES: [(SslMode, &str, &str); 5] = [
    (SslMode::Disable, "Disable", "Never encrypt"),
    (SslMode::Prefer, "Prefer", "Encrypt if the server supports it"),
    (
        SslMode::Require,
        "Require",
        "Always encrypt; the certificate is checked only if a CA file is given",
    ),
    (
        SslMode::VerifyCa,
        "Verify CA",
        "Encrypt and check who issued the certificate",
    ),
    (
        SslMode::VerifyFull,
        "Verify full",
        "Verify CA, and check that the host name matches. The safest choice",
    ),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormMode {
    New,
    Edit(ConnectionId),
    Duplicate(ConnectionId),
}

enum Test {
    Idle,
    Testing,
    Passed(String),
    Failed(String),
}

pub struct ConnectionForm {
    db: Entity<DbState>,
    mode: FormMode,
    id: ConnectionId,
    inputs: HashMap<Field, Entity<InputState>>,
    kind: FormKind,
    save_password: bool,
    ssl_mode: SslMode,
    create_if_missing: bool,
    foreign_keys: bool,
    read_only: bool,
    /// The name no longer follows the other fields.
    name_edited: bool,
    errors: Vec<(Field, String)>,
    test: Test,
    test_task: Option<Task<()>>,
    /// What the last pasted URL said.
    note: Option<String>,
    _subscriptions: Vec<Subscription>,
}

pub fn open(db: Entity<DbState>, mode: FormMode, window: &mut Window, cx: &mut App) {
    show(db, mode, window, cx);
}

fn show(
    db: Entity<DbState>,
    mode: FormMode,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ConnectionForm> {
    let title: SharedString = match mode {
        FormMode::New => "New connection",
        FormMode::Edit(_) => "Edit connection",
        FormMode::Duplicate(_) => "Duplicate connection",
    }
    .into();
    let form = cx.new(|cx| ConnectionForm::new(db, mode, window, cx));
    let first = Cell::new(true);
    let shown = form.clone();
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            let form = shown.read(cx);
            let handle = form.input(form.first_field(cx)).focus_handle(cx);
            window.focus(&handle, cx);
        }
        let save = shown.clone();
        dialog
            .title(title.clone())
            .w(px(WIDTH))
            // The form closes the dialog itself once it has saved.
            .on_ok(move |_, window, cx| {
                save.update(cx, |form, cx| form.save(window, cx));
                false
            })
            .child(shown.clone())
    });
    form
}

/// The name of the user logged in to this computer.
fn computer_user() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_default()
}

impl ConnectionForm {
    fn new(db: Entity<DbState>, mode: FormMode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let source = |id: &ConnectionId| db.read(cx).connection(id).cloned();
        let (id, values) = match &mode {
            FormMode::Edit(id) => (
                id.clone(),
                source(id).map(|c| FormValues::from_config(&c)),
            ),
            FormMode::Duplicate(id) => (
                ConnectionId::new(),
                source(id).map(|c| FormValues::duplicate_of(&c)),
            ),
            FormMode::New => (ConnectionId::new(), None),
        };
        let name_edited = values.is_some();
        let values = values.unwrap_or_else(|| FormValues::new(FormKind::Postgres));
        let mut inputs = HashMap::new();
        let mut subscriptions = Vec::new();
        for field in FIELDS {
            let placeholder: SharedString = match field {
                Field::Username => computer_user().into(),
                _ => SharedString::default(),
            };
            let text = text_of(&values, field).to_string();
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(text)
                    .masked(field == Field::Password)
            });
            subscriptions.push(cx.subscribe_in(
                &input,
                window,
                move |this: &mut Self, _, event: &InputEvent, window, cx| {
                    // Enter arrives as the dialog's confirm, see `show`.
                    if let InputEvent::Change = event {
                        this.changed(field, window, cx);
                    }
                },
            ));
            inputs.insert(field, input);
        }
        Self {
            db,
            mode,
            id,
            inputs,
            kind: values.kind,
            save_password: values.save_password,
            ssl_mode: values.ssl_mode,
            create_if_missing: values.create_if_missing,
            foreign_keys: values.foreign_keys,
            read_only: values.read_only,
            name_edited,
            errors: Vec::new(),
            test: Test::Idle,
            test_task: None,
            note: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn input(&self, field: Field) -> &Entity<InputState> {
        &self.inputs[&field]
    }

    /// The first empty required field, else the name.
    fn first_field(&self, cx: &App) -> Field {
        let values = self.values(cx);
        let required: &[Field] = match self.kind {
            FormKind::Postgres => &[Field::Name, Field::Host, Field::Port, Field::Database],
            FormKind::Sqlite => &[Field::Name, Field::Path],
        };
        required
            .iter()
            .copied()
            .find(|f| text_of(&values, *f).trim().is_empty())
            .unwrap_or(Field::Name)
    }

    pub fn values(&self, cx: &App) -> FormValues {
        let text = |field| self.inputs[&field].read(cx).value().to_string();
        FormValues {
            kind: self.kind,
            name: text(Field::Name),
            host: text(Field::Host),
            port: text(Field::Port),
            database: text(Field::Database),
            username: text(Field::Username),
            password: text(Field::Password),
            save_password: self.save_password,
            ssl_mode: self.ssl_mode,
            root_cert: text(Field::RootCert),
            client_cert: text(Field::ClientCert),
            client_key: text(Field::ClientKey),
            timeout: text(Field::Timeout),
            path: text(Field::Path),
            create_if_missing: self.create_if_missing,
            foreign_keys: self.foreign_keys,
            busy_timeout: text(Field::BusyTimeout),
            read_only: self.read_only,
        }
    }

    fn set_text(&self, field: Field, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.inputs[&field].update(cx, |input, cx| input.set_value(text, window, cx));
    }

    pub fn set_kind(&mut self, kind: FormKind, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.mode, FormMode::Edit(_)) || self.kind == kind {
            return;
        }
        self.kind = kind;
        self.errors.clear();
        self.forget_test();
        self.follow_name(window, cx);
        cx.notify();
    }

    fn forget_test(&mut self) {
        self.test_task = None;
        self.test = Test::Idle;
    }

    fn follow_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.name_edited {
            let name = self.values(cx).suggested_name();
            self.set_text(Field::Name, name, window, cx);
        }
    }

    fn changed(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        self.errors.retain(|(f, _)| *f != field);
        self.forget_test();
        if field == Field::Name {
            let values = self.values(cx);
            self.name_edited = !values.name.is_empty() && values.name != values.suggested_name();
        } else {
            self.follow_name(window, cx);
        }
        cx.notify();
    }

    /// Fill the fields a URL names.
    fn paste_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|item| item.text());
        match parse_url(&text.unwrap_or_default()) {
            Err(why) => self.note = Some(why),
            Ok((url, ignored)) => {
                self.ssl_mode = url.ssl_mode;
                for field in [
                    Field::Host,
                    Field::Port,
                    Field::Database,
                    Field::Username,
                    Field::Password,
                    Field::RootCert,
                    Field::ClientCert,
                    Field::ClientKey,
                ] {
                    self.set_text(field, text_of(&url, field).to_string(), window, cx);
                }
                self.errors.clear();
                self.forget_test();
                self.follow_name(window, cx);
                self.note = (!ignored.is_empty())
                    .then(|| format!("Ignored: {}", ignored.join(", ")));
            }
        }
        cx.notify();
    }

    fn browse(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.first() else {
                return;
            };
            let text = path.display().to_string();
            this.update_in(cx, |form, window, cx| {
                form.set_text(field, text, window, cx);
                form.changed(field, window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn test_connection(&mut self, cx: &mut Context<Self>) {
        let target = match self.values(cx).target() {
            Ok(target) => target,
            Err(errors) => {
                self.errors = errors;
                cx.notify();
                return;
            }
        };
        let config = ConnectionConfig {
            id: self.id.clone(),
            name: String::new(),
            tabs: Default::default(),
            target,
        };
        self.test = Test::Testing;
        let test = cx.background_spawn(async move { Database::test(&config).await });
        self.test_task = Some(cx.spawn(async move |this, cx| {
            let result = test.await;
            this.update(cx, |form, cx| {
                form.test = match result {
                    Ok(info) => Test::Passed(format!(
                        "Connected · {} · {}",
                        info.version,
                        elapsed_text(info.elapsed)
                    )),
                    Err(e) => Test::Failed(e.message),
                };
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let config = self
            .values(cx)
            .validate(self.id.clone(), self.db.read(cx).connections());
        let config = match config {
            Ok(config) => config,
            Err(errors) => {
                if let Some((field, _)) = errors.first() {
                    let handle = self.inputs[field].focus_handle(cx);
                    window.focus(&handle, cx);
                }
                self.errors = errors;
                cx.notify();
                return;
            }
        };
        if self.interrupts(&config.target, cx) {
            let form = cx.entity();
            open_confirm(
                ConfirmSpec {
                    title: "Reconnect now?".into(),
                    body: "This connection is busy. Saving stops its query or download and discards an open transaction.".into(),
                    items: vec![],
                    confirm_label: "Save".into(),
                    destructive: true,
                    focus_cancel: false,
                },
                move |window, cx| {
                    form.update(cx, |form, cx| form.commit(config.clone(), window, cx));
                },
                window,
                cx,
            );
            return;
        }
        self.commit(config, window, cx);
    }

    /// Whether saving would cut off work on the open connection.
    fn interrupts(&self, target: &Target, cx: &App) -> bool {
        let db = self.db.read(cx);
        let changed = db.connection(&self.id).is_some_and(|c| &c.target != target);
        changed
            && db.sessions_of(&self.id).iter().any(|s| s.read(cx).is_busy())
    }

    fn commit(&mut self, config: ConnectionConfig, window: &mut Window, cx: &mut Context<Self>) {
        let id = config.id.clone();
        let session = self.db.update(cx, |db, cx| {
            db.save_connection(config, cx);
            db.select(&id, cx);
            let tab = db.active_tab()?.clone();
            db.session(&tab, cx)
        });
        if let Some(session) = session {
            session.update(cx, |s, cx| s.connect(cx));
        }
        window.close_dialog(cx);
    }

    fn field(&self, label: &'static str, field: Field) -> gpui::Div {
        let error = self.errors.iter().find(|(f, _)| *f == field);
        let input = Input::new(&self.inputs[&field]);
        let input = if field == Field::Password {
            input.mask_toggle()
        } else {
            input
        };
        v_flex()
            .gap_1()
            .flex_1()
            .min_w_0()
            .child(muted(label))
            .child(input)
            .children(error.map(|(_, why)| {
                div()
                    .text_size(px(META_FONT_SIZE))
                    .text_color(color(Status::Error.hex()))
                    .child(why.clone())
            }))
    }

    /// A file path with its Browse button.
    fn file(&self, label: &'static str, field: Field, id: &'static str, cx: &mut Context<Self>) -> gpui::Div {
        h_flex()
            .gap_2()
            .items_end()
            .child(self.field(label, field))
            .child(
                Button::new(id)
                    .label("Browse…")
                    .on_click(cx.listener(move |this, _, window, cx| this.browse(field, window, cx))),
            )
    }

    fn switch(
        &self,
        id: &'static str,
        label: &'static str,
        on: bool,
        disabled: bool,
        cx: &mut Context<Self>,
        set: fn(&mut Self, bool),
    ) -> Switch {
        Switch::new(id)
            .label(label)
            .checked(on)
            .disabled(disabled)
            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                set(this, *on);
                this.forget_test();
                cx.notify();
            }))
    }

    /// One of a row of exclusive choices.
    fn choice(id: impl Into<ElementId>, label: &'static str, selected: bool) -> Button {
        Button::new(id)
            .label(label)
            .small()
            .ghost()
            .selected(selected)
            .when(selected, |b| {
                b.bg(color(tokens::SELECTION_BG)).text_color(color(tokens::ACCENT))
            })
    }

    fn postgres_fields(&self, cx: &mut Context<Self>) -> gpui::Div {
        let modes = SSL_MODES.iter().map(|&(mode, label, _)| {
            Self::choice(label, label, self.ssl_mode == mode).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.ssl_mode = mode;
                    this.forget_test();
                    cx.notify();
                },
            ))
        }).collect::<Vec<_>>();
        let help = SSL_MODES
            .iter()
            .find(|(mode, ..)| *mode == self.ssl_mode)
            .map(|(.., help)| *help)
            .unwrap_or_default();
        v_flex()
            .gap_3()
            .child(
                h_flex().child(
                    Button::new("paste-url")
                        .label("Paste URL")
                        .small()
                        .on_click(cx.listener(|this, _, window, cx| this.paste_url(window, cx))),
                ),
            )
            .children(self.note.clone().map(muted))
            .child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(self.field("Host", Field::Host))
                    .child(div().w(px(120.0)).child(self.field("Port", Field::Port))),
            )
            .child(self.field("Database", Field::Database))
            .child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(self.field("Username", Field::Username))
                    .child(self.field("Password", Field::Password)),
            )
            .child(self.switch("save-password", "Save password", self.save_password, false, cx, |f, on| {
                f.save_password = on
            }))
            .child(
                v_flex()
                    .gap_1()
                    .child(muted("SSL mode"))
                    .child(h_flex().gap_1().children(modes))
                    .child(muted(help)),
            )
            .when(root_cert_applies(self.ssl_mode), |form| {
                form.child(self.file("CA certificate", Field::RootCert, "browse-ca", cx))
            })
            .when(self.ssl_mode != SslMode::Disable, |form| {
                form.child(self.file("Client certificate", Field::ClientCert, "browse-cert", cx))
                    .child(self.file("Client key", Field::ClientKey, "browse-key", cx))
            })
            .child(self.field("Connection timeout (seconds)", Field::Timeout))
            .child(self.switch("read-only", "Read-only", self.read_only, false, cx, |f, on| {
                f.read_only = on
            }))
    }

    fn sqlite_fields(&self, cx: &mut Context<Self>) -> gpui::Div {
        v_flex()
            .gap_3()
            .child(self.file("Database file", Field::Path, "browse-db", cx))
            .child(self.switch(
                "create",
                "Create the file if it doesn't exist",
                self.create_if_missing && !self.read_only,
                self.read_only,
                cx,
                |f, on| f.create_if_missing = on,
            ))
            .child(self.switch("read-only", "Read-only", self.read_only, false, cx, |f, on| {
                f.read_only = on
            }))
            .child(self.switch("foreign-keys", "Enforce foreign keys", self.foreign_keys, false, cx, |f, on| {
                f.foreign_keys = on
            }))
            .child(self.field("Busy timeout (seconds)", Field::BusyTimeout))
    }
}

fn muted(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(META_FONT_SIZE))
        .text_color(color(tokens::TEXT_MUTED))
        .child(text.into())
}

fn text_of(values: &FormValues, field: Field) -> &str {
    match field {
        Field::Name => &values.name,
        Field::Host => &values.host,
        Field::Port => &values.port,
        Field::Database => &values.database,
        Field::Username => &values.username,
        Field::Password => &values.password,
        Field::RootCert => &values.root_cert,
        Field::ClientCert => &values.client_cert,
        Field::ClientKey => &values.client_key,
        Field::Timeout => &values.timeout,
        Field::Path => &values.path,
        Field::BusyTimeout => &values.busy_timeout,
    }
}

impl Render for ConnectionForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editing = matches!(self.mode, FormMode::Edit(_));
        let kinds = [(FormKind::Postgres, "PostgreSQL"), (FormKind::Sqlite, "SQLite")];
        let kinds = kinds.map(|(kind, label)| {
            Self::choice(label, label, self.kind == kind)
                .disabled(editing)
                .on_click(cx.listener(move |this, _, window, cx| this.set_kind(kind, window, cx)))
        });
        let kinds: Vec<_> = kinds.into_iter().collect();
        let fields = match self.kind {
            FormKind::Postgres => self.postgres_fields(cx),
            FormKind::Sqlite => self.sqlite_fields(cx),
        };
        let testing = matches!(self.test, Test::Testing);
        let outcome = match &self.test {
            Test::Passed(text) => Some((text.clone(), tokens::SUCCESS)),
            Test::Failed(text) => Some((text.clone(), Status::Error.hex())),
            _ => None,
        };
        let max_fields = f32::from(window.viewport_size().height) - AROUND_FIELDS;
        v_flex()
            .gap_3()
            .child(
                div()
                    .id("connection-fields")
                    .max_h(px(max_fields.max(160.0)))
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .gap_3()
                            .child(h_flex().gap_1().children(kinds))
                            .child(self.field("Name", Field::Name))
                            .child(fields),
                    ),
            )
            .children(outcome.map(|(text, hex)| {
                div()
                    .text_size(px(META_FONT_SIZE))
                    .text_color(color(hex))
                    .child(text)
            }))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("test-connection")
                            .label("Test connection")
                            .loading(testing)
                            .on_click(cx.listener(|this, _, _, cx| this.test_connection(cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("form-cancel")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("form-save")
                            .label("Save")
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use trlui_core::TrluiPaths;

    use super::*;
    use trlui_db::model::TxState;
    use crate::database::test_support::{sqlite, tab};

    struct Fixture<'a> {
        db: Entity<DbState>,
        cx: &'a mut VisualTestContext,
        _dir: tempfile::TempDir,
    }

    fn fixture(cx: &mut TestAppContext) -> Fixture<'_> {
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_reduce_motion(true);
        });
        let dir = tempfile::tempdir().unwrap();
        let paths = TrluiPaths::from_base(dir.path().join(".trlui"));
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| gpui::Empty);
            gpui_component::Root::new(view, window, cx)
        });
        let db = cx.new(|cx| DbState::new(paths, cx));
        Fixture { db, cx, _dir: dir }
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    impl Fixture<'_> {
        fn open(&mut self, mode: FormMode) -> Entity<ConnectionForm> {
            let db = self.db.clone();
            let form = self.cx.update(|window, cx| show(db, mode, window, cx));
            draw(self.cx);
            form
        }

        fn dialog_open(&mut self) -> bool {
            self.cx.update(|window, cx| window.has_active_dialog(cx))
        }

        fn focused(&mut self, form: &Entity<ConnectionForm>, field: Field) -> bool {
            self.cx.update(|window, cx| {
                form.read(cx).input(field).focus_handle(cx).is_focused(window)
            })
        }

        fn type_into(&mut self, form: &Entity<ConnectionForm>, field: Field, text: &str) {
            self.cx.update(|window, cx| {
                let handle = form.read(cx).input(field).focus_handle(cx);
                window.focus(&handle, cx);
            });
            draw(self.cx);
            self.cx.simulate_input(text);
            draw(self.cx);
        }

        fn press(&mut self, key: &str) {
            self.cx.simulate_keystrokes(key);
            draw(self.cx);
        }

        fn names(&mut self) -> Vec<String> {
            let db = self.db.clone();
            self.cx
                .update(|_, cx| db.read(cx).connections().iter().map(|c| c.name.clone()).collect())
        }
    }

    #[gpui::test]
    fn first_input_is_focused_enter_saves_escape_cancels(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let form = f.open(FormMode::New);
        assert!(f.focused(&form, Field::Name));
        // Nothing is filled in yet.
        f.press("enter");
        assert!(f.dialog_open());
        f.press("escape");
        assert!(!f.dialog_open());
        assert!(f.names().is_empty());

        let existing = sqlite("old", f._dir.path().join("old.db"));
        let db = f.db.clone();
        let id = existing.id.clone();
        db.update(f.cx, |db, cx| db.save_connection(existing, cx));
        let form = f.open(FormMode::Edit(id.clone()));
        assert!(f.focused(&form, Field::Name));
        f.press("end");
        f.cx.simulate_input("er");
        draw(f.cx);
        f.press("enter");
        assert!(!f.dialog_open());
        assert_eq!(f.names(), ["older"]);
        f.cx.update(|_, cx| assert_eq!(f.db.read(cx).selected(), Some(&id)));
    }

    #[gpui::test]
    fn switching_kind_keeps_typed_values(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let form = f.open(FormMode::New);
        f.type_into(&form, Field::Database, "shop");
        f.cx.update(|window, cx| form.update(cx, |m, cx| m.set_kind(FormKind::Sqlite, window, cx)));
        draw(f.cx);
        f.type_into(&form, Field::Path, "/a/app.sqlite");
        f.cx.update(|_, cx| {
            assert_eq!(form.read(cx).values(cx).name, "app.sqlite");
        });
        f.cx.update(|window, cx| form.update(cx, |m, cx| m.set_kind(FormKind::Postgres, window, cx)));
        draw(f.cx);
        f.cx.update(|_, cx| {
            let values = form.read(cx).values(cx);
            assert_eq!(values.database, "shop");
            assert_eq!(values.path, "/a/app.sqlite");
            assert_eq!(values.name, "shop@localhost");
        });
    }

    #[gpui::test]
    fn login_dialog_focuses_enter_connects_escape_cancels(cx: &mut TestAppContext) {
        use crate::database::login_dialog;
        use crate::database::session::ConnState;
        use crate::database::test_support::postgres;
        use trlui_db::model::{DbError, ErrorKind, Target};

        let mut f = fixture(cx);
        let config = postgres("shop");
        let (id, tab) = (config.id.clone(), tab(&config));
        let db = f.db.clone();
        let session = db.update(f.cx, |db, cx| {
            db.save_connection(config, cx);
            db.session(&tab, cx).unwrap()
        });
        let fail = |f: &mut Fixture| {
            session.update(f.cx, |s, _| {
                s.conn = ConnState::Failed(DbError::new(ErrorKind::Auth, "password rejected"));
            })
        };
        fail(&mut f);
        // A second tab of the same connection, rejected too.
        let other = db.update(f.cx, |db, cx| {
            let other = db.add_tab(&id, cx).unwrap();
            db.session(&other, cx).unwrap()
        });
        other.update(f.cx, |s, _| {
            s.conn = ConnState::Failed(DbError::new(ErrorKind::Auth, "password rejected"));
        });
        let open = |f: &mut Fixture| {
            let (session, db) = (session.clone(), db.clone());
            let form = f
                .cx
                .update(|window, cx| login_dialog::show(session, db, window, cx));
            draw(f.cx);
            form
        };
        let form = open(&mut f);
        assert!(f.cx.update(|window, cx| form.read(cx).username().focus_handle(cx).is_focused(window)));
        f.cx.simulate_input("ada");
        f.press("escape");
        assert!(!f.dialog_open());
        session.read_with(f.cx, |s, _| assert!(matches!(s.conn(), ConnState::Failed(_))));

        open(&mut f);
        f.cx.simulate_input("ada");
        f.press("enter");
        assert!(!f.dialog_open());
        // The other tab takes the login, without connecting.
        other.read_with(f.cx, |s, _| {
            let Target::Postgres(pg) = &s.config().target else {
                panic!("not postgres");
            };
            assert_eq!(pg.username.as_deref(), Some("ada"));
            assert!(matches!(s.conn(), ConnState::Failed(_)));
        });
        db.read_with(f.cx, |db, _| {
            let Target::Postgres(pg) = &db.connection(&id).unwrap().target else {
                panic!("not postgres");
            };
            assert_eq!(pg.username.as_deref(), Some("ada"));
        });
    }

    #[gpui::test]
    fn editing_warns_about_a_hidden_tab(cx: &mut TestAppContext) {
        let mut f = fixture(cx);
        let config = sqlite("a", f._dir.path().join("a.db"));
        let (id, first) = (config.id.clone(), tab(&config));
        let db = f.db.clone();
        let hidden = db.update(f.cx, |db, cx| {
            db.save_connection(config.clone(), cx);
            let hidden = db.add_tab(&id, cx).unwrap();
            db.activate_tab(&first, cx);
            db.session(&hidden, cx).unwrap()
        });
        hidden.update(f.cx, |s, cx| s.run_now("begin".into(), 0, cx));
        let started = std::time::Instant::now();
        while hidden.read_with(f.cx, |s, _| s.tx() == TxState::None) {
            f.cx.run_until_parked();
            assert!(started.elapsed().as_secs() < 5, "timed out");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let form = f.open(FormMode::Edit(id));
        let mut changed = config.target.clone();
        if let Target::Sqlite(lite) = &mut changed {
            lite.read_only = true;
        }
        form.read_with(f.cx, |form, cx| {
            assert!(form.interrupts(&changed, cx));
            assert!(!form.interrupts(&config.target, cx));
        });
    }
}
