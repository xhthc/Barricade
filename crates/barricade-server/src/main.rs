#[path = "auth/account_cli.rs"]
mod account_cli;

use std::error::Error;
use std::io::IsTerminal;
use std::net::SocketAddr;
use std::path::PathBuf;

use barricade_protocol::TARGET_BUILD;
use barricade_server::BoundServer;
use barricade_server::config::ServerConfig;
use clap::Parser;
use tokio::sync::watch;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    version,
    about = "Barricade UDP server for Project Zomboid Build 42.23"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<account_cli::Command>,
    /// Load settings from a TOML file.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Override the configured bind address.
    #[arg(long, value_name = "ADDR")]
    bind: Option<SocketAddr>,
    /// Allow remote UDP clients without verified Steam identities (trusted networks only).
    #[arg(long)]
    allow_insecure_nosteam_bind: bool,
    /// Require Steam authentication; fail closed if no compatible adapter is linked.
    #[arg(long)]
    steam_auth_required: bool,
    /// Load the vanilla Muldraugh map, spawnpoints and item catalog.
    #[arg(long, value_name = "PATH")]
    game_dir: Option<PathBuf>,
    /// Sandbox preset from media/lua/shared/Sandbox (default: Apocalypse).
    #[arg(long, value_name = "NAME")]
    sandbox_preset: Option<String>,
    /// Override the directory for world.barricadedb.
    #[arg(long, value_name = "PATH")]
    save_dir: Option<PathBuf>,
    /// Populate outdoor tiles from the map's zombie intensity data.
    #[arg(long)]
    zombies: bool,
    /// Disable vehicles even if supplied by the stock game catalogue.
    #[arg(long)]
    no_vehicles: bool,
    /// Promote named credential-verified accounts to Admin and persist their role.
    #[arg(long, value_delimiter = ',')]
    admin_users: Vec<String>,
    /// Set a tracing filter, e.g. info,barricade_server=debug.
    #[arg(long, value_name = "FILTER", default_value = "info")]
    log_level: String,
}

fn supports_ansi_for(
    is_terminal: bool,
    no_color: bool,
    wt_session: bool,
    vt_term_env: bool,
    windows: bool,
) -> bool {
    if no_color || !is_terminal {
        return false;
    }
    if windows {
        wt_session || vt_term_env
    } else {
        true
    }
}

fn supports_ansi() -> bool {
    let is_terminal = std::io::stdout().is_terminal();
    let no_color = std::env::var_os("NO_COLOR").is_some();
    let wt_session = std::env::var_os("WT_SESSION").is_some();
    let vt_term_env = std::env::var_os("ANSICON").is_some()
        || std::env::var_os("ConEmuANSI").is_some_and(|v| v == "ON")
        || std::env::var_os("TERM").is_some_and(|v| v != "dumb")
        || std::env::var_os("TERM_PROGRAM").is_some()
        || std::env::var_os("CLICOLOR_FORCE").is_some_and(|v| v != "0");
    supports_ansi_for(
        is_terminal,
        no_color,
        wt_session,
        vt_term_env,
        cfg!(windows),
    )
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_ansi(supports_ansi())
        .with_env_filter(EnvFilter::try_new(cli.log_level)?)
        .try_init()?;

    let mut config = ServerConfig::load(cli.config.as_deref(), cli.bind)?;
    config.steam_auth_required |= cli.steam_auth_required;
    config.allow_insecure_nosteam_bind = cli.allow_insecure_nosteam_bind;
    config.zombies_enabled |= cli.zombies;
    config.vehicles_enabled &= !cli.no_vehicles;
    if !cli.admin_users.is_empty() {
        config.admin_users = cli.admin_users;
    }
    if let Some(path) = cli.game_dir {
        config.game_dir = Some(path);
    }
    if let Some(name) = cli.sandbox_preset {
        config.sandbox_preset = name;
    }
    if let Some(path) = cli.save_dir {
        config.save_dir = path;
    }
    if let Some(command) = cli.command {
        tokio::task::spawn_blocking(move || command.run(&config.save_dir)).await??;
        return Ok(());
    }
    if config.game_dir.is_none() {
        return Err(
            "provide --game-dir or game_dir in the server configuration to load the sandbox".into(),
        );
    }
    let bound = BoundServer::bind(config).await?;
    info!(build = %TARGET_BUILD, local_addr = %bound.local_addr(), "barricade-server listening on UDP");
    let (shutdown, signal) = watch::channel(false);
    let runner = bound.run(signal);
    tokio::pin!(runner);
    let summary = tokio::select! {
        summary = &mut runner => summary,
        result = tokio::signal::ctrl_c() => {
            shutdown.send_replace(true);
            let summary = runner.await;
            result?;
            summary
        }
    };
    if let Some(error) = summary.save_error {
        return Err(error.into());
    }
    info!(?summary, "barricade-server stopped");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::supports_ansi_for;

    #[test]
    fn zombies_are_opt_in() {
        use clap::Parser;
        assert!(!super::ServerConfig::default().zombies_enabled);
        assert!(super::Cli::try_parse_from(["server", "--zombies"]).is_ok());
    }

    #[test]
    fn vehicles_are_default_and_can_be_disabled() {
        use clap::Parser;
        assert!(super::ServerConfig::default().vehicles_enabled);
        assert!(!super::Cli::try_parse_from(["server"]).unwrap().no_vehicles);
        assert!(
            super::Cli::try_parse_from(["server", "--no-vehicles"])
                .unwrap()
                .no_vehicles
        );
    }

    #[test]
    fn windows_powershell_51_disables_ansi_unless_vt_terminal_detected() {
        assert!(!supports_ansi_for(true, false, false, false, true));
        assert!(supports_ansi_for(true, false, true, false, true));
        assert!(supports_ansi_for(true, false, false, true, true));
        assert!(!supports_ansi_for(true, true, true, true, true));
        assert!(!supports_ansi_for(false, false, true, true, true));
        assert!(supports_ansi_for(true, false, false, false, false));
        assert!(!supports_ansi_for(true, true, false, false, false));
    }
}
