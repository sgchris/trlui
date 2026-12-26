//! What the connection form holds, and how it becomes a connection.

use std::fmt;
use std::path::{Path, PathBuf};

use trlui_core::ids::ConnectionId;
use trlui_db::model::{ConnectionConfig, Password, PostgresConfig, SqliteConfig, SslMode, Target};
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormKind {
    Postgres,
    Sqlite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Field {
    Name,
    Host,
    Port,
    Database,
    Username,
    Password,
    RootCert,
    ClientCert,
    ClientKey,
    Timeout,
    Path,
    BusyTimeout,
}

/// Every field as typed. Both kinds are kept, so switching loses nothing.
#[derive(Clone, PartialEq)]
pub struct FormValues {
    pub kind: FormKind,
    pub name: String,
    pub host: String,
    pub port: String,
    pub database: String,
    pub username: String,
    pub password: String,
    pub save_password: bool,
    pub ssl_mode: SslMode,
    pub root_cert: String,
    pub client_cert: String,
    pub client_key: String,
    pub timeout: String,
    pub path: String,
    pub create_if_missing: bool,
    pub foreign_keys: bool,
    pub busy_timeout: String,
    pub read_only: bool,
}

/// Without the password.
impl fmt::Debug for FormValues {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FormValues")
            .field("kind", &self.kind)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

pub fn root_cert_applies(mode: SslMode) -> bool {
    matches!(mode, SslMode::Require | SslMode::VerifyCa | SslMode::VerifyFull)
}

fn typed_path(text: &str) -> Option<PathBuf> {
    let text = text.trim();
    (!text.is_empty()).then(|| PathBuf::from(text))
}

fn number(text: &str, low: u16, high: u16) -> Option<u16> {
    text.trim()
        .parse()
        .ok()
        .filter(|n| (low..=high).contains(n))
}

fn path_text(path: &Option<PathBuf>) -> String {
    path.as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_default()
}

impl FormValues {
    pub fn new(kind: FormKind) -> Self {
        let pg = PostgresConfig::default();
        let lite = SqliteConfig::default();
        Self {
            kind,
            name: String::new(),
            host: pg.host,
            port: pg.port.to_string(),
            database: String::new(),
            username: String::new(),
            password: String::new(),
            save_password: pg.save_password,
            ssl_mode: pg.ssl_mode,
            root_cert: String::new(),
            client_cert: String::new(),
            client_key: String::new(),
            timeout: pg.connect_timeout_secs.to_string(),
            path: String::new(),
            create_if_missing: lite.create_if_missing,
            foreign_keys: lite.foreign_keys,
            busy_timeout: lite.busy_timeout_secs.to_string(),
            read_only: true,
        }
    }

    pub fn from_config(c: &ConnectionConfig) -> Self {
        let mut f = match &c.target {
            Target::Postgres(pg) => Self {
                host: pg.host.clone(),
                port: pg.port.to_string(),
                database: pg.database.clone(),
                username: pg.username.clone().unwrap_or_default(),
                password: pg
                    .password
                    .as_ref()
                    .map(|p| p.expose().to_string())
                    .unwrap_or_default(),
                save_password: pg.save_password,
                ssl_mode: pg.ssl_mode,
                root_cert: path_text(&pg.ssl_root_cert),
                client_cert: path_text(&pg.ssl_client_cert),
                client_key: path_text(&pg.ssl_client_key),
                timeout: pg.connect_timeout_secs.to_string(),
                read_only: pg.read_only,
                ..Self::new(FormKind::Postgres)
            },
            Target::Sqlite(lite) => Self {
                path: lite.path.display().to_string(),
                create_if_missing: lite.create_if_missing,
                foreign_keys: lite.foreign_keys,
                busy_timeout: lite.busy_timeout_secs.to_string(),
                read_only: lite.read_only,
                ..Self::new(FormKind::Sqlite)
            },
        };
        f.name = c.name.clone();
        f
    }

    pub fn duplicate_of(c: &ConnectionConfig) -> Self {
        let mut f = Self::from_config(c);
        f.name = format!("{} copy", f.name);
        f
    }

    /// "shop@localhost", or the file name.
    pub fn suggested_name(&self) -> String {
        match self.kind {
            FormKind::Postgres => {
                let database = self.database.trim();
                if database.is_empty() {
                    String::new()
                } else {
                    format!("{database}@{}", self.host.trim())
                }
            }
            FormKind::Sqlite => Path::new(self.path.trim())
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        }
    }

    /// Where to connect, whatever the name.
    pub fn target(&self) -> Result<Target, Vec<(Field, String)>> {
        let mut errors = Vec::new();
        let mut bad = |field: Field, why: &str| errors.push((field, why.to_string()));
        let target = match self.kind {
            FormKind::Postgres => {
                if self.host.trim().is_empty() {
                    bad(Field::Host, "Enter a host");
                }
                let port = number(&self.port, 1, u16::MAX);
                if port.is_none() {
                    bad(Field::Port, "Use a port from 1 to 65535");
                }
                if self.database.trim().is_empty() {
                    bad(Field::Database, "Enter a database");
                }
                let client = self.ssl_mode != SslMode::Disable;
                let cert = client.then(|| typed_path(&self.client_cert)).flatten();
                let key = client.then(|| typed_path(&self.client_key)).flatten();
                if cert.is_some() != key.is_some() {
                    bad(
                        Field::ClientKey,
                        "Choose both the certificate and the key, or neither",
                    );
                }
                let timeout = number(&self.timeout, 1, 300);
                if timeout.is_none() {
                    bad(Field::Timeout, "Use a timeout from 1 to 300 seconds");
                }
                let username = self.username.trim();
                Target::Postgres(PostgresConfig {
                    host: self.host.trim().to_string(),
                    port: port.unwrap_or_default(),
                    database: self.database.trim().to_string(),
                    username: (!username.is_empty()).then(|| username.to_string()),
                    password: (!self.password.is_empty())
                        .then(|| Password::new(self.password.clone())),
                    save_password: self.save_password,
                    ssl_mode: self.ssl_mode,
                    ssl_root_cert: root_cert_applies(self.ssl_mode)
                        .then(|| typed_path(&self.root_cert))
                        .flatten(),
                    ssl_client_cert: cert,
                    ssl_client_key: key,
                    connect_timeout_secs: timeout.unwrap_or_default(),
                    read_only: self.read_only,
                })
            }
            FormKind::Sqlite => {
                if self.path.trim().is_empty() {
                    bad(Field::Path, "Choose a database file");
                }
                let busy = number(&self.busy_timeout, 0, 300);
                if busy.is_none() {
                    bad(Field::BusyTimeout, "Use a timeout from 0 to 300 seconds");
                }
                Target::Sqlite(SqliteConfig {
                    path: PathBuf::from(self.path.trim()),
                    create_if_missing: self.create_if_missing && !self.read_only,
                    read_only: self.read_only,
                    foreign_keys: self.foreign_keys,
                    busy_timeout_secs: busy.unwrap_or_default(),
                })
            }
        };
        if errors.is_empty() {
            Ok(target)
        } else {
            Err(errors)
        }
    }

    pub fn validate(
        &self,
        id: ConnectionId,
        others: &[ConnectionConfig],
    ) -> Result<ConnectionConfig, Vec<(Field, String)>> {
        let name = self.name.trim();
        let taken = others
            .iter()
            .find(|c| c.id != id && c.name.to_lowercase() == name.to_lowercase());
        let name_error = if name.is_empty() {
            Some("Enter a name".to_string())
        } else {
            taken.map(|c| format!("Another connection is called “{}”", c.name))
        };
        match (name_error, self.target()) {
            (None, Ok(target)) => Ok(ConnectionConfig {
                id,
                name: name.to_string(),
                caret: 0,
                scroll_line: 0,
                target,
            }),
            (name_error, target) => {
                let mut errors: Vec<_> = name_error.map(|e| (Field::Name, e)).into_iter().collect();
                errors.extend(target.err().into_iter().flatten());
                Err(errors)
            }
        }
    }
}

fn decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |at: usize| bytes.get(at).and_then(|b| (*b as char).to_digit(16));
        match (bytes[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                i += 3;
            }
            (byte, ..) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The fields of a `postgres://` URL, and the parameters that were ignored.
/// Errors never repeat any of it, since it may hold a password.
pub fn parse_url(url: &str) -> Result<(FormValues, Vec<String>), String> {
    let url = Url::parse(url.trim()).map_err(|_| "That isn't a valid URL".to_string())?;
    if !matches!(url.scheme(), "postgres" | "postgresql") {
        return Err("The URL must start with postgres://".into());
    }
    let mut f = FormValues::new(FormKind::Postgres);
    if let Some(host) = url.host_str().filter(|h| !h.is_empty()) {
        f.host = decoded(host.trim_start_matches('[').trim_end_matches(']'));
    }
    if let Some(port) = url.port() {
        f.port = port.to_string();
    }
    f.database = decoded(url.path().trim_start_matches('/'));
    f.username = decoded(url.username());
    f.password = url.password().map(decoded).unwrap_or_default();
    let mut ignored = Vec::new();
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "sslmode" => {
                f.ssl_mode = match value.as_ref() {
                    "disable" => SslMode::Disable,
                    "prefer" => SslMode::Prefer,
                    "require" => SslMode::Require,
                    "verify-ca" => SslMode::VerifyCa,
                    "verify-full" => SslMode::VerifyFull,
                    _ => return Err("The URL has an unknown sslmode".into()),
                }
            }
            "sslrootcert" => f.root_cert = value.into_owned(),
            "sslcert" => f.client_cert = value.into_owned(),
            "sslkey" => f.client_key = value.into_owned(),
            _ => ignored.push(key.into_owned()),
        }
    }
    Ok((f, ignored))
}

#[cfg(test)]
mod tests {
    use trlui_core::ids::ConnectionId;
    use trlui_db::model::{SslMode, Target};

    use super::*;
    use crate::database::test_support::{postgres, sqlite};

    #[test]
    fn url_fills_fields() {
        let (f, ignored) = parse_url("postgres://ada:p%40ss@db.example.com:6432/shop?sslmode=verify-full&sslrootcert=/ca.pem&foo=1").unwrap();
        assert_eq!(
            (f.host.as_str(), f.port.as_str(), f.database.as_str()),
            ("db.example.com", "6432", "shop")
        );
        assert_eq!((f.username.as_str(), f.password.as_str()), ("ada", "p@ss"));
        assert_eq!(f.ssl_mode, SslMode::VerifyFull);
        assert_eq!(f.root_cert, "/ca.pem");
        assert_eq!(ignored, ["foo"]);
    }

    #[test]
    fn url_without_login() {
        let (f, _) = parse_url("postgresql://localhost/shop").unwrap();
        assert_eq!((f.username.as_str(), f.port.as_str()), ("", "5432"));
    }

    #[test]
    fn bad_url_error_hides_the_url() {
        for url in ["mysql://u:secret@h/d", "secret", "postgres://u:secret@h/d?sslmode=secret"] {
            assert!(!parse_url(url).unwrap_err().contains("secret"), "{url}");
        }
    }

    fn filled() -> FormValues {
        let mut f = FormValues::new(FormKind::Postgres);
        f.name = "Shop".into();
        f.database = "shop".into();
        f
    }

    #[test]
    fn login_is_optional() {
        let config = filled().validate(ConnectionId::new(), &[]).unwrap();
        let Target::Postgres(pg) = config.target else {
            panic!("not postgres");
        };
        assert_eq!((pg.username, pg.password), (None, None));
    }

    #[test]
    fn duplicate_names_ignore_case_but_not_self() {
        let existing = postgres("shop");
        let others = [existing.clone()];
        assert!(filled().validate(existing.id.clone(), &others).is_ok());
        let errors = filled().validate(ConnectionId::new(), &others).unwrap_err();
        assert_eq!(
            errors,
            [(Field::Name, "Another connection is called “shop”".to_string())]
        );
    }

    #[test]
    fn duplicate_copies_password_not_id() {
        let mut f = filled();
        f.password = "s3cret".into();
        let original = f.validate(ConnectionId::new(), &[]).unwrap();
        let copy = FormValues::duplicate_of(&original);
        assert_eq!(copy.name, "Shop copy");
        assert_eq!(copy.password, "s3cret");
        assert!(!format!("{copy:?}").contains("s3cret"));
    }

    #[test]
    fn errors_name_their_fields() {
        let mut f = FormValues::new(FormKind::Postgres);
        f.host = " ".into();
        f.port = "70000".into();
        f.timeout = "0".into();
        f.client_cert = "/c.pem".into();
        let errors = f.validate(ConnectionId::new(), &[]).unwrap_err();
        let fields: Vec<Field> = errors.iter().map(|(field, _)| *field).collect();
        assert_eq!(
            fields,
            [
                Field::Name,
                Field::Host,
                Field::Port,
                Field::Database,
                Field::ClientKey,
                Field::Timeout
            ]
        );
        assert_eq!(errors[1].1, "Enter a host");
        assert_eq!(errors[2].1, "Use a port from 1 to 65535");
        assert_eq!(
            errors[4].1,
            "Choose both the certificate and the key, or neither"
        );
    }

    #[test]
    fn suggested_names() {
        let mut f = FormValues::new(FormKind::Postgres);
        assert_eq!(f.suggested_name(), "");
        f.database = "shop".into();
        assert_eq!(f.suggested_name(), "shop@localhost");
        let mut f = FormValues::new(FormKind::Sqlite);
        f.path = "/a/app.sqlite".into();
        assert_eq!(f.suggested_name(), "app.sqlite");
    }

    #[test]
    fn a_new_connection_is_read_only() {
        for kind in [FormKind::Postgres, FormKind::Sqlite] {
            assert!(FormValues::new(kind).read_only);
        }
    }

    #[test]
    fn a_config_round_trips_and_read_only_creates_nothing() {
        let config = sqlite("a", "/a.db");
        let mut f = FormValues::from_config(&config);
        assert_eq!(f.validate(config.id.clone(), &[]).unwrap().target, config.target);
        f.read_only = true;
        let Target::Sqlite(lite) = f.validate(config.id, &[]).unwrap().target else {
            panic!("not sqlite");
        };
        assert!(!lite.create_if_missing);
    }
}
