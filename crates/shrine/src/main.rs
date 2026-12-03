//! Shrine: a private osu! server for stable (bancho) and lazer clients.

mod bancho;
mod beatmaps;
mod boards;
mod bots;
mod certs;
mod chat;
mod commands;
mod config;
mod country;
mod crypto;
mod fastdb;
mod fastjson;
mod images;
mod lazer;
mod multiplayer;
mod online;
mod replay;
mod scores;
mod scoring;
mod signalr;
mod state;
mod throttle;
mod username_chars;
mod users;
mod web;
mod webhooks;

// musl's allocator (the static release build) is ~30% slower on Shrine's request mix and
// holds more memory; mimalloc is faster on both libcs and returns memory to the OS.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// SQLite is built with SQLITE_OMIT_AUTOINIT (.cargo/config.toml): otherwise every public
/// allocation call (sqlx copies each column value with one) runs `sqlite3_initialize`, whose
/// already-initialised check is a full memory fence, 6-10% of the CPU on query-heavy pages.
/// Without auto-init SQLite must be initialised once before any other call, so this runs as a
/// constructor, before `main` and before any test, in every binary of this crate.
#[used]
#[cfg_attr(any(target_os = "linux", target_os = "android", target_os = "freebsd"), unsafe(link_section = ".init_array"))]
#[cfg_attr(target_vendor = "apple", unsafe(link_section = "__DATA,__mod_init_func"))]
#[cfg_attr(windows, unsafe(link_section = ".CRT$XCU"))]
static INIT_SQLITE: extern "C" fn() = {
    extern "C" fn init() {
        // SAFETY: called once, before any thread or other SQLite call exists.
        let rc = unsafe { libsqlite3_sys::sqlite3_initialize() };
        assert_eq!(rc, libsqlite3_sys::SQLITE_OK, "sqlite3_initialize failed");
    }
    init
};

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

use crate::config::Config;

#[derive(Parser)]
#[command(name = "shrine", version, about = "A private osu! server for stable and lazer")]
struct Cli {
    /// Path to the configuration file.
    #[arg(short, long, global = true, env = "SHRINE_CONFIG", default_value = "shrine.toml")]
    config: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Write a configuration file: a local setup by default, or with `--behind-proxy` one for a
    /// public server whose HTTPS a reverse proxy or tunnel terminates.
    Init {
        /// Base domain; clients use `c.`, `osu.`, `a.` and `b.<domain>`.
        #[arg(long)]
        domain: Option<String>,
        /// Listen on 127.0.0.1:8080 (plain HTTP) for Caddy, Cloudflare Tunnel or similar.
        #[arg(long)]
        behind_proxy: bool,
    },
    /// Run the server.
    Serve,
    /// Create a local CA and a certificate for the configured domain.
    Certs,
    /// Write a .reg file that trusts the CA for the current Windows or Wine user
    /// (`regedit` on Windows, `wine regedit FILE` for a Wine prefix).
    CaReg {
        /// Output path.
        #[arg(default_value = "shrine-ca.reg")]
        out: PathBuf,
    },
    /// Manage accounts.
    #[command(subcommand)]
    User(UserCommand),
    /// Manage chat bot accounts.
    #[command(subcommand)]
    Bot(BotCommand),
}

#[derive(Subcommand)]
enum UserCommand {
    /// Create an account.
    Add {
        username: String,
        email: String,
        /// Read from SHRINE_PASSWORD if omitted.
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "XX")]
        country: String,
    },
    /// Change an account's password.
    Password {
        username: String,
        #[arg(long)]
        password: Option<String>,
    },
    /// Set an account's privileges: player, supporter, moderator, admin, owner, restricted.
    Role { username: String, role: String },
    /// Set an account's country (ISO 3166-1 alpha-2).
    Country { username: String, country: String },
    /// Recalculate pp and statistics for every account.
    Recalc,
}

#[derive(Subcommand)]
enum BotCommand {
    /// Create a bot and print its API token once.
    Add {
        name: String,
        /// Username of the player who owns this bot.
        #[arg(long)]
        owner: Option<String>,
    },
    /// Replace the API token and print the new token once.
    Token { name: String },
    /// List active bot accounts.
    List,
    /// Retire a bot and revoke its token. Its username stays reserved.
    Remove { name: String },
}

fn password_arg(password: Option<String>) -> Result<String> {
    password.or_else(|| std::env::var("SHRINE_PASSWORD").ok()).context("pass --password or set SHRINE_PASSWORD")
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn,tower_http=info")))
        .init();
    let cli = Cli::parse();
    match cli.command {
        Command::Init { domain, behind_proxy } => {
            if cli.config.exists() {
                bail!("{} already exists", cli.config.display());
            }
            let config = match (domain, behind_proxy) {
                (Some(domain), true) => Config::hosted(&domain),
                (None, true) => bail!("--behind-proxy needs --domain"),
                (Some(domain), false) => Config { domain, ..Config::example() },
                (None, false) => Config::example(),
            };
            std::fs::write(&cli.config, toml::to_string_pretty(&config)?)?;
            println!("wrote {}", cli.config.display());
            Ok(())
        }
        Command::Certs => {
            let config = Config::load(&cli.config)?;
            certs::generate(&config.data_path("certs"), &config.domain)
        }
        Command::CaReg { out } => {
            let config = Config::load(&cli.config)?;
            let ca = config.data_path("certs").join("ca.crt");
            let pem = std::fs::read_to_string(&ca).with_context(|| format!("reading {} (run `shrine certs` first)", ca.display()))?;
            std::fs::write(&out, certs::root_store_reg(&pem)?)?;
            println!("wrote {}", out.display());
            Ok(())
        }
        Command::Serve => serve(Config::load(&cli.config)?).await,
        Command::User(cmd) => user_command(Config::load(&cli.config)?, cmd).await,
        Command::Bot(cmd) => bot_command(Config::load(&cli.config)?, cmd).await,
    }
}

async fn serve(config: Config) -> Result<()> {
    let app = state::App::new(config).await?;
    app.webhooks.start(&app.config)?;
    bots::BotChat::refresh(&app).await?;
    tokio::spawn(images::migrate(app.clone()));
    let router = |tls: bool| {
        web::router(app.clone(), tls).layer(tower_http::trace::TraceLayer::new_for_http().make_span_with(|req: &axum::http::Request<_>| {
            let host = req.headers().get("host").and_then(|h| h.to_str().ok()).unwrap_or("").to_owned();
            tracing::debug_span!("http", method = %req.method(), host, path = %req.uri().path())
        }))
    };
    signalr::multiplayer::close_orphaned_rooms(&app).await?;
    // Statuses first: whether a re-ranked custom-rate score gets pp depends on them.
    let restatused = app.beatmaps.apply_rank_policy().await?;
    let rescored = scores::apply_custom_rate_rule(&app).await?;
    if restatused > 0 || rescored > 0 {
        let players = scoring::recalculate_all(&app.db, &app.config.beatmaps).await?;
        app.boards.clear();
        tracing::info!(
            difficulties = restatused,
            custom_rate_scores = rescored,
            players,
            "ranking settings applied; statistics recalculated"
        );
    }
    tokio::spawn(bancho::reap_idle_sessions(app.clone()));
    tokio::spawn(lazer::session::reap(app.clone()));
    tokio::spawn(bots::refresh_loop(app.clone()));

    let mut tasks = tokio::task::JoinSet::new();
    if let Some(http) = &app.config.http {
        for &addr in &http.listen {
            let listener = tokio::net::TcpListener::bind(addr).await.with_context(|| format!("binding {addr}"))?;
            tracing::info!("HTTP listening on {addr}");
            let router = router(false);
            let service = router.into_make_service_with_connect_info::<std::net::SocketAddr>();
            tasks.spawn(async move { axum::serve(listener, service).await.map_err(anyhow::Error::from) });
        }
    }
    if let Some(https) = &app.config.https {
        let resolve = |p: &PathBuf| if p.is_relative() { app.config.data_path(p) } else { p.clone() };
        let (cert, key) = (resolve(&https.cert), resolve(&https.key));
        let tls = axum_server::tls_rustls::RustlsConfig::from_pem_file(&cert, &key)
            .await
            .with_context(|| format!("loading TLS certificate {} (run `shrine certs` to create one)", cert.display()))?;
        for &addr in &https.listen {
            // Bind synchronously so a busy or privileged port fails startup instead of a background task.
            let listener = std::net::TcpListener::bind(addr).with_context(|| format!("binding {addr}"))?;
            listener.set_nonblocking(true)?;
            tracing::info!("HTTPS listening on {addr}");
            let server = axum_server::tls_rustls::from_tcp_rustls(listener, tls.clone())?;
            let router = router(true);
            let service = router.into_make_service_with_connect_info::<std::net::SocketAddr>();
            tasks.spawn(async move { server.serve(service).await.map_err(anyhow::Error::from) });
        }
    }
    tracing::info!("{} is up for domain {}", app.config.server.name, app.config.domain);
    if app.webhooks.enabled(webhooks::Kind::ServerStart) {
        app.webhooks.emit(webhooks::Event::ServerStart { name: app.config.server.name.clone(), domain: app.config.domain.clone() });
    }
    tokio::select! {
        result = tasks.join_next() => {
            result.context("no listeners")???;
        }
        _ = tokio::signal::ctrl_c() => tracing::info!("shutting down"),
    }
    Ok(())
}

async fn user_command(config: Config, cmd: UserCommand) -> Result<()> {
    let db = state::open_db(&config).await?;
    let find =
        async |name: &str| users::by_name(&db, name).await?.filter(|user| !user.is_bot).with_context(|| format!("no player named {name}"));
    match cmd {
        UserCommand::Add { username, email, password, country } => {
            users::validate_username(&username).map_err(anyhow::Error::msg)?;
            let password = password_arg(password)?;
            users::validate_password(&password).map_err(anyhow::Error::msg)?;
            if !country::is_known(&country) && !country.eq_ignore_ascii_case("XX") {
                bail!("unknown country code {country}");
            }
            let id = users::create(&db, &username, &email, &password, &country).await?;
            println!("created {username} (id {id})");
        }
        UserCommand::Password { username, password } => {
            let user = find(&username).await?;
            let password = password_arg(password)?;
            users::validate_password(&password).map_err(anyhow::Error::msg)?;
            let hash = crate::users::hash_password(&crypto::md5_hex(&password)).await?;
            sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?").bind(hash).bind(user.id).execute(&db).await?;
            sqlx::query("DELETE FROM oauth_tokens WHERE user_id = ?").bind(user.id).execute(&db).await?;
            println!("password changed for {}", user.username);
        }
        UserCommand::Role { username, role } => {
            use users::privileges as p;
            let user = find(&username).await?;
            let bits = match role.as_str() {
                "player" => p::UNRESTRICTED | p::VERIFIED,
                "supporter" => p::UNRESTRICTED | p::VERIFIED | p::SUPPORTER,
                "moderator" => p::UNRESTRICTED | p::VERIFIED | p::MODERATOR,
                "admin" => p::UNRESTRICTED | p::VERIFIED | p::MODERATOR | p::ADMIN,
                "owner" => p::UNRESTRICTED | p::VERIFIED | p::MODERATOR | p::ADMIN | p::OWNER,
                "restricted" => p::VERIFIED,
                other => bail!("unknown role {other}"),
            };
            sqlx::query("UPDATE users SET privileges = ? WHERE id = ?").bind(bits).bind(user.id).execute(&db).await?;
            println!("{} is now {role}", user.username);
        }
        UserCommand::Country { username, country } => {
            let user = find(&username).await?;
            if !country::is_known(&country) {
                bail!("unknown country code {country}");
            }
            sqlx::query("UPDATE users SET country = ? WHERE id = ?").bind(country.to_ascii_uppercase()).bind(user.id).execute(&db).await?;
            println!("{} is now from {}", user.username, country.to_ascii_uppercase());
        }
        UserCommand::Recalc => {
            println!("recalculated {} users", scoring::recalculate_all(&db, &config.beatmaps).await?);
        }
    }
    Ok(())
}

async fn bot_command(config: Config, cmd: BotCommand) -> Result<()> {
    let db = state::open_db(&config).await?;
    if let BotCommand::List = cmd {
        println!("ID\tName\tOwner");
        for (id, name, owner) in bots::list(&db).await? {
            println!("{id}\t{name}\t{}", owner.as_deref().unwrap_or("—"));
        }
        return Ok(());
    }
    let mut tx = db.begin().await?;
    let token = match cmd {
        BotCommand::Add { name, owner } => Some(bots::create(&mut tx, &name, owner.as_deref()).await?.1),
        BotCommand::Token { name } => Some(bots::rotate(&mut tx, &name).await?.1),
        BotCommand::Remove { name } => {
            bots::remove(&mut tx, &name).await?;
            None
        }
        BotCommand::List => unreachable!(),
    };
    tx.commit().await?;
    if let Some(token) = token {
        println!("{token}");
    }
    Ok(())
}
