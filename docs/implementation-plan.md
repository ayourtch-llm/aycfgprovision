# aycfgpush — Implementation Plan

This plan breaks the spec into stages that can each be completed by a Sonnet agent following red-green TDD. Each stage is self-contained with clear inputs, outputs, and test expectations.

**Reference:** `docs/detailed-spec.md` for full specification.

---

## Stage 1: Upstream — ayclic serial verification

**Crate:** `/home/ayourtch/ayourtch/rust/ayclic/ayclic/`
**Files to modify:** `src/conn.rs`, `src/lib.rs`, `src/error.rs`

### What to build

1. Add `SerialMismatchError` to `src/error.rs`:
   ```rust
   #[error("Serial mismatch: expected {expected}, got {actual}")]
   SerialMismatch { expected: String, actual: String, show_version_output: String }
   ```

2. Add standalone parser in `src/conn.rs`:
   ```rust
   pub fn parse_serial_from_show_version(output: &str) -> Option<String>
   ```
   Match `Processor board ID (\S+)` in the output, return the captured group.

3. Add method on `CiscoIosConn` in `src/conn.rs`:
   ```rust
   pub async fn verify_serial(&mut self, expected: &str) -> Result<(), CiscoIosError>
   ```
   Runs `show version`, calls `parse_serial_from_show_version()`, returns `Ok(())` on match or `CiscoIosError::SerialMismatch` with expected, actual, and raw output.

4. Re-export both from `src/lib.rs`.

### Tests

- `parse_serial_from_show_version` with real `show version` output from various IOS versions (C9300, ISR, etc.) → extracts correct serial.
- `parse_serial_from_show_version` with garbage input → returns `None`.
- `parse_serial_from_show_version` with output missing `Processor board ID` → returns `None`.

### Commit criteria

All existing ayclic tests still pass + new tests pass.

---

## Stage 2: Upstream — aycfggen unified_diff

**Crate:** `/home/ayourtch/ayourtch/rust/aycfggen/`
**Files to modify:** `src/round_trip.rs` (or new `src/diff.rs`), `src/lib.rs`

### What to build

Add a public function:
```rust
pub fn unified_diff(a: &str, b: &str) -> String
```
Wraps `similar::TextDiff::from_lines(a, b)` and returns a unified diff string. `similar` is already a dependency of aycfggen.

### Tests

- Identical inputs → empty string.
- One line added → diff shows `+` line.
- One line removed → diff shows `-` line.
- Mixed changes → correct unified diff output.

### Commit criteria

All existing aycfggen tests still pass + new tests pass.

---

## Stage 3: aycfgpush scaffolding

**Crate:** `/home/ayourtch/ayourtch/rust/aycfgpush/`
**Files to create/modify:** `Cargo.toml`, `src/lib.rs`, `src/main.rs`

### What to build

1. Update `Cargo.toml` with `[lib]` and `[[bin]]` sections, add all dependencies:
   - `ayclic` (path), `aycallhome` (path), `ayurl` (path), `aycfggen` (path), `ayping` (path)
   - `tokio`, `tracing`, `tracing-subscriber`, `clap`, `thiserror`, `indexmap`, `chrono`, `rand`
   - Use relative paths matching the existing crate layout (e.g., `../ayclic/ayclic`, `../aycallhome`, etc.)

2. In `src/lib.rs`, define and export:
   - `ProvisionParams` struct (all fields from spec, with `Arc<AddressMapCache>`)
   - `ProvisionResult` enum (`AlreadyCurrent`, `InitialMismatch`, `Success`, `Mismatch`)
   - `ProvisionError` enum (all variants from spec, using `ayclic::CiscoIosError`)
   - Stub `pub async fn provision_device(params: ProvisionParams) -> Result<ProvisionResult, ProvisionError>` that returns `unimplemented!()`
   - Stub `pub struct AddressMapCache`

3. In `src/main.rs`, set up:
   - `clap` argument parsing: `--device`, `--address-map-url`, `--concurrency`, `--dry-run`
   - Tracing subscriber init with `EnvFilter`
   - Skeleton main that parses args, validates no duplicate serials, and prints them.

### Tests

- `ProvisionError` implements `std::error::Error` and `Display`.
- `ProvisionResult` variants can be constructed.
- `ProvisionParams` default timeout values are sensible (add `impl Default` or a builder).
- CLI arg parsing: `--device FOC123=http://example.com/cfg` correctly splits on first `=`.
- CLI arg parsing: duplicate serials → error before running.

### Commit criteria

`cargo build` succeeds, `cargo test` passes, binary runs `--help`.

---

## Stage 4: AddressMapCache

**Files to modify:** `src/lib.rs` (or new `src/address_map.rs`)

### What to build

`AddressMapCache` with:
- `new(urls: Vec<String>, base_interval: Duration)` — loads all URLs via `aycallhome::load_devices()`, merges into `IndexMap<String, Device>` (latest timestamp wins via `Device::last_seen()`), spawns background refresh task with jittered interval (`base_interval` to `2 * base_interval`).
- `lookup(&self, serial: &str) -> Option<Device>` — reads from `RwLock<IndexMap>`.
- `stop(&self)` — signals the background task to stop.
- Internal: `Arc<RwLock<IndexMap<String, aycallhome::Device>>>` + `tokio::task::JoinHandle` + cancellation token.

### Tests

- Load from a `file://` URL pointing to a temp JSON file → devices are found by serial.
- Duplicate serials across two sources → latest timestamp wins.
- `lookup` for unknown serial → `None`.
- After `stop()`, background task is no longer running.

### Commit criteria

All tests pass. `AddressMapCache` is usable from `provision_device`.

---

## Stage 5: Config fetch + sanity validation

**Files to modify:** `src/lib.rs` (or new `src/config.rs`)

### What to build

A function (internal to the library):
```rust
async fn fetch_and_validate_config(url: &str) -> Result<String, ProvisionError>
```

1. Fetch via `ayurl::get(url).await` → map errors to `ConfigFetchFailed`.
2. Sanity checks (return `ConfigSanityFailed` on failure):
   - Non-empty.
   - Not HTML/XML: reject if trimmed content starts with `<` or contains `<html` or `<!DOCTYPE` (case-insensitive).
   - Contains all three IOS markers:
     - At least one line starting with `hostname ` (with trailing space).
     - At least one line starting with `interface `.
     - At least one line that is exactly `end`.

### Tests

- Valid IOS config → returns content.
- Empty content → `ConfigSanityFailed`.
- HTML error page → `ConfigSanityFailed`.
- Config missing `hostname` → `ConfigSanityFailed`.
- Config missing `interface` → `ConfigSanityFailed`.
- Config missing `end` → `ConfigSanityFailed`.
- Config with all markers → success.
- Fetch from `file://` URL with valid content → success.

### Commit criteria

All tests pass.

---

## Stage 6: Config normalization + idempotency check

**Files to modify:** `src/lib.rs` (or new `src/normalize.rs`)

### What to build

1. A function for aycfgpush-specific normalization:
   ```rust
   pub fn normalize_config(text: &str) -> String
   ```
   - First apply `aycfggen::normalize_for_comparison()`.
   - Then filter out lines matching (case-insensitive prefixes):
     - `Last configuration change`
     - `NVRAM config last updated`
     - `No configuration change since last restart`
     - `Building configuration...`
     - `Current configuration :`

2. Wire into `provision_device()`: Steps 0-3 of the algorithm.
   - Resolve device IP from `AddressMapCache`.
   - Connect with transport fallback (SSH IPv6 → Telnet IPv6 → SSH IPv4 → Telnet IPv4), 5s TCP timeout per attempt, `connect_timeout_secs` overall per attempt.
   - Verify serial.
   - Fetch and validate config (Stage 5).
   - Run `show running-config`, normalize both, compare.
   - Return `AlreadyCurrent` or `InitialMismatch` (if dry_run) or proceed.

### Tests

- `normalize_config` strips `Last configuration change ...` lines.
- `normalize_config` strips `Building configuration...` line.
- `normalize_config` strips `Current configuration : 1234 bytes` line.
- `normalize_config` preserves regular config lines.
- `normalize_config` chains with `normalize_for_comparison` (bare `!` lines also stripped).

### Commit criteria

All tests pass. `provision_device()` works through Step 3 (at least with mocked connections for the device interaction parts).

---

## Stage 7: Copy to flash + MD5 + copy to startup

**Files to modify:** `src/lib.rs` (or new `src/flash.rs`)

### What to build

A function (internal):
```rust
async fn copy_config_to_startup(
    conn: &mut CiscoIosConn,
    config: &str,
    copy_timeout_secs: u64,
) -> Result<String, ProvisionError>
```
Returns the flash filename for later cleanup.

Steps:
1. `ayclic::md5_hex_as_flash_content(config)` → md5 hash.
2. Flash filename: `_aycfgpush_{md5}.cfg`.
3. `ayclic::local_ip_for_target(conn.target())` → local IP.
4. `ayclic::start_config_http(config, &local_ip, &flash_file)` → `(ip, port, handle)`.
5. `conn.run_cmd_chat("copy http://...", ...)` with timeout, retry up to `COPY_MAX_RETRIES` (3) with `COPY_RETRY_DELAY_SECS` (2) — named constants.
6. `conn.run_cmd("verify /md5 flash:...")` → `ayclic::parse_verify_md5()` → compare. Return `Md5Mismatch` on failure.
7. `conn.run_cmd_chat("copy flash:... startup-config", ...)` → return `CopyToStartupFailed` on failure.

### Tests

- MD5 computation produces expected hash for known input.
- Flash filename format is correct.
- Named constants `COPY_MAX_RETRIES` and `COPY_RETRY_DELAY_SECS` exist and have expected values.
- (With mocked connection) successful copy + verify + apply sequence returns flash filename.
- (With mocked connection) MD5 mismatch returns `Md5Mismatch` error.

### Commit criteria

All tests pass.

---

## Stage 8: Reload + reboot wait + ping loop

**Files to modify:** `src/lib.rs` (or new `src/reload.rs`)

### What to build

1. Reload function:
   ```rust
   async fn reload_device(conn: &mut CiscoIosConn) -> Result<(), ProvisionError>
   ```
   - `run_cmd_chat("reload in 3", extra_prompts)` with prompts:
     - `Save? [yes/no]:` → `"no\n"`
     - `[confirm]` → `"\n"`
   - On error → `ReloadFailed`.
   - `run_cmd_chat("copy startup-config running-config", ...)` — ignore result.
   - Sleep 3 minutes (keeping session alive).
   - Drop/disconnect.

2. Wait-for-reboot function:
   ```rust
   async fn wait_for_reboot(
       serial: &str,
       address_map: &AddressMapCache,
       params: &RebootWaitParams,
       skip_initial_wait: bool,
   ) -> Result<IpAddr, ProvisionError>
   ```
   - If `!skip_initial_wait`: sleep `reboot_initial_wait_secs`.
   - Poll loop with `reboot_poll_interval_secs` interval, `reboot_timeout_secs` overall:
     - `address_map.lookup(serial)` → resolve IP (IPv6 preferred).
     - `ayping::ping(ip, timeout)` → continue on failure.
   - On ping success: sleep 10 seconds, return the IP.
   - On overall timeout: `RebootTimeout`.

### Tests

- Reload prompt handling: "no" to save, confirm reload.
- Wait-for-reboot with `skip_initial_wait=true` skips the initial sleep.
- Wait-for-reboot returns `RebootTimeout` when overall timeout exceeded.
- Wait-for-reboot returns resolved IP on successful ping.

### Commit criteria

All tests pass.

---

## Stage 9: Post-reboot verification (with retry loop)

**Files to modify:** `src/lib.rs`

### What to build

Wire Step 7 into `provision_device()`:

1. After `wait_for_reboot` returns an IP:
   - Connect using transport fallback (same as Step 1).
   - `verify_serial()` — on mismatch, wait 60s, loop back to `wait_for_reboot(skip_initial_wait=true)`. Continue until overall `reboot_timeout_secs`.
2. On successful serial match:
   - `run_cmd("show running-config")`.
   - `normalize_config()` on both desired and actual.
   - `run_cmd_chat("delete /force flash:_aycfgpush_{md5}.cfg", ...)` — cleanup.
   - Compare: return `Success` or `Mismatch { diff }` using `aycfggen::unified_diff()`.

### Tests

- Serial mismatch post-reboot loops back (does not abort).
- Successful verification returns `Success` when configs match.
- Config mismatch returns `Mismatch` with unified diff.
- Flash temp file cleanup command is issued.
- Overall timeout still applies across retry loops.

### Commit criteria

All tests pass. `provision_device()` is feature-complete.

---

## Stage 10: Binary CLI + concurrency

**Files to modify:** `src/main.rs`

### What to build

Complete the binary:

1. Parse `--device` args with `splitn(2, '=')` → `Vec<(String, String)>`.
2. Validate no duplicate serials → abort with error if found.
3. Read `IOS_USERNAME` / `IOS_PASSWORD` from env → abort if missing.
4. Create `AddressMapCache::new(urls, Duration::from_secs(60))`.
5. Spawn `provision_device()` tasks with `tokio::sync::Semaphore` limiting to `--concurrency`.
6. Collect results, print output per spec:
   - `AlreadyCurrent` → info log, contributes to exit 0.
   - `InitialMismatch` → diff to stdout, exit 1.
   - `Success` → info log, contributes to exit 0.
   - `Mismatch` → diff to stdout, exit 1.
   - Error → message to stderr, exit 1.
7. `address_map.stop()` before exit.
8. Exit 0 only if all devices succeeded or were already current.

### Tests

- Duplicate serial detection in arg parsing.
- `splitn(2, '=')` correctly handles URLs with `=` in query params.
- Missing env vars → meaningful error message.
- (Integration-style) With mocked everything, multiple devices with `--concurrency 2` run concurrently.

### Commit criteria

All tests pass. `cargo build` produces working binary. `--help` output matches spec.

---

## Stage ordering and dependencies

```
Stage 1 (ayclic: serial) ──┐
Stage 2 (aycfggen: diff) ──┼── Stage 3 (scaffolding) ── Stage 4 (cache) ── Stage 5 (fetch)
                            │         ── Stage 6 (normalize + idempotency)
                            │         ── Stage 7 (flash copy)
                            │         ── Stage 8 (reload + wait)
                            │         ── Stage 9 (post-reboot verify)
                            └──────── Stage 10 (binary CLI)
```

Stages 1 and 2 can run in parallel (different crates).
Stages 3-9 are sequential (each builds on prior).
Stage 10 depends on all prior stages.
