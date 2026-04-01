# aycfgpush — Detailed Specification

## Overview

aycfgpush is a one-shot configuration push tool for Cisco IOS switches and routers. It replaces the entire startup-config of a device with a desired configuration fetched from a URL, then reloads the device and verifies the result.

The core logic lives in a **library crate** (`aycfgpush-lib`), with a thin binary crate that drives one or more provisioning operations concurrently.

## Crate Structure

```
aycfgpush/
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
| `aycfggen` | `normalize_for_comparison()` for config diffing |
| `tokio` | Async runtime (full features) |
| `tracing` / `tracing-subscriber` | Structured logging with env-filter |
| `clap` | CLI argument parsing with env var support |
| ~~`md-5` / `digest`~~ | Not needed — use `ayclic::md5_hex_as_flash_content()` |
| `thiserror` | Error types |

## CLI Arguments (binary crate)

```
aycfgpush \
  --device <SERIAL>=<CONFIG_URL>   # Device serial + config URL pair (can repeat)
  --address-map-url <URL>          # URL(s) to aycallhome Device JSON lists (can repeat)
  --concurrency <N>                # Max simultaneous provisioning operations (default: 1)
```

If the same serial appears in multiple `--address-map-url` sources, the entry with the latest timestamp (`last_seen_ipv4` / `last_seen_ipv6`) wins. If the same serial is specified in multiple `--device` args, **abort** before running anything.

### Environment Variables

| Variable | Purpose |
|----------|---------|
| `IOS_USERNAME` | Device login username |
| `IOS_PASSWORD` | Device login password |
| `RUST_LOG` | Tracing log level filter |

Port override env vars (future): `IOS_SSH_PORT`, `IOS_TELNET_PORT` — not implemented initially; defaults to 22/23.

## Library API

### Core function

```rust
pub async fn provision_device(params: ProvisionParams) -> Result<ProvisionResult, ProvisionError>
```

### ProvisionParams

```rust
pub struct ProvisionParams {
    pub serial: String,
    pub config_url: String,
    pub address_map_urls: Vec<String>,
    pub username: String,
    pub password: String,
    /// Per-attempt timeout for copy to flash (default: 120s).
    pub copy_timeout_secs: u64,
    /// Initial wait before polling after reload (default: 120s).
    pub reboot_initial_wait_secs: u64,
    /// Interval between TCP probe attempts (default: 30s).
    pub reboot_poll_interval_secs: u64,
    /// Overall timeout waiting for device to come back (default: 1200s).
    pub reboot_timeout_secs: u64,
    /// Connection/read timeout for SSH/Telnet (default: 30s/60s).
    pub connect_timeout_secs: u64,
    pub read_timeout_secs: u64,
}
```

### ProvisionResult

```rust
pub enum ProvisionResult {
    /// Config already matches — no action taken.
    AlreadyCurrent,
    /// Config was pushed and verified successfully after reload.
    Success,
    /// Config was pushed but post-reload verification shows a diff.
    Mismatch { diff: String },
}
```

### ProvisionError

```rust
pub enum ProvisionError {
    /// Serial not found in any device-url source.
    DeviceNotFound { serial: String },
    /// No IP address (v4 or v6) available for the device.
    NoAddress { serial: String },
    /// Could not connect to device (all transport/IP combos failed).
    ConnectionFailed { serial: String, source: Box<dyn Error> },
    /// Device serial doesn't match expected.
    SerialMismatch { expected: String, actual: String },
    /// Failed to fetch desired config from URL.
    ConfigFetchFailed { url: String, source: Box<dyn Error> },
    /// HTTP copy to flash failed after retries.
    CopyToFlashFailed { detail: String },
    /// MD5 verification of flash file failed.
    Md5Mismatch { expected: String, actual: String },
    /// copy flash:... startup-config failed.
    CopyToStartupFailed { detail: String },
    /// Device did not come back within timeout after reload.
    RebootTimeout { serial: String, timeout_secs: u64 },
    /// Could not reconnect after reboot.
    PostRebootConnectionFailed { serial: String, source: Box<dyn Error> },
}
```

## Algorithm

### Step 0: Resolve Device IP

1. Load device lists from all `--address-map-url` URLs using `aycallhome::load_devices()`.
2. If the same serial appears in multiple sources, keep the entry with the latest timestamp (`last_seen_ipv4` / `last_seen_ipv6`).
3. Find the device entry matching the given serial number. Abort if not found.
4. Prefer `last_ipv6` if available, fall back to `last_ipv4`. Abort if neither is present.

### Step 1: Connect and Verify Serial

1. Attempt connection using `CiscoIosConn` via ayclic. Try transport protocols in order:
   - SSH to IPv6 (if available)
   - Telnet to IPv6 (if available)
   - SSH to IPv4 (if available)
   - Telnet to IPv4 (if available)
2. Verify the device serial using `CiscoIosConn::verify_serial(expected_serial)`.
   - **Note:** This method does not exist in ayclic yet. Two new public APIs must be added to ayclic:
     - `parse_serial_from_show_version(output: &str) -> Option<String>` — standalone parser matching `Processor board ID (\S+)`.
     - `CiscoIosConn::verify_serial(expected: &str) -> Result<(), SerialMismatchError>` — runs `show version`, parses serial, returns `Ok(())` on match or an error containing the expected serial, actual serial, and raw `show version` output.
3. If serial verification fails, **abort**.

### Step 2: Fetch and Validate Config

1. Fetch the desired configuration from `--config-url` via `ayurl`.
2. Sanity-check the fetched content before proceeding. **Abort** if any check fails:
   - Content is non-empty.
   - Content is not HTML/XML (reject if it starts with `<` or contains `<html`/`<!DOCTYPE`).
   - Content contains at least some recognizable IOS config patterns (e.g., `hostname`, `interface`, or `end`).

### Step 3: Idempotency Check

1. Run `show running-config` on the device.
2. Normalize both configs using `aycfggen::normalize_for_comparison()`.
   - This strips bare `!` lines, aycfggen markers, trailing whitespace, and trailing blank lines.
   - Additionally filter out `Last configuration change` / `NVRAM config last updated` / `Building configuration...` / `Current configuration :` header lines.
3. If normalized configs match, return `ProvisionResult::AlreadyCurrent` — **done, no reload**.

> **Note:** The desired config is expected to be in IOS-normalized form (as IOS would render it in `show running-config`). Comparison diffs may reveal normalization gaps to address iteratively.

### Step 4: Copy Config to Flash + MD5 Verify

Use ayclic's `config_atomic_to_startup()` — a new public method on `CiscoIosConn`:

1. HTTP-serve the config, copy to flash, verify MD5, then `copy flash:... startup-config`.
2. Per-attempt timeout: 120 seconds. Retry up to 3 times with 2-second delay.
3. **Abort** on MD5 mismatch.

> **Note — ayclic refactoring required:** The existing `config_atomic()` (which targets running-config) must be refactored:
> - Extract the shared logic (HTTP-serve + copy to flash + MD5 verify + copy to target) into a private `config_atomic_inner(config, safety, target)` method, where `target` is `"running-config"` or `"startup-config"`.
> - Keep the existing `config_atomic(config, safety)` as a public wrapper that calls `config_atomic_inner(..., "running-config")` — no API change for existing callers.
> - Add a new public `config_atomic_to_startup(config)` wrapper that calls `config_atomic_inner(..., "startup-config")` with `ChangeSafety::None` (safety reload is not applicable when targeting startup-config).

### Step 5: Reload the Device

Within the same session:

1. Execute `reload in 3` (schedules reload in 3 minutes). Use `run_cmd_chat()` to handle confirmation prompts.
2. Execute `copy startup-config running-config` — this refreshes internal IOS data structures. The session **may or may not hang** depending on the config change; do not assume either behavior.
3. Wait up to 3 minutes in the session (regardless of whether it hangs or remains responsive), then drop the connection and proceed to step 6.

> **Note:** This flow is intentionally conservative. The `reload in 3` ensures the device reboots even if `copy start run` does not disrupt the session. The 3-minute wait matches the reload timer. This pattern is battle-tested.

### Step 6: Wait for Reboot

1. Wait 120 seconds (initial boot time).
2. Poll: attempt TCP connection to the device's SSH port (22) with 5-second timeout.
3. Poll interval: 30 seconds between attempts.
4. Overall timeout: 1200 seconds (20 minutes). **Abort** if exceeded.
5. After TCP probe succeeds, wait an additional 10 seconds for SSH to finish initializing.

### Step 7: Post-Reboot Verification

1. Reconnect to the device using the same transport/credential strategy as step 1.
2. Run `show running-config`.
3. Normalize both the fetched desired config and the running config using `aycfggen::normalize_for_comparison()`, plus filtering timestamp lines.
4. Clean up temp file: `delete /force flash:_aycfgpush_{md5}.cfg`.
5. Compare:
   - If they match: return `ProvisionResult::Success`.
   - If they differ: compute a line-by-line diff, return `ProvisionResult::Mismatch { diff }`.

## Binary Behavior

1. Parse CLI args and env vars.
2. For each `--device` pair, spawn a `provision_device()` task. Limit concurrency to `--concurrency`.
3. Collect results. For each device, print:
   - `AlreadyCurrent` → info log, exit 0
   - `Success` → info log, exit 0
   - `Mismatch` → print diff to stderr, exit 1
   - `ProvisionError` → print error to stderr, exit 1
4. Exit code is 0 only if **all** devices succeed or are already current.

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
- Per-device config URL mapping (currently all devices get the same config URL).
