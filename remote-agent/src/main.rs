use neoforge_remote_agent::{AgentConfig, AgentRuntime, default_config_path};
use std::path::PathBuf;
use std::process::ExitCode;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

#[cfg(windows)]
mod windows_service;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Neo Forge Remote Agent: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    if args.first().is_some_and(|arg| arg == "service") {
        return windows_service::run_command(&args[1..]);
    }

    let mut config_path = default_config_path()?;
    let mut check_only = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--config" => {
                index += 1;
                let value = args.get(index).ok_or("--config requires a path")?;
                config_path = PathBuf::from(value);
            }
            "--check" => check_only = true,
            "--service-host" => {
                #[cfg(windows)]
                return windows_service::run_service_dispatcher(config_path);
                #[cfg(not(windows))]
                return Err("Windows Service hosting is only supported on Windows".into());
            }
            "--help" | "-h" => {
                print_help();
                return Ok(());
            }
            "--version" | "-V" => {
                println!("neoforge-remote-agent {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            unknown => return Err(format!("unknown argument: {unknown}").into()),
        }
        index += 1;
    }

    let config = AgentConfig::load_or_create(&config_path)?;
    init_logging(&config.log_level)?;
    if check_only {
        info!(config_path = %config_path.display(), "Configuration is valid");
        return Ok(());
    }

    let runtime = AgentRuntime::new();
    let shutdown_runtime = runtime.clone();
    ctrlc::set_handler(move || shutdown_runtime.request_shutdown())?;

    info!(
        forge_base_url = %config.forge_base_url,
        data_dir = %config.data_dir.display(),
        config_path = %config_path.display(),
        "Starting standalone Remote Agent host"
    );
    runtime.start();
    info!(health = ?runtime.health(), "Agent is ready; waiting for shutdown signal");
    runtime.wait_until_stopped();
    info!(health = ?runtime.health(), "Agent stopped cleanly");
    Ok(())
}

fn init_logging(level: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let filter = EnvFilter::try_new(level)?;
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(filter)
        .with_target(true)
        .try_init()
        .map_err(|error| {
            error!(%error, "Unable to initialize structured logging");
            error
        })?;
    Ok(())
}

fn print_help() {
    println!(
        "Neo Forge Remote Agent\n\
         Usage: neoforge-remote-agent [OPTIONS]\n\n\
         Options:\n\
           --config <PATH>  Read or create an agent JSON configuration file\n\
           --check          Validate configuration and exit\n\
           --service-host   Run under the Windows Service Control Manager\n\
           service <CMD>    Manage the Windows Service (install/start/stop/status/uninstall)\n\
           -h, --help       Print this help\n\
           -V, --version    Print version"
    );
}
