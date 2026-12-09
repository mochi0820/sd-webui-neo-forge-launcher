# Neo Forge Remote Agent

Standalone Rust process for the Neo Forge Remote architecture. This crate is independent from the Tauri desktop application so the same runtime can be hosted by a Windows Service in RMT-002.

## RMT-001 scope

- Independent Cargo package; it does not link to or initialize Tauri.
- JSON configuration with first-run defaults and validation.
- Explicit lifecycle and health-state model.
- Structured JSON logs through `tracing`.
- Graceful Ctrl+C shutdown for console development and smoke testing.
- Unit tests for configuration validation and lifecycle transitions.

Forge API access, an HTTP server, Windows Service integration, and Cloudflare connectivity are intentionally out of scope for this milestone.

## Build and run

From the repository root:

```powershell
cargo fmt --manifest-path remote-agent/Cargo.toml -- --check
cargo test --manifest-path remote-agent/Cargo.toml
cargo run --manifest-path remote-agent/Cargo.toml -- --check
cargo run --manifest-path remote-agent/Cargo.toml
```

Press Ctrl+C to request a graceful shutdown.

## Configuration

On first launch, the agent creates a default `agent.json` in the platform configuration directory. Override the path with `--config <PATH>`.

Example:

```json
{
  "forge_base_url": "http://127.0.0.1:7860",
  "data_dir": "C:\\ProgramData\\NeoForge\\RemoteAgent",
  "log_level": "info",
  "shutdown_grace_period_secs": 20
}
```

The Forge URL is validated but not contacted in RMT-001. The default data directory follows operating-system application-data conventions.

## Lifecycle contract

- `AgentRuntime::new()`: creates a runtime in `starting` state.
- `start()`: transitions to `running` and records a Unix timestamp.
- `health()`: returns a serializable `HealthSnapshot`.
- `request_shutdown()`: requests shutdown and transitions to `stopped`.
- `wait_until_stopped()`: blocks the host thread until shutdown or failure.

The runtime is cloneable and independent of any GUI handle, allowing a future service host to own its lifetime.

## Security notes

- The Forge URL must be an absolute HTTP(S) URL and cannot contain embedded credentials.
- Configuration validation rejects unknown fields to catch spelling mistakes early.
- Do not put access tokens or passwords in the configuration file or logs.
