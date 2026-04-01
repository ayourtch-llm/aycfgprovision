# aycfgprovision — Implementation Plan

This plan breaks the spec into stages that can each be completed by a Sonnet agent following red-green TDD. Each stage is self-contained with clear inputs, outputs, and test expectations.

**Reference:** `docs/detailed-spec.md` for full specification.

---

## Stage 1: Upstream — ayclic serial verification

**Crate:** `/home/ayourtch/ayourtch/rust/ayclic/ayclic/`
**Files to modify:** `src/conn.rs`, `src/lib.rs`, `src/error.rs`

### What to build

1. Add `SerialMismatch` variant to `CiscoIosError` in `src/error.rs`:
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
   Runs `show version` via `self.run_cmd("show version")`, calls `parse_serial_from_show_version()`, returns `Ok(())` on match or `CiscoIosError::SerialMismatch` with expected, actual, and raw output.

4. Re-export `parse_serial_from_show_version` from `src/lib.rs`.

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

**Note:** Test the actual output format of `similar`'s unified diff for identical inputs — it may produce empty output or just headers with no hunks. Define the contract: `unified_diff` returns an empty string when inputs are identical (strip headers if `similar` emits them).

### Tests

- Identical inputs → empty string (no output).
- One line added → diff contains `+` line.
- One line removed → diff contains `-` line.
- Mixed changes → correct unified diff output with `@@` hunk headers.

### Commit criteria

All existing aycfggen tests still pass + new tests pass.

---

## Stage 2.5: Upstream — aycallhome IndexMap compatibility

**Crate:** `/home/ayourtch/ayourtch/rust/aycallhome/`
**Files to modify:** `src/lib.rs`, `Cargo.toml`

### What to build

Add `indexmap` dependency to `Cargo.toml`. Add a new public function alongside the existing `load_devices`:

```rust
pub async fn load_devices_ordered(url: &str) -> IndexMap<String, Device>
```

Same logic as `load_devices()` but returns `IndexMap` instead of `HashMap`. Keep the existing `load_devices()` unchanged for backward compatibility.

### Tests

- `load_devices_ordered` returns devices in insertion order.
- Existing `load_devices` tests still pass.

### Commit criteria

All existing aycallhome tests still pass + new function works.

---

## Stage 3: aycfgprovision scaffolding

**Crate:** `/home/ayourtch/ayourtch/rust/aycfgprovision/`
**Files to create/modify:** `Cargo.toml`, `src/lib.rs`, `src/main.rs`

### What to build

1. Update `Cargo.toml` with `[lib]` and `[[bin]]` sections, add all dependencies:
   - `ayclic` (path), `aycallhome` (path), `ayurl` (path), `aycfggen` (path), `ayping` (path)
   - `tokio`, `tracing`, `tracing-subscriber`, `clap`, `thiserror`, `indexmap`, `chrono`, `rand`, `async-trait`
   - Use relative paths matching the existing crate layout (e.g., `../ayclic/ayclic`, `../aycallhome`, etc.)
   - **Note:** Check if a workspace root `Cargo.toml` exists at `/home/ayourtch/ayourtch/rust/`. If so, add `aycfgprovision` to the `[workspace] members` list.

2. In `src/lib.rs`, define and export:
   - `ProvisionParams` struct with a `ProvisionParams::new()` constructor that takes required args (serial, config_url, address_map, username, password) and fills timeouts with defaults. Do NOT use `impl Default` — `Arc<AddressMapCache>` and credentials have no meaningful defaults.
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
- `ProvisionParams::new()` fills sensible default timeouts (copy=120s, reboot_initial=120s, poll_interval=30s, reboot_timeout=1200s, connect=30s, read=60s, dry_run=false).
- CLI arg parsing: `--device FOC123=http://example.com/cfg` correctly splits on first `=`.
- CLI arg parsing: `--device FOC123=http://example.com/cfg?a=1&b=2` preserves full URL after first `=`.
- CLI arg parsing: duplicate serials → error before running.

### Commit criteria

`cargo build` succeeds, `cargo test` passes, binary runs `--help`.

---

## Stage 4: AddressMapCache

**Files to modify:** `src/lib.rs` (or new `src/address_map.rs`)

### What to build

`AddressMapCache` with:
- `new(urls: Vec<String>, base_interval: Duration)` — loads all URLs via `aycallhome::load_devices_ordered()`, merges into `IndexMap<String, Device>` (latest timestamp wins via `Device::last_seen()`), spawns background refresh task with jittered interval (uniformly random between `base_interval` and `2 * base_interval`).
- `lookup(&self, serial: &str) -> Option<Device>` — reads from `RwLock<IndexMap>`.
- `stop(&self)` — signals the background task to stop via `tokio_util::sync::CancellationToken` or a simple `AtomicBool`.
- Internal: `Arc<RwLock<IndexMap<String, aycallhome::Device>>>` + `tokio::task::JoinHandle` + cancellation signal.

**Note on `load_devices_ordered` return value:** It returns `IndexMap` directly. The merge logic across multiple URLs should iterate all returned maps and keep the entry with the latest `Device::last_seen()` timestamp for each serial.

**Note on `new()` error handling:** `aycallhome::load_devices_ordered()` silently returns an empty map on fetch/parse failure (logs a warning). `AddressMapCache::new()` should succeed even if all URLs return empty — this is not an error (devices may not have registered yet). Return `AddressMapInitFailed` only if the URLs themselves are malformed or the initial load panics.

### Tests

- Load from a `file://` URL pointing to a temp JSON file → devices are found by serial.
- Duplicate serials across two sources → latest `last_seen()` timestamp wins.
- `lookup` for unknown serial → `None`.
- After `stop()`, background task is no longer running.
- Empty URL list → cache works but `lookup` always returns `None`.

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

1. Fetch via `ayurl`:
   ```rust
   let resp = ayurl::get(url).await.map_err(|e| ProvisionError::ConfigFetchFailed { ... })?;
   let text = resp.text().await.map_err(|e| ProvisionError::ConfigFetchFailed { ... })?;
   ```
   **Important:** `ayurl::get(url)` returns a builder implementing `IntoFuture`. Calling `.await` gives a response object. Call `.text().await` on the response to get the `String` content.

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

## Stage 6a: Config normalization

**Files to modify:** `src/lib.rs` (or new `src/normalize.rs`)

### What to build

A public function for aycfgprovision-specific normalization:
```rust
pub fn normalize_config(text: &str) -> String
```
- First apply `aycfggen::normalize_for_comparison()`.
- Then filter out lines matching these case-insensitive prefixes:
  - `Last configuration change`
  - `NVRAM config last updated`
  - `No configuration change since last restart`
  - `Building configuration...`
  - `Current configuration :`

### Tests

- `normalize_config` strips `Last configuration change at 12:34:56 UTC ...` lines.
- `normalize_config` strips `NVRAM config last updated at ...` lines.
- `normalize_config` strips `No configuration change since last restart` lines.
- `normalize_config` strips `Building configuration...` line.
- `normalize_config` strips `Current configuration : 1234 bytes` line.
- `normalize_config` preserves regular config lines (e.g., `hostname Router1`, `interface GigabitEthernet0/1`).
- `normalize_config` chains with `normalize_for_comparison` (bare `!` lines also stripped).
- Leading/trailing whitespace on filtered lines is handled (lines with leading spaces still match).

### Commit criteria

All tests pass.

---

## Stage 6b: Connection logic with transport fallback

**Files to modify:** `src/lib.rs` (or new `src/connect.rs`)

### What to build

A function for multi-transport connection with fallback:
```rust
async fn connect_to_device(
    ipv6: Option<&str>,
    ipv4: Option<&str>,
    username: &str,
    password: &str,
    connect_timeout: Duration,
    read_timeout: Duration,
) -> Result<CiscoIosConn, ProvisionError>
```

Try transports sequentially, moving to the next on failure:
1. SSH to IPv6 (if `ipv6` is `Some`) — target: `[ipv6]:22`
2. Telnet to IPv6 (if `ipv6` is `Some`) — target: `[ipv6]:23`
3. SSH to IPv4 (if `ipv4` is `Some`) — target: `ipv4:22`
4. Telnet to IPv4 (if `ipv4` is `Some`) — target: `ipv4:23`

**How to construct connections:** Use `CiscoIosConn::with_timeouts()`:
```rust
CiscoIosConn::with_timeouts(
    target,                    // e.g., "192.168.1.1:22" or "[::1]:22"
    ConnectionType::Ssh,       // or ConnectionType::Telnet
    username,
    password,
    connect_timeout,           // Duration, default 30s
    read_timeout,              // Duration, default 60s
)
```
This is an async function that returns `Result<CiscoIosConn, CiscoIosError>`.

**TCP connect sub-timeout:** The 5-second TCP connect timeout is a desired optimization. Check if `CiscoIosConn::with_timeouts` already handles this internally via its `timeout` parameter. If not, wrap each attempt in `tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(...))` before calling the full constructor. If `with_timeouts` already controls TCP connect time, just use 5s for the first connect attempt and fall back. **Pragmatic approach:** For the initial implementation, use `connect_timeout` as-is for each attempt. The 5s optimization can be added later if connection fallback is too slow.

If all attempts fail, return `ConnectionFailed` with the last error.

### Tests

- With only IPv4 available, skips IPv6 attempts.
- With only IPv6 available, skips IPv4 attempts.
- Returns `ConnectionFailed` when all transports fail.
- (These tests will likely need to be light/unit-level since actual SSH/Telnet connections require a device or mock.)

### Commit criteria

All tests pass. Connection function is usable from `provision_device`.

---

## Stage 6c: Wire Steps 0-3 into provision_device

**Files to modify:** `src/lib.rs`

### What to build

Implement the first half of `provision_device()`:

1. **Step 0:** `address_map.lookup(&params.serial)` → resolve IPv6/IPv4. Return `DeviceNotFound` or `NoAddress`.
2. **Step 1:** `connect_to_device(...)` + `conn.verify_serial(&params.serial)`. Return `SerialMismatch` on failure.
3. **Step 2:** `fetch_and_validate_config(&params.config_url)`.
4. **Step 3:** `conn.run_cmd("show running-config")` + `normalize_config()` on both + compare.
   - Match → return `AlreadyCurrent`.
   - Differ + `dry_run` → return `InitialMismatch { diff }` via `aycfggen::unified_diff()`.
   - Differ + not dry_run → continue (Steps 4+ implemented in later stages, use `todo!()` for now).

### Tests

- Device not in cache → `DeviceNotFound`.
- Device has no IP → `NoAddress`.
- (With mocked/stubbed connection) serial mismatch → `SerialMismatch`.
- (With mocked/stubbed connection) config matches → `AlreadyCurrent`.
- (With mocked/stubbed connection) dry_run + config differs → `InitialMismatch` with diff.

### Commit criteria

All tests pass. `provision_device()` handles Steps 0-3 end-to-end.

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

Named constants:
```rust
const COPY_MAX_RETRIES: u32 = 3;
const COPY_RETRY_DELAY_SECS: u64 = 2;
```

Steps:
1. `ayclic::md5_hex_as_flash_content(config)` → md5 hash string.
2. Flash filename: `_aycfgprovision_{md5}.cfg` (the full flash path is `flash:_aycfgprovision_{md5}.cfg`).
3. `ayclic::local_ip_for_target(conn.target())` → local IP string. `conn.target()` returns `&str` with the target address.
4. Start HTTP server:
   ```rust
   ayclic::start_config_http(
       config.as_bytes().to_vec(),  // content: Vec<u8>
       &local_ip,                    // bind_ip: &str
       &flash_file,                  // filename: &str
   ) -> Result<(String, u16, JoinHandle<()>), CiscoIosError>
   ```
   Returns `(ip, port, server_handle)`.
5. `conn.run_cmd_chat(format!("copy http://{}:{}/{} flash:{}", ip, port, flash_file, flash_file), extra_prompts)` with `tokio::time::timeout(copy_timeout)`, retry up to `COPY_MAX_RETRIES` with `COPY_RETRY_DELAY_SECS` delay.
   IOS copy prompts to handle via `extra_prompts`:
   - `Destination filename [...]?` → `"\n"` (accept default)
   - `%Error` in output → treat as failure, retry.
   Note: `run_cmd_chat` already handles standard `]?` and `[confirm]` prompts by default.
6. `conn.run_cmd(format!("verify /md5 flash:{}", flash_file))` → `ayclic::parse_verify_md5(&output)` → compare with expected. Return `Md5Mismatch` on failure.
7. `conn.run_cmd_chat(format!("copy flash:{} startup-config", flash_file), extra_prompts)` → return `CopyToStartupFailed` on failure.
   IOS prompts: `Destination filename [startup-config]?` → `"\n"` (accept default).
8. Return `Ok(flash_file)`.

### Tests

- `ayclic::md5_hex_as_flash_content("known content")` produces expected hash.
- Flash filename format `_aycfgprovision_{hash}.cfg` is correct for known input.
- Named constants `COPY_MAX_RETRIES == 3` and `COPY_RETRY_DELAY_SECS == 2`.
- (With mocked connection) successful sequence returns flash filename.
- (With mocked connection) MD5 mismatch returns `Md5Mismatch` error with expected/actual hashes.
- (With mocked connection) copy to startup failure returns `CopyToStartupFailed`.

### Commit criteria

All tests pass.

---

## Stage 8: Reload + reboot wait + ping loop

**Files to modify:** `src/lib.rs` (or new `src/reload.rs`)

### What to build

Named constant:
```rust
const RELOAD_WAIT_SECS: u64 = 180; // 3 minutes, matches "reload in 3"
const POST_PING_GRACE_SECS: u64 = 10;
const SERIAL_MISMATCH_RETRY_DELAY_SECS: u64 = 60;
```

1. Reload function:
   ```rust
   async fn reload_device(conn: &mut CiscoIosConn) -> Result<(), ProvisionError>
   ```
   - `conn.run_cmd_chat("reload in 3", extra_prompts)` with prompts:
     - `[yes/no]` → `"no\n"` (do not save running-config)
     - `[confirm]` → `"\n"`
   - On error → `ReloadFailed`.
   - `conn.run_cmd_chat("copy startup-config running-config", ...)` — ignore result (may error, may hang).
   - Sleep `RELOAD_WAIT_SECS` (3 minutes, keeping session alive). Use `tokio::time::sleep()`.
   - `conn.disconnect()` (drop the session).

2. Wait-for-reboot function:
   ```rust
   async fn wait_for_reboot(
       serial: &str,
       address_map: &AddressMapCache,
       params: &ProvisionParams,
       deadline: Instant,
       skip_initial_wait: bool,
   ) -> Result<(Option<String>, Option<String>), ProvisionError>
   ```
   Returns `(ipv6, ipv4)` tuple of the latest resolved addresses.

   **Overall timeout tracking:** The caller creates `deadline = Instant::now() + Duration::from_secs(reboot_timeout_secs)` before the first call. The same `deadline` is passed on retry loops from Stage 9. All timeout checks use `Instant::now() > deadline`.

   - If `!skip_initial_wait`: sleep `reboot_initial_wait_secs` (check deadline first).
   - Poll loop with `reboot_poll_interval_secs` interval:
     - Check `Instant::now() > deadline` → `RebootTimeout`.
     - `address_map.lookup(serial)` → resolve IPv6/IPv4.
     - `ayping::ping(ip, Duration::from_secs(5))` (try IPv6 first if available, then IPv4) → continue on failure.
   - On ping success: sleep `POST_PING_GRACE_SECS` (10 seconds), return resolved addresses.

### Tests

- Reload prompt handling: "no" to save, confirm reload.
- `RELOAD_WAIT_SECS == 180`.
- Wait-for-reboot with `skip_initial_wait=true` skips the initial sleep.
- Wait-for-reboot returns `RebootTimeout` when deadline is already past.
- Wait-for-reboot returns resolved addresses on successful ping.

### Commit criteria

All tests pass.

---

## Stage 9: Post-reboot verification (with retry loop)

**Files to modify:** `src/lib.rs`

### What to build

Wire Steps 6-7 into `provision_device()`, replacing the `todo!()` from Stage 6c:

1. Create deadline: `let deadline = Instant::now() + Duration::from_secs(params.reboot_timeout_secs);`
2. Call `reload_device(&mut conn)`.
3. Enter verify loop:
   ```rust
   let mut skip_initial_wait = false;
   loop {
       let (ipv6, ipv4) = wait_for_reboot(serial, &address_map, &params, deadline, skip_initial_wait).await?;
       let mut conn = connect_to_device(ipv6, ipv4, ...).await?; // ConnectionFailed → map to PostRebootConnectionFailed
       match conn.verify_serial(&params.serial).await {
           Ok(()) => break, // proceed to verification
           Err(_) => {
               info!("Wrong serial at IP, waiting for address map refresh...");
               tokio::time::sleep(Duration::from_secs(SERIAL_MISMATCH_RETRY_DELAY_SECS)).await;
               skip_initial_wait = true;
               continue;
           }
       }
   }
   ```
4. On successful serial match:
   - `conn.run_cmd("show running-config")`.
   - `normalize_config()` on both desired and actual.
   - `conn.run_cmd_chat("delete /force flash:{flash_file}", ...)` — cleanup.
   - Compare: return `Success` or `Mismatch { diff }` using `aycfggen::unified_diff()`.

### Tests

- Serial mismatch post-reboot loops back (does not abort).
- Serial mismatch retry uses `skip_initial_wait = true`.
- Successful verification returns `Success` when configs match.
- Config mismatch returns `Mismatch` with unified diff.
- Flash temp file cleanup command is issued.
- Overall deadline is checked on each iteration (timeout eventually triggers `RebootTimeout`).

### Commit criteria

All tests pass. `provision_device()` is feature-complete.

---

## Stage 10: Binary CLI + concurrency

**Files to modify:** `src/main.rs`

### What to build

Complete the binary:

1. Parse `--device` args with `splitn(2, '=')` → `Vec<(String, String)>`.
2. Validate no duplicate serials (use `IndexMap` to detect) → abort with error if found.
3. Read `IOS_USERNAME` / `IOS_PASSWORD` from env → abort if missing.
4. Create `AddressMapCache::new(urls, Duration::from_secs(60))`.
5. Spawn `provision_device()` tasks with `tokio::sync::Semaphore` limiting to `--concurrency`.
6. Collect results, print output per spec:
   - `AlreadyCurrent` → info log, contributes to exit 0.
   - `InitialMismatch` → diff to stdout, info log, contributes to exit 1.
   - `Success` → info log, contributes to exit 0.
   - `Mismatch` → diff to stdout, warn log, contributes to exit 1.
   - Error → message to stderr, contributes to exit 1.
7. `address_map.stop()` before exit.
8. Exit 0 only if all devices succeeded or were already current. Exit 1 = "differences found" (like `diff(1)`) or error.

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
Stage 1 (ayclic: serial) ───┐
Stage 2 (aycfggen: diff) ───┤
Stage 2.5 (aycallhome: idx) ┤
                             └─ 3 (scaffold) ─ 4 (cache) ─ 5 (fetch) ─ 6a (normalize)
                                ─ 6b (connect) ─ 6c (wire 0-3) ─ 7 (flash) ─ 8 (reload)
                                ─ 9 (verify loop) ─ 10 (binary)
```

- Stages 1, 2, and 2.5 can run in parallel (different crates).
- Stages 3 → 4 → 5 → 6a → 6b → 6c → 7 → 8 → 9 → 10 are sequential.
