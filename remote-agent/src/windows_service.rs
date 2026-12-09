use neoforge_remote_agent::{AgentConfig, AgentRuntime};
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use windows_service::service::{
    ServiceAccess, ServiceControl, ServiceControlAccept, ServiceErrorControl, ServiceExitCode,
    ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_dispatcher;
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

const SERVICE_NAME: &str = "NeoForgeRemoteAgent";
const SERVICE_DISPLAY_NAME: &str = "Neo Forge Remote Agent";
const SERVICE_STOP_TIMEOUT: Duration = Duration::from_secs(30);
const SERVICE_POLL_INTERVAL: Duration = Duration::from_millis(500);
const SERVICE_START_WAIT_HINT: Duration = Duration::from_secs(30);
const SERVICE_STOP_WAIT_HINT: Duration = Duration::from_secs(30);

windows_service::define_windows_service!(ffi_service_main, service_main);

pub fn run_command(args: &[String]) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let command = args
        .first()
        .ok_or("expected service command: install, uninstall, start, stop, or status")?;
    let config_path = parse_config_path(&args[1..])?;
    match command.as_str() {
        "install" => install_service(&config_path)?,
        "uninstall" => uninstall_service()?,
        "start" => with_service(ServiceAccess::START, |service| {
            service.start::<&str>(&[])?;
            println!("Neo Forge Remote Agent service start requested.");
            Ok(())
        })?,
        "stop" => with_service(
            ServiceAccess::STOP | ServiceAccess::QUERY_STATUS,
            |service| {
                let status = service.query_status()?;
                if status.current_state != ServiceState::Stopped {
                    service.stop()?;
                    println!("Neo Forge Remote Agent service stop requested.");
                } else {
                    println!("Neo Forge Remote Agent service is already stopped.");
                }
                Ok(())
            },
        )?,
        "status" => with_service(ServiceAccess::QUERY_STATUS, |service| {
            let status = service.query_status()?;
            println!("Service: {SERVICE_DISPLAY_NAME}");
            println!("Status: {:?}", status.current_state);
            if let Some(pid) = status.process_id {
                println!("Process ID: {pid}");
            }
            Ok(())
        })?,
        _ => return Err(format!("unknown service command: {command}").into()),
    }
    Ok(())
}

fn parse_config_path(args: &[String]) -> Result<PathBuf, Box<dyn std::error::Error + Send + Sync>> {
    let mut path = default_service_config_path()?;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--config" => {
                index += 1;
                path = PathBuf::from(args.get(index).ok_or("--config requires a path")?);
            }
            unknown => return Err(format!("unknown service option: {unknown}").into()),
        }
        index += 1;
    }
    Ok(path)
}

fn default_service_config_path() -> Result<PathBuf, Box<dyn std::error::Error + Send + Sync>> {
    let program_data =
        std::env::var_os("PROGRAMDATA").ok_or("PROGRAMDATA environment variable is unavailable")?;
    Ok(PathBuf::from(program_data)
        .join("NeoForge")
        .join("RemoteAgent")
        .join("agent.json"))
}

fn service_manager(
    access: ServiceManagerAccess,
) -> Result<ServiceManager, Box<dyn std::error::Error + Send + Sync>> {
    Ok(ServiceManager::local_computer(None::<&str>, access)?)
}

fn with_service<T>(
    access: ServiceAccess,
    operation: impl FnOnce(&windows_service::service::Service) -> Result<T, windows_service::Error>,
) -> Result<T, Box<dyn std::error::Error + Send + Sync>> {
    let manager = service_manager(ServiceManagerAccess::CONNECT)?;
    let service = manager.open_service(SERVICE_NAME, access)?;
    Ok(operation(&service)?)
}

fn install_service(config_path: &Path) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let executable_path = std::env::current_exe()?;
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let manager =
        service_manager(ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)?;
    let info = ServiceInfo {
        name: OsString::from(SERVICE_NAME),
        display_name: OsString::from(SERVICE_DISPLAY_NAME),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path,
        launch_arguments: vec![
            OsString::from("--service-host"),
            OsString::from("--config"),
            config_path.as_os_str().to_owned(),
        ],
        dependencies: Vec::new(),
        account_name: None,
        account_password: None,
    };
    let service = manager.create_service(
        &info,
        ServiceAccess::QUERY_STATUS
            | ServiceAccess::START
            | ServiceAccess::STOP
            | ServiceAccess::DELETE
            | ServiceAccess::CHANGE_CONFIG,
    )?;

    if let Err(error) = service.set_description("Background agent for Neo Forge remote access.") {
        // Do not leave a half-configured service registration behind.
        let _ = service.delete();
        return Err(error.into());
    }

    println!("Service installed with automatic startup.");
    println!("Configuration: {}", config_path.display());
    println!("Run neoforge-remote-agent service start to start it now.");
    Ok(())
}

fn wait_for_service_state(
    service: &windows_service::service::Service,
    expected: ServiceState,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let deadline = Instant::now() + SERVICE_STOP_TIMEOUT;
    loop {
        let status = service.query_status()?;
        if status.current_state == expected {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "timed out waiting for service state {expected:?}; current state is {:?}",
                status.current_state
            )
            .into());
        }
        thread::sleep(SERVICE_POLL_INTERVAL);
    }
}

fn uninstall_service() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let manager = service_manager(ServiceManagerAccess::CONNECT)?;
    let service = manager.open_service(
        SERVICE_NAME,
        ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE,
    )?;

    let status = service.query_status()?;
    if status.current_state != ServiceState::Stopped {
        if !matches!(status.current_state, ServiceState::StopPending) {
            service.stop()?;
        }
        wait_for_service_state(&service, ServiceState::Stopped)?;
    }

    service.delete()?;
    drop(service);
    println!("Service removal requested. Agent configuration and data were preserved.");
    Ok(())
}

pub fn run_service_dispatcher(
    _config_path: PathBuf,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    service_dispatcher::start(SERVICE_NAME, ffi_service_main)?;
    Ok(())
}

fn service_main(_arguments: Vec<OsString>) {
    if let Err(error) = run_service() {
        eprintln!("Neo Forge Remote Agent service failed: {error}");
    }
}

fn run_service() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // Register before doing filesystem/configuration work so SCM can observe
    // the service's startup state and any initialization failure.
    let (shutdown_tx, shutdown_rx) = mpsc::channel::<()>();
    let event_handler = move |control| -> ServiceControlHandlerResult {
        match control {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                let _ = shutdown_tx.send(());
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        }
    };
    let status_handle = service_control_handler::register(SERVICE_NAME, event_handler)?;
    status_handle.set_service_status(service_status(
        ServiceState::StartPending,
        ServiceControlAccept::empty(),
    ))?;

    let result = run_service_after_startup(&status_handle, shutdown_rx);
    if result.is_err() {
        // The SCM must not be left believing the service is still starting or
        // running when configuration, logging, or runtime initialization fails.
        let _ = status_handle.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: ServiceState::Stopped,
            controls_accepted: ServiceControlAccept::empty(),
            exit_code: ServiceExitCode::Win32(1),
            checkpoint: 0,
            wait_hint: Duration::default(),
            process_id: None,
        });
    }
    result
}

fn run_service_after_startup(
    status_handle: &windows_service::service_control_handler::ServiceStatusHandle,
    shutdown_rx: mpsc::Receiver<()>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let config_path = service_config_path_from_args()?;
    let config = AgentConfig::load_or_create(&config_path)?;
    let log_path = config.data_dir.join("logs").join("remote-agent.log");
    if let Some(parent) = log_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let log_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;
    let filter = tracing_subscriber::EnvFilter::try_new(&config.log_level)?;
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(filter)
        .with_target(true)
        .with_writer(log_file)
        .try_init()?;

    let runtime = AgentRuntime::new();
    runtime.start();
    status_handle.set_service_status(service_status(
        ServiceState::Running,
        ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
    ))?;
    tracing::info!(
        config_path = %config_path.display(),
        data_dir = %config.data_dir.display(),
        "Remote Agent Windows Service is running"
    );

    let _ = shutdown_rx.recv();
    status_handle.set_service_status(service_status(
        ServiceState::StopPending,
        ServiceControlAccept::empty(),
    ))?;
    runtime.request_shutdown();
    runtime.wait_until_stopped();
    tracing::info!(health = ?runtime.health(), "Remote Agent Windows Service stopped");
    status_handle.set_service_status(service_status(
        ServiceState::Stopped,
        ServiceControlAccept::empty(),
    ))?;
    Ok(())
}

fn service_status(state: ServiceState, accepted: ServiceControlAccept) -> ServiceStatus {
    let (checkpoint, wait_hint) = match state {
        ServiceState::StartPending => (1, SERVICE_START_WAIT_HINT),
        ServiceState::StopPending => (1, SERVICE_STOP_WAIT_HINT),
        _ => (0, Duration::default()),
    };
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: accepted,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint,
        wait_hint,
        process_id: None,
    }
}

fn service_config_path_from_args() -> Result<PathBuf, Box<dyn std::error::Error + Send + Sync>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--config" {
            index += 1;
            return Ok(PathBuf::from(
                args.get(index).ok_or("--config requires a path")?,
            ));
        }
        index += 1;
    }
    default_service_config_path()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_pending_reports_checkpoint_and_wait_hint() {
        let status = service_status(ServiceState::StartPending, ServiceControlAccept::empty());
        assert_eq!(status.current_state, ServiceState::StartPending);
        assert_eq!(status.checkpoint, 1);
        assert_eq!(status.wait_hint, SERVICE_START_WAIT_HINT);
        assert!(status.controls_accepted.is_empty());
    }

    #[test]
    fn running_service_accepts_stop_and_shutdown() {
        let accepted = ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN;
        let status = service_status(ServiceState::Running, accepted);
        assert_eq!(status.current_state, ServiceState::Running);
        assert_eq!(status.controls_accepted, accepted);
        assert_eq!(status.checkpoint, 0);
        assert_eq!(status.wait_hint, Duration::default());
    }

    #[test]
    fn stop_pending_reports_checkpoint_and_wait_hint() {
        let status = service_status(ServiceState::StopPending, ServiceControlAccept::empty());
        assert_eq!(status.current_state, ServiceState::StopPending);
        assert_eq!(status.checkpoint, 1);
        assert_eq!(status.wait_hint, SERVICE_STOP_WAIT_HINT);
        assert!(status.controls_accepted.is_empty());
    }
}
