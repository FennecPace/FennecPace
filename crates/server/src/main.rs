//! The server program. Everything is set by environment variables, as in a container:
//!
//! - `FENNECPACE_DATA`: the folder of the database and the certificate (`/data`).
//! - `FENNECPACE_BACKUP`: the folder for the nightly backups (`/backup`), best on another disk.
//! - `FENNECPACE_BACKUP_PASSPHRASE_FILE`: a file with the backup passphrase. Without it no
//!   backup is made, and the log says so.
//! - `FENNECPACE_LISTEN`: address and port (`0.0.0.0:8443`).
//! - `FENNECPACE_PLAIN_HTTP=1`: no TLS, for a reverse proxy that does it.
//! - `FENNECPACE_ADDRESS`: the address devices use, for the link of the first start.
//!
//! `fennecpace-server` serves; `backup` makes a backup now; `restore <file>` puts one back while
//! the server is stopped; `invite` prints an invite; `health` says whether the server answers.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use axum_server::Handle;
use axum_server::tls_rustls::RustlsConfig;
use fennecpace_server::api::{self, Shared, now_ms};
use fennecpace_server::backup;
use fennecpace_server::manage::Manage;
use fennecpace_server::store::Store;
use fennecpace_server::{VERSION, keys, log, tls};
use fennecpace_sync::link::{Fingerprint, Link, Purpose, address};

/// How long requests under way may take when the server is stopped.
const STOP_WAIT: Duration = Duration::from_secs(5);
const HOUR: Duration = Duration::from_secs(60 * 60);
const MINUTE: Duration = Duration::from_secs(60);

struct Config {
    data: PathBuf,
    backup: PathBuf,
    passphrase_file: Option<PathBuf>,
    listen: SocketAddr,
    plain: bool,
    address: Option<String>,
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn set(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

impl Config {
    fn from_env() -> Result<Self> {
        let folder = |name, default: &str| set(name).unwrap_or_else(|| default.to_owned()).into();
        Ok(Self {
            data: folder("FENNECPACE_DATA", "/data"),
            backup: folder("FENNECPACE_BACKUP", "/backup"),
            passphrase_file: set("FENNECPACE_BACKUP_PASSPHRASE_FILE").map(PathBuf::from),
            listen: set("FENNECPACE_LISTEN")
                .as_deref()
                .unwrap_or("0.0.0.0:8443")
                .parse()
                .map_err(|e| format!("FENNECPACE_LISTEN: {e}"))?,
            plain: set("FENNECPACE_PLAIN_HTTP").is_some_and(|v| v == "1"),
            address: set("FENNECPACE_ADDRESS")
                .map(|typed| address(&typed).ok_or("FENNECPACE_ADDRESS is no https address"))
                .transpose()?,
        })
    }

    fn manage(&self, passphrase: Option<String>, fingerprint: Option<Fingerprint>) -> Manage {
        Manage {
            data: self.data.clone(),
            folder: self.backup.clone(),
            passphrase,
            fingerprint,
            address: self.address.clone(),
            started_ms: now_ms(),
            ..Manage::default()
        }
    }

    fn database(&self) -> PathBuf {
        self.data.join(backup::DATABASE)
    }

    /// The backup passphrase; `None` if none is set.
    fn passphrase(&self) -> Result<Option<String>> {
        let Some(path) = &self.passphrase_file else {
            return Ok(None);
        };
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("the backup passphrase in {}: {e}", path.display()))?;
        let text = text.trim();
        if text.chars().count() < backup::PASSPHRASE_CHARS {
            return Err(format!(
                "the backup passphrase needs at least {} characters",
                backup::PASSPHRASE_CHARS
            )
            .into());
        }
        Ok(Some(text.to_owned()))
    }
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let result = Config::from_env().and_then(|config| match words[..] {
        [] => serve(config),
        ["backup"] => back_up_now(&config),
        ["restore", file] => restore(&config, Path::new(file)),
        ["invite"] => invite(&config),
        ["health"] => health(&config),
        _ => Err("usage: fennecpace-server [backup | restore <file> | invite | health]".into()),
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            log::error(&error.to_string());
            ExitCode::FAILURE
        }
    }
}

fn back_up_now(config: &Config) -> Result<()> {
    let pass = config
        .passphrase()?
        .ok_or("FENNECPACE_BACKUP_PASSPHRASE_FILE is not set")?;
    let store = Store::open(&config.database())?;
    // Says itself what became of it.
    config.manage(Some(pass), None).back_up(&store, now_ms())?;
    Ok(())
}

fn restore(config: &Config, file: &Path) -> Result<()> {
    let pass = config
        .passphrase()?
        .ok_or("FENNECPACE_BACKUP_PASSPHRASE_FILE is not set")?;
    backup::restore(file, &pass, &config.data)?;
    println!("Restored. What was there is kept as *.before-restore. Start the server now.");
    Ok(())
}

fn invite(config: &Config) -> Result<()> {
    let mut store = Store::open(&config.database())?;
    if store.is_new()? {
        return Err("make the first account with the code in the server's log".into());
    }
    let print = if config.plain {
        None
    } else {
        Some(tls::identity(&config.data)?.fingerprint)
    };
    show_link(config, print, &store.invite(now_ms())?);
    Ok(())
}

fn show_link(config: &Config, fingerprint: Option<Fingerprint>, code: &str) {
    println!("Code: {code}");
    if let Some(print) = fingerprint {
        println!("Certificate: {}", print.to_hex());
    }
    if let Some(link) = invite_link(config, fingerprint, code) {
        println!("Link: {link}");
    }
}

/// The link a device opens; `None` without an address.
fn invite_link(config: &Config, fingerprint: Option<Fingerprint>, code: &str) -> Option<String> {
    let link = Link {
        purpose: Purpose::Invite,
        code: code.to_owned(),
        fingerprint,
        address: config.address.clone()?,
    };
    Some(link.to_text())
}

/// Whether something listens on the server's port.
fn health(config: &Config) -> Result<()> {
    let at = SocketAddr::from(([127, 0, 0, 1], config.listen.port()));
    std::net::TcpStream::connect_timeout(&at, Duration::from_secs(3))?;
    Ok(())
}

fn serve(config: Config) -> Result<()> {
    log::as_json();
    std::fs::create_dir_all(&config.data)?;
    log::keep_in(&config.data)?;
    // A wrong passphrase setting ends the start, not the first night.
    let passphrase = config.passphrase()?;
    let store = Store::open(&config.database())?;
    let identity = (!config.plain)
        .then(|| tls::identity(&config.data))
        .transpose()?;
    let fingerprint = identity.as_ref().map(|i| i.fingerprint);
    let setup = keys::code::<16>()?;
    if store.is_new()? {
        log::first_start(
            &setup,
            fingerprint.map(|print| print.to_hex()).as_deref(),
            invite_link(&config, fingerprint, &setup).as_deref(),
        );
    }
    if passphrase.is_none() {
        log::warning("NO BACKUPS: FENNECPACE_BACKUP_PASSPHRASE_FILE is not set");
    }
    let manage = config.manage(passphrase, fingerprint);
    let shared = Shared::new(store, &setup, manage);
    tokio::runtime::Runtime::new()?.block_on(async {
        tokio::spawn(nightly(shared.clone()));
        let handle = Handle::new();
        tokio::spawn({
            let handle = handle.clone();
            async move {
                stop_asked().await;
                log::info("Stopping");
                handle.graceful_shutdown(Some(STOP_WAIT));
            }
        });
        let app = api::router(shared).into_make_service();
        let address = config
            .address
            .as_deref()
            .unwrap_or("not set (FENNECPACE_ADDRESS)");
        log::info(&format!(
            "Version {VERSION} started. Address for devices: {address}. Listening on {}",
            config.listen
        ));
        match identity {
            Some(identity) => {
                axum_server::bind_rustls(config.listen, RustlsConfig::from_config(identity.config))
                    .handle(handle)
                    .serve(app)
                    .await
            }
            None => {
                axum_server::bind(config.listen)
                    .handle(handle)
                    .serve(app)
                    .await
            }
        }
    })?;
    Ok(())
}

/// The backup when it is due, and the trash emptied. Looks every minute; after a failure only
/// an hour later. A server that was off catches up.
async fn nightly(shared: Shared) {
    loop {
        let result = shared.nightly().await;
        tokio::time::sleep(if result.is_err() { HOUR } else { MINUTE }).await;
    }
}

/// Ctrl+C, or the container being stopped.
async fn stop_asked() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = term.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
