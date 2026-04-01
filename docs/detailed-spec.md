# aycfgpush — Detailed Specification

## Overview

aycfgpush is a one-shot configuration push tool for Cisco IOS switches and routers. It replaces the entire startup-config of a device with a desired configuration fetched from a URL, then reloads the device and verifies the result.

The core logic lives in a **library crate** (`aycfgpush-lib`), with a thin binary crate that drives one or more provisioning operations concurrently.

## Crate Structure

```
aycfgpush/
  Cargo.toml          (workspace)
  crates/
    aycfgpush-lib/    (library: core provisioning logic)
    aycfgpush/        (binary: CLI entry point)
```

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
| `md-5` / `digest` | MD5 hashing for flash file verification |
| `thiserror` | Error types |

## CLI Arguments (binary crate)

```
aycfgpush \
  --serial <SERIAL>           # Device serial number (can repeat for multiple devices)
  --config-url <URL>          # URL of desired configuration file (fetched via ayurl)
  --device-url <URL>          # URL(s) to aycallhome Device JSON lists (can repeat)
  --concurrency <N>           # Max simultaneous provisioning operations (default: 1)
```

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
    pub device_urls: Vec<String>,
    pub username: String,
    pub password: String,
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

Covers: device not found in sources, connection failure, serial mismatch, copy/MD5 failure, reload timeout, post-reboot connection failure, etc.

## Algorithm

### Step 0: Resolve Device IP

1. Load device lists from all `--device-url` URLs using `aycallhome::load_devices()`.
2. Find the device entry matching the given serial number. Abort if not found.
3. Prefer `last_ipv6` if available, fall back to `last_ipv4`. Abort if neither is present.

### Step 1: Connect and Verify Serial

1. Attempt connection using `CiscoIosConn` via ayclic. Try transport protocols in order:
   - Telnet to IPv6 (if available)
   - SSH to IPv6 (if available)
   - Telnet to IPv4 (if available)
   - SSH to IPv4 (if available)
2. Run `show version` and parse the serial number from the output.
3. If the serial does not match the expected value, **abort**.

### Step 2: Idempotency Check

1. Fetch the desired configuration from `--config-url` via `ayurl`.
2. Run `show startup-config` on the device.
3. Normalize both configs using `aycfggen::normalize_for_comparison()`.
   - This strips bare `!` lines, aycfggen markers, trailing whitespace, and trailing blank lines.
   - Additionally filter out `Last configuration change` / `NVRAM config last updated` timestamp lines.
4. If normalized configs match, return `ProvisionResult::AlreadyCurrent` — **done, no reload**.

### Step 3: Copy Config to Flash + MD5 Verify

Reuse the pattern from `ayclic`'s `config_atomic()`, but target startup-config:

1. Compute MD5 of the desired config content (using the same line-ending normalization as `ayclic::md5_hex_as_flash_content()`).
2. Generate temp filename: `flash:_aycfgpush_{md5}.cfg`.
3. Determine local IP reachable from the device (UDP connect trick, same as ayclic).
4. Start a one-shot HTTP server serving the config content.
5. On the device, execute: `copy http://<local_ip>:<port>/<filename> flash:_aycfgpush_{md5}.cfg`
   - Use `run_cmd_chat()` for interactive prompt handling.
   - Retry up to 3 times with 2-second delay on failure.
6. Verify: `verify /md5 flash:_aycfgpush_{md5}.cfg` — parse the hash, compare to expected. **Abort** if mismatch.
7. Apply: `copy flash:_aycfgpush_{md5}.cfg startup-config` (using `run_cmd_chat()`).
8. Clean up temp file: `delete /force flash:_aycfgpush_{md5}.cfg`.

### Step 4: Reload the Device

Within the same session:

1. Execute `reload in 3` (schedules reload in 3 minutes). Use `run_cmd_chat()` to handle confirmation prompts.
2. Execute `copy startup-config running-config` — this will update internal IOS data structures. **Expect the session to hang.**
3. On timeout/hang, drop the connection and proceed to step 5.

### Step 5: Wait for Reboot

1. Wait 120 seconds (initial boot time).
2. Poll: attempt TCP connection to the device's SSH port (22) with 5-second timeout.
3. Poll interval: 30 seconds between attempts.
4. Overall timeout: 1200 seconds (20 minutes). **Abort** if exceeded.

### Step 6: Post-Reboot Verification

1. Reconnect to the device using the same transport/credential strategy as step 1.
2. Run `show running-config`.
3. Normalize both the fetched desired config and the running config using `aycfggen::normalize_for_comparison()`, plus filtering timestamp lines.
4. Compare:
   - If they match: return `ProvisionResult::Success`.
   - If they differ: compute a line-by-line diff, return `ProvisionResult::Mismatch { diff }`.

## Binary Behavior

1. Parse CLI args and env vars.
2. For each `--serial`, spawn a `provision_device()` task. Limit concurrency to `--concurrency`.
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
