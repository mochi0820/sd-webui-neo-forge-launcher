# Neo Forge Remote Agent

Standalone Rust process for the Neo Forge Remote architecture. This crate is independent from the Tauri desktop application so the same runtime can be hosted by a Windows Service.

## RMT-001 scope

- Independent Cargo package; it does not link to or initialize Tauri.
- JSON configuration with first-run defaults and validation.
- Explicit lifecycle and health-state model.
- Structured JSON logs through `tracing`.
- Graceful Ctrl+C shutdown for console development and smoke testing.
- Unit tests for configuration validation and lifecycle transitions.

## RMT-002 Windows Service

The Windows executable can be registered with the Service Control Manager (SCM). The service starts automatically with Windows and remains active when the Neo Forge Launcher GUI is closed.

Run the following commands from an elevated PowerShell terminal:

```powershell
# Install the service (creates the ProgramData configuration directory).
.\neoforge-remote-agent.exe service install

# Start, stop, and inspect the service.
.\neoforge-remote-agent.exe service start
.\neoforge-remote-agent.exe service status
.\neoforge-remote-agent.exe service stop

# Remove only the service registration; configuration and agent data are preserved.
.\neoforge-remote-agent.exe service uninstall
```

Use `service install --config C:\\ProgramData\\NeoForge\\RemoteAgent\\agent.json` to select an explicit configuration path. Installation and service control require administrator privileges.\n\nTo run an end-to-end lifecycle smoke test on a Windows test machine, build the release executable and open an elevated PowerShell terminal:\n\n\`\`\`powershell\n.\\remote-agent\\scripts\\test-windows-service.ps1 -ExecutablePath .\\remote-agent\\target\\release\\neoforge-remote-agent.exe\n\`\`\`\n\nThe script refuses to run if a service with the production service name already exists. It installs a temporary test configuration, verifies Running and Stopped transitions, uninstalls the service, and checks that the configuration file was preserved. It does not modify an existing service installation. The default service account is LocalSystem; the SCM stores the absolute executable path and starts the service automatically after reboot.

The service writes structured JSON logs to `<data_dir>\\logs\\remote-agent.log`. The service does not depend on an interactive desktop or the Tauri GUI. The service status command reports the SCM state and process ID; it is distinct from the Agent's internal health snapshot.

## Build and run

From the repository root:

```powershell
cargo fmt --manifest-path remote-agent/Cargo.toml -- --check
cargo test --manifest-path remote-agent/Cargo.toml
cargo run --manifest-path remote-agent/Cargo.toml -- --check
cargo run --manifest-path remote-agent/Cargo.toml
```

Press Ctrl+C to request a graceful shutdown in console mode.

## Configuration

On first launch, the agent creates a default `agent.json` in the platform configuration directory. The Windows Service defaults to `%PROGRAMDATA%\\NeoForge\\RemoteAgent\\agent.json`. Override the path with `--config <PATH>` or `service install --config <PATH>`.

Example:

```json
{
  "forge_base_url": "http://127.0.0.1:7860",
  "data_dir": "C:\\\\ProgramData\\\\NeoForge\\\\RemoteAgent",
  "log_level": "info",
  "shutdown_grace_period_secs": 20
}
```

The Forge URL is validated but not contacted in RMT-001/RMT-002. The default data directory follows operating-system application-data conventions.

## Lifecycle contract

- `AgentRuntime::new()`: creates a runtime in `starting` state.
- `start()`: transitions to `running` and records a Unix timestamp.
- `health()`: returns a serializable `HealthSnapshot`.
- `request_shutdown()`: requests shutdown and transitions to `stopped`.
- `wait_until_stopped()`: blocks the host thread until shutdown or failure.

The runtime is cloneable and independent of any GUI handle, allowing the Windows Service host to own its lifetime.

## Security notes

- The Forge URL must be an absolute HTTP(S) URL and cannot contain embedded credentials.
- Configuration validation rejects unknown fields to catch spelling mistakes early.
- Do not put access tokens or passwords in the configuration file or logs.
- Service installation and management require elevated privileges. The service runs as LocalSystem by default; changing the service account is an administrator-managed deployment decision.
