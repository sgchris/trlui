use std::path::PathBuf;
use std::time::{Duration, Instant};

use sqlx::postgres::{PgConnectOptions, PgDatabaseError, PgSslMode};
use sqlx::{ConnectOptions, Connection, Executor, PgConnection, Row};

use crate::model::{DbError, ErrorKind, PostgresConfig, ServerInfo, SslMode, TxState};

pub(super) struct PostgresDb {
    conn: PgConnection,
    pid: i32,
    options: PgConnectOptions,
    timeout: Duration,
    tx: TxState,
    tmp_dir: PathBuf,
}

/// Every setting is given here, so `PGUSER`, `PGPASSWORD` and `~/.pgpass` have
/// no effect.
pub(super) fn connect_options(c: &PostgresConfig, os_user: &str) -> PgConnectOptions {
    let username = c.username.as_deref().filter(|name| !name.is_empty());
    let ssl_mode = match c.ssl_mode {
        SslMode::Disable => PgSslMode::Disable,
        SslMode::Prefer => PgSslMode::Prefer,
        // `sqlx` accepts any certificate for `Require`, CA file or not.
        SslMode::Require if c.ssl_root_cert.is_some() => PgSslMode::VerifyCa,
        SslMode::Require => PgSslMode::Require,
        SslMode::VerifyCa => PgSslMode::VerifyCa,
        SslMode::VerifyFull => PgSslMode::VerifyFull,
    };
    let mut options = PgConnectOptions::new_without_pgpass()
        .host(&c.host)
        .port(c.port)
        .database(&c.database)
        .username(username.unwrap_or(os_user))
        .password(c.password.as_ref().map_or("", |p| p.expose()))
        .ssl_mode(ssl_mode)
        .application_name("Trlui")
        .disable_statement_logging();
    for (kind, path) in certificates(c) {
        options = match kind {
            "CA certificate" => options.ssl_root_cert(path),
            "client certificate" => options.ssl_client_cert(path),
            _ => options.ssl_client_key(path),
        };
    }
    if c.read_only {
        options = options.options([("default_transaction_read_only", "on")]);
    }
    options
}

/// The files that the SSL mode uses.
fn certificates(c: &PostgresConfig) -> impl Iterator<Item = (&'static str, &PathBuf)> {
    let root = !matches!(c.ssl_mode, SslMode::Disable | SslMode::Prefer);
    let client = c.ssl_mode != SslMode::Disable;
    [
        ("CA certificate", &c.ssl_root_cert, root),
        ("client certificate", &c.ssl_client_cert, client),
        ("client key", &c.ssl_client_key, client),
    ]
    .into_iter()
    .filter_map(|(kind, path, used)| Some((kind, path.as_ref().filter(|_| used)?)))
}

pub(super) fn map_error(e: sqlx::Error) -> DbError {
    match e {
        sqlx::Error::Database(e) => {
            let Some(pg) = e.try_downcast_ref::<PgDatabaseError>() else {
                return DbError::new(ErrorKind::Query, e.message());
            };
            let code = pg.code();
            let kind = match code {
                "28P01" | "28000" => ErrorKind::Auth,
                "57014" => ErrorKind::Cancelled,
                "57P01" => ErrorKind::ConnectionLost,
                c if c.starts_with("08") => ErrorKind::ConnectionLost,
                _ => ErrorKind::Query,
            };
            DbError {
                code: Some(code.to_string()),
                detail: pg.detail().map(str::to_string),
                hint: pg.hint().map(str::to_string),
                ..DbError::new(kind, pg.message())
            }
        }
        e @ (sqlx::Error::Io(_) | sqlx::Error::Protocol(_)) => {
            DbError::new(ErrorKind::ConnectionLost, e.to_string())
        }
        e => DbError::new(ErrorKind::Query, e.to_string()),
    }
}

/// Anything but a rejected login means there is no connection.
fn connect_error(e: sqlx::Error, c: &PostgresConfig) -> DbError {
    let to = format!("{}:{}", c.host, c.port);
    match e {
        sqlx::Error::Io(e) => DbError::new(ErrorKind::Connect, format!("Can't connect to {to}: {e}")),
        sqlx::Error::Tls(e) => DbError::new(
            ErrorKind::Connect,
            format!("Can't connect to {to} securely: {e}"),
        ),
        e => {
            let mut error = map_error(e);
            if error.kind != ErrorKind::Auth {
                error.kind = ErrorKind::Connect;
            }
            error
        }
    }
}

fn os_user() -> String {
    std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).unwrap_or_default()
}

/// The backend's process ID and the server's version.
async fn hello(conn: &mut PgConnection) -> Result<(i32, String), sqlx::Error> {
    let row = conn
        .fetch_one(sqlx::raw_sql(
            "select pg_backend_pid(), current_setting('server_version')",
        ))
        .await?;
    // Such as "17.2 (Debian 17.2-1)".
    let version: String = row.try_get_unchecked(1)?;
    let version = version.split(' ').next().unwrap_or_default();
    Ok((
        row.try_get_unchecked::<String, _>(0)?
            .parse()
            .map_err(|e| sqlx::Error::Protocol(format!("backend PID: {e}")))?,
        format!("PostgreSQL {version}"),
    ))
}

/// `sqlx` has no connect timeout.
async fn open(
    options: &PgConnectOptions,
    c: &PostgresConfig,
) -> Result<(PgConnection, i32, String), DbError> {
    let attempt = async {
        let mut conn = options.connect().await?;
        let (pid, version) = hello(&mut conn).await?;
        Ok((conn, pid, version))
    };
    let timeout = async {
        smol::Timer::after(Duration::from_secs(c.connect_timeout_secs.into())).await;
        Err(DbError::new(
            ErrorKind::Connect,
            format!(
                "No answer from {}:{} after {} s",
                c.host, c.port, c.connect_timeout_secs
            ),
        ))
    };
    smol::future::or(
        async { attempt.await.map_err(|e| connect_error(e, c)) },
        timeout,
    )
    .await
}

impl PostgresDb {
    pub(super) async fn connect(
        c: &PostgresConfig,
        tmp_dir: PathBuf,
    ) -> Result<(Self, ServerInfo), DbError> {
        let started = Instant::now();
        if let Some((kind, path)) = certificates(c).find(|(_, path)| !path.exists()) {
            return Err(DbError::new(
                ErrorKind::Connect,
                format!("The {kind} wasn't found: {}", path.display()),
            ));
        }
        let options = connect_options(c, &os_user());
        let (conn, pid, version) = open(&options, c).await?;
        let db = Self {
            conn,
            pid,
            options,
            timeout: Duration::from_secs(c.connect_timeout_secs.into()),
            tx: TxState::None,
            tmp_dir,
        };
        let info = ServerInfo {
            version,
            elapsed: started.elapsed(),
        };
        Ok((db, info))
    }

    pub(super) fn tx_state(&self) -> TxState {
        self.tx
    }

    pub(super) async fn close(self) {
        if let Err(e) = self.conn.close().await {
            tracing::warn!("closing PostgreSQL failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use sqlx::postgres::PgSslMode;

    use super::*;
    use crate::model::SslMode;

    #[test]
    fn os_user_when_username_is_empty() {
        let user = |username: Option<&str>| {
            let config = PostgresConfig {
                username: username.map(str::to_string),
                ..Default::default()
            };
            connect_options(&config, "ada").get_username().to_string()
        };
        assert_eq!(user(None), "ada");
        assert_eq!(user(Some("")), "ada");
        assert_eq!(user(Some("grace")), "grace");
    }

    #[test]
    fn every_ssl_mode_is_mapped() {
        let mode = |ssl_mode, ca: Option<&str>| {
            let config = PostgresConfig {
                ssl_mode,
                ssl_root_cert: ca.map(PathBuf::from),
                ..Default::default()
            };
            format!("{:?}", connect_options(&config, "ada").get_ssl_mode())
        };
        let want = |m: PgSslMode| format!("{m:?}");
        for ca in [None, Some("ca.crt")] {
            assert_eq!(mode(SslMode::Disable, ca), want(PgSslMode::Disable));
            assert_eq!(mode(SslMode::Prefer, ca), want(PgSslMode::Prefer));
            assert_eq!(mode(SslMode::VerifyCa, ca), want(PgSslMode::VerifyCa));
            assert_eq!(mode(SslMode::VerifyFull, ca), want(PgSslMode::VerifyFull));
        }
        assert_eq!(mode(SslMode::Require, None), want(PgSslMode::Require));
        assert_eq!(
            mode(SslMode::Require, Some("ca.crt")),
            want(PgSslMode::VerifyCa)
        );
    }

    #[test]
    fn the_target_is_set_from_the_config() {
        let config = PostgresConfig {
            host: "db.example.com".into(),
            port: 6000,
            database: "shop".into(),
            ..Default::default()
        };
        let options = connect_options(&config, "ada");
        assert_eq!(
            (options.get_host(), options.get_port(), options.get_database()),
            ("db.example.com", 6000, Some("shop"))
        );
        assert_eq!(options.get_application_name(), Some("Trlui"));
        assert_eq!(options.get_options(), None);
        let read_only = PostgresConfig {
            read_only: true,
            ..config
        };
        assert_eq!(
            connect_options(&read_only, "ada").get_options(),
            Some("-c default_transaction_read_only=on")
        );
    }
}
