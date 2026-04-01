# aycfgprovision — Detailed Specification

## Overview

aycfgprovision is a one-shot configuration push tool for Cisco IOS switches and routers. It replaces the entire startup-config of a device with a desired configuration fetched from a URL, then reloads the device and verifies the result.

The core logic lives in a **library crate** (`aycfgprovision-lib`), with a thin binary crate that drives one or more provisioning operations concurrently.

## Crate Structure

```
aycfgprovision/
  Cargo.toml
  src/
    lib.rs            (library: core provisioning logic)
    main.rs           (binary: CLI entry point)
```

Single crate with both `[lib]` and `[[bin]]` targets. The library is the primary artifact; the binary is a thin CLI wrapper.

## Dependencies

| Crate | Purpose |
|-------|---------|
| `ayclic` | Cisco IOS connection (CiscoIosConn), transport, command execution, HTTP-serve + copy + MD5 verify pattern |
| `aycallhome` | Device lookup — parse source list JSON to resolve serial → IP |
| `ayurl` | Fetch config file from URL (file://, http://, https://, scp://, sftp://) |
| `aycfggen` | `normalize_for_comparison()` for config normalization, `unified_diff()` for diff output |
| `ayping` | ICMP ping for reboot detection |
| `tokio` | Async runtime (full features) |
| `tracing` / `tracing-subscriber` | Structured logging with env-filter |
| `clap` | CLI argument parsing with env var support |
| ~~`md-5` / `digest`~~ | Not needed — use `ayclic::md5_hex_as_flash_content()` |
| ~~`similar`~~ | Not needed directly — use `aycfggen::unified_diff()` (see below) |
| `thiserror` | Error types |
| `indexmap` | Order-preserving maps — **all HashMaps in this project must be `IndexMap`** to ensure deterministic behavior |
| `chrono` | Timestamp comparison for address map merging |
| `rand` | Jitter for AddressMapCache refresh interval |

## CLI Arguments (binary crate)

```
aycfgprovision \
  --device <SERIAL>=<CONFIG_URL>   # Device serial + config URL pair (can repeat)
  --address-map-url <URL>          # URL(s) to aycallhome Device JSON lists (can repeat)
  --concurrency <N>                # Max simultaneous provisioning operations (default: 1)
  --dry-run                        # Stop after idempotency check; report match/mismatch without pushing
```

The `--device` value is split on the first `=` only (`splitn(2, '=')`), so config URLs containing `=` (e.g., query parameters) are supported. If the same serial is specified in multiple `--device` args, **abort** before running anything.

### Environment Variables

| Variable | Purpose |
|----------|---------|
| `IOS_USERNAME` | Device login username |
| `IOS_PASSWORD` | Device login password |
| `RUST_LOG` | Tracing log level filter |

Port override env vars (future): `IOS_SSH_PORT`, `IOS_TELNET_PORT` — not implemented initially; defaults to 22/23.

## Library API

### AddressMapCache

A shared, periodically-refreshing cache of device address maps. Created once by the binary and passed to all provisioning tasks.

```rust
/// Shared address map that refreshes from URLs every 1-2 minutes.
/// Thread-safe — can be shared across concurrent provisioning tasks.
pub struct AddressMapCache { /* ... */ }

impl AddressMapCache {
    /// Create and start background refresh task.
    /// `base_interval` is the minimum refresh interval; actual interval is jittered
    /// uniformly between `base_interval` and `2 * base_interval` to avoid thundering herd.
    pub async fn new(urls: Vec<String>, base_interval: Duration) -> Result<Self, ProvisionError>;
    /// Look up a device by serial. Returns the entry with the latest timestamp.
    pub async fn lookup(&self, serial: &str) -> Option<aycallhome::Device>;
    /// Stop the background refresh task.
    pub async fn stop(&self);
}
```

### Core function

```rust
pub async fn provision_device(params: ProvisionParams) -> Result<ProvisionResult, ProvisionError>
```

### ProvisionParams

```rust
pub struct ProvisionParams {
    pub serial: String,
    pub config_url: String,
    pub address_map: Arc<AddressMapCache>,
    pub username: String,
    pub password: String,
    /// Per-attempt timeout for copy to flash (default: 120s).
    pub copy_timeout_secs: u64,
    /// Initial wait before polling after reload (default: 120s).
    pub reboot_initial_wait_secs: u64,
    /// Interval between poll attempts (default: 30s).
    pub reboot_poll_interval_secs: u64,
    /// Overall timeout waiting for device to come back (default: 1200s).
    pub reboot_timeout_secs: u64,
    /// Overall connection establishment timeout for SSH/Telnet (default: 30s).
    /// Note: a hardcoded 5s TCP connect sub-timeout is used to quickly skip
    /// unreachable transport/IP combos before the full handshake.
    pub connect_timeout_secs: u64,
    /// Read/command timeout for SSH/Telnet (default: 60s).
    pub read_timeout_secs: u64,
    /// If true, stop after idempotency check (Step 3) — report match/mismatch without pushing.
    pub dry_run: bool,
}
```

### ProvisionResult

```rust
pub enum ProvisionResult {
    /// Config already matches — no action taken.
    AlreadyCurrent,
    /// Dry-run mode: config does not match. Diff is provided but no changes were made.
    InitialMismatch { diff: String },
    /// Config was pushed and verified successfully after reload.
    Success,
    /// Config was pushed but post-reload verification shows a diff.
    Mismatch { diff: String },
}
```

### ProvisionError

```rust
#[derive(Debug, thiserror::Error)]
pub enum ProvisionError {
    #[error("Failed to initialize address map cache: {detail}")]
    AddressMapInitFailed { detail: String },
    #[error("Device not found in any address map: {serial}")]
    DeviceNotFound { serial: String },
    #[error("No IP address (v4 or v6) available for device: {serial}")]
    NoAddress { serial: String },
    #[error("Could not connect to device {serial}: {source}")]
    ConnectionFailed { serial: String, source: ayclic::CiscoIosError },
    #[error("Serial mismatch: expected {expected}, got {actual}")]
    SerialMismatch { expected: String, actual: String },
    #[error("Failed to fetch config from {url}: {detail}")]
    ConfigFetchFailed { url: String, detail: String },
    #[error("Config sanity check failed: {detail}")]
    ConfigSanityFailed { detail: String },
    #[error("Copy to flash failed: {source}")]
    CopyToFlashFailed { source: ayclic::CiscoIosError },
    #[error("MD5 verification failed: expected {expected}, got {actual}")]
    Md5Mismatch { expected: String, actual: String },
    #[error("Copy to startup-config failed: {source}")]
    CopyToStartupFailed { source: ayclic::CiscoIosError },
    #[error("Reload command failed: {source}")]
    ReloadFailed { source: ayclic::CiscoIosError },
    #[error("Device {serial} did not come back within {timeout_secs}s")]
    RebootTimeout { serial: String, timeout_secs: u64 },
    #[error("Could not reconnect to {serial} after reboot: {source}")]
    PostRebootConnectionFailed { serial: String, source: ayclic::CiscoIosError },
}
```

## Algorithm

### Step 0: Resolve Device IP

1. Look up the device by serial via `AddressMapCache::lookup()`. Abort if not found.
2. Prefer `last_ipv6` if available, fall back to `last_ipv4`. Abort if neither is present.

### Step 1: Connect and Verify Serial

1. Attempt connection using `CiscoIosConn` via ayclic. Try transport protocols sequentially, moving to the next on failure:
   - SSH to IPv6 (if available)
   - Telnet to IPv6 (if available)
   - SSH to IPv4 (if available)
   - Telnet to IPv4 (if available)
   
   Each attempt uses a **5-second TCP connect timeout** (to quickly skip unreachable transport/IP combos). The full `connect_timeout_secs` (default 30s) applies to the overall connection establishment (including SSH handshake, login, etc.) for each attempt.
2. Verify the device serial using `CiscoIosConn::verify_serial(expected_serial)`.
   - **Note:** This method does not exist in ayclic yet. Two new public APIs must be added to ayclic:
     - `parse_serial_from_show_version(output: &str) -> Option<String>` — standalone parser matching `Processor board ID (\S+)`.
     - `CiscoIosConn::verify_serial(expected: &str) -> Result<(), SerialMismatchError>` — runs `show version`, parses serial, returns `Ok(())` on match or an error containing the expected serial, actual serial, and raw `show version` output.
3. If serial verification fails, **abort**.

### Step 2: Fetch and Validate Config

1. Fetch the desired configuration from the config URL (from the `--device` pair) via `ayurl`.
2. Sanity-check the fetched content before proceeding. **Abort** if any check fails:
   - Content is non-empty.
   - Content is not HTML/XML (reject if it starts with `<` or contains `<html`/`<!DOCTYPE`).
   - Content contains all of the following IOS config markers: a line starting with `hostname `, at least one line starting with `interface `, and a line that is exactly `end`.

### Step 3: Idempotency Check

1. Run `show running-config` on the device.
2. Normalize both configs using `aycfggen::normalize_for_comparison()`.
   - This strips bare `!` lines, aycfggen markers, trailing whitespace, and trailing blank lines.
   - Additionally, **in aycfgprovision** (not in `normalize_for_comparison()`), filter out `Last configuration change` / `NVRAM config last updated` / `No configuration change since last restart` / `Building configuration...` / `Current configuration :` header lines.
3. If normalized configs match, return `ProvisionResult::AlreadyCurrent` — **done, no reload**. (This applies in both normal and `dry_run` mode.)
4. If configs differ and `dry_run` is true, compute a unified diff using `aycfggen::unified_diff()` and return `ProvisionResult::InitialMismatch { diff }` — **done, no push**.

> **Note:** The desired config is expected to be in IOS-normalized form (as IOS would render it in `show running-config`). Comparison diffs may reveal normalization gaps to address iteratively.

### Step 4: Copy Config to Flash + MD5 Verify

Implemented locally in aycfgprovision (not in ayclic), using ayclic's public helpers (`md5_hex_as_flash_content()`, `parse_verify_md5()`, `start_config_http()`, `run_cmd_chat()`):

1. Compute MD5 of the desired config content using `ayclic::md5_hex_as_flash_content()`.
2. Generate temp filename: `flash:_aycfgprovision_{md5}.cfg`.
3. Determine local IP reachable from the device using `ayclic::local_ip_for_target()`.
4. Start a one-shot HTTP server using `ayclic::start_config_http()`.
5. On the device, execute: `copy http://<local_ip>:<port>/<filename> flash:_aycfgprovision_{md5}.cfg`
   - Use `run_cmd_chat()` for interactive prompt handling.
   - Per-attempt timeout: `copy_timeout_secs` (default 120s).
   - Retry up to 3 times with 2-second delay on failure (constants, but defined as named constants for easy adjustment).
6. Verify: `verify /md5 flash:_aycfgprovision_{md5}.cfg` — parse with `ayclic::parse_verify_md5()`, compare to expected. **Abort** if mismatch.
7. Apply: `copy flash:_aycfgprovision_{md5}.cfg startup-config` (using `run_cmd_chat()`).

> **Note:** This deliberately does NOT reuse ayclic's `config_atomic()`, which targets running-config and has its own cleanup/safety logic. The differences (startup-config target, deferred cleanup post-reboot, no ChangeSafety) make a local implementation cleaner than parametrizing the ayclic code.

### Step 5: Reload the Device

Within the same session:

1. Execute `reload in 3` (schedules reload in 3 minutes). Use `run_cmd_chat()` to handle prompts:
   - `System configuration has been modified. Save? [yes/no]:` → answer **"no"** (we want to boot from the new startup-config, not save the current running-config).
   - `Proceed with reload? [confirm]` → answer with enter/confirm.
2. Execute `copy startup-config running-config` — this refreshes internal IOS data structures. The session **may or may not hang**, and the command **may or may not return an error**; ignore the output either way.
3. Keep the session alive for 3 minutes (waiting for the reload timer to fire). Do not disconnect early regardless of command output. After 3 minutes, drop the connection and proceed to Step 6.

> **Note:** This flow is intentionally conservative. The `reload in 3` ensures the device reboots even if `copy start run` does not disrupt the session. The 3-minute wait matches the reload timer. This pattern is battle-tested.

### Step 6: Wait for Reboot

1. Wait 120 seconds (initial boot time). This initial wait is skipped on re-entry from Step 7 (serial mismatch retry).
2. Poll loop (30-second interval, 1200-second overall timeout, **abort** if exceeded):
   a. Re-resolve the device's IP from `AddressMapCache::lookup()` (the cache refreshes automatically every 1-2 minutes — the device may come back with a different IP after reboot).
   b. Use the latest resolved IP (IPv6 preferred, IPv4 fallback).
   c. Ping the device using `ayping`. Continue polling until ping replies.
3. Once ping succeeds, wait an additional 10 seconds for SSH/Telnet to finish initializing.
4. Proceed to Step 7 (reconnection will use the SSH-then-Telnet fallback order from Step 1, against the latest resolved IP).

> **Note:** If the wrong serial is found at the expected IP (e.g., after devices rebooted and addresses shifted), this is handled gracefully: Step 7 waits 60 seconds then loops back to Step 6 polling. The address map cache will eventually refresh with the correct mapping, and reconnection will succeed at the right IP. This is not an error — retry continues until the overall timeout is exceeded.

### Step 7: Post-Reboot Verification

1. Reconnect to the device (using latest resolved IP from Step 6) with the same transport/credential strategy as Step 1.
2. Verify the serial using `CiscoIosConn::verify_serial()`. If mismatch (wrong serial at this IP), **wait 60 seconds**, then **go back to Step 6 polling** (skip the 120s initial wait on re-entry). Steps 3-6 below are skipped on mismatch. Do not abort — the address map cache will refresh and the correct IP will eventually resolve. Only abort on overall timeout.
3. Run `show running-config`.
4. Normalize both the fetched desired config and the running config using `aycfggen::normalize_for_comparison()`, plus filtering timestamp lines.
5. Clean up temp file: `delete /force flash:_aycfgprovision_{md5}.cfg`.
6. Compare:
   - If they match: return `ProvisionResult::Success`.
   - If they differ: compute a unified diff using `aycfggen::unified_diff(a, b)` and return `ProvisionResult::Mismatch { diff }`.

> **Note — aycfggen addition required:** Add a public `unified_diff(a: &str, b: &str) -> String` helper to aycfggen that wraps `similar::TextDiff::from_lines()`. This centralizes the diff dependency so it can be swapped in one place.

## Binary Behavior

1. Parse CLI args and env vars.
2. For each `--device` pair, spawn a `provision_device()` task. Limit concurrency to `--concurrency`.
3. Collect results. For each device, print:
   - `AlreadyCurrent` → info log, exit 0
   - `InitialMismatch` (dry-run) → print diff to stdout, info log noting mismatch, exit 1
   - `Success` → info log, exit 0
   - `Mismatch` → print diff to stdout, warn log noting mismatch, exit 1
   - `ProvisionError` → print error to stderr, exit 1
4. Exit code is 0 only if **all** devices succeed or are already current.
5. Exit code convention: exit 1 for `InitialMismatch` / `Mismatch` means "differences found" (like `diff(1)`), not "tool error." `ProvisionError` also exits 1 but is distinguished by stderr output.

## Logging

- Use `tracing` with `tracing-subscriber` and `EnvFilter` (respects `RUST_LOG`).
- Key spans/events:
  - `info`: device resolved, connection established, serial verified, config match (skip), copy started, MD5 verified, reload issued, device back up, verification result.
  - `debug`: HTTP server started/stopped, individual poll attempts, raw command outputs.
  - `error`: connection failures, serial mismatch, MD5 mismatch, timeout.

## Error Handling

- On failure at any step: **abort** that device's provisioning. No cleanup attempts (no flash file deletion, no reload cancellation).
- Other devices in the batch continue independently.

## Development Process

Development follows **red-green TDD** with a multi-agent workflow:

1. **Red phase (Sonnet agent):** Write a failing test that defines the next piece of desired behavior.
2. **Green phase (Sonnet agent):** Write the minimum code to make the test pass.
3. **Refactor (Sonnet agent):** Clean up while keeping tests green.
4. **Commit:** Once all tests pass, commit the changes.
5. **Review (Opus agent):** An Opus agent reviews the committed code for correctness, design, edge cases, and adherence to this spec.
6. **Address comments (Sonnet agent):** Fix any issues raised in review, re-run tests, commit again.
7. **Repeat** from step 1 for the next piece of functionality.

Tests should use appropriate mocking/stubbing for device interaction. `mockios` (from the ayclic workspace) may be usable if sufficiently mature; otherwise, use trait-based mocking of the transport/connection layer. Integration tests against real devices are out of scope for TDD cycles.

## Future Considerations (not in initial implementation)

- Port override via env vars (`IOS_SSH_PORT`, `IOS_TELNET_PORT`).
- SSH key authentication and multi-hop `ConnectionPath` support.
- Structured diff output (beyond line-by-line).
- Progress callback trait (similar to ayiosupdate's `UpgradeProgressCallback`).
- Config URL mapping file (batch provisioning from a manifest instead of individual `--device` args).
