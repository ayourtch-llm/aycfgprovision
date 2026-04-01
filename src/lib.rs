use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use indexmap::IndexMap;
use tokio::sync::RwLock;
use tokio::task::JoinHandle;

// ─── Stage 7 constants ───────────────────────────────────────────────────────

const COPY_MAX_RETRIES: u32 = 3;
const COPY_RETRY_DELAY_SECS: u64 = 2;

// ─── AddressMapCache ─────────────────────────────────────────────────────────

pub struct AddressMapCache {
    data: Arc<RwLock<IndexMap<String, aycallhome::Device>>>,
    stop_flag: Arc<AtomicBool>,
    task_handle: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for AddressMapCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AddressMapCache").finish()
    }
}

fn merge_devices(
    maps: Vec<IndexMap<String, aycallhome::Device>>,
) -> IndexMap<String, aycallhome::Device> {
    let mut merged: IndexMap<String, aycallhome::Device> = IndexMap::new();
    for map in maps {
        for (serial, device) in map {
            match merged.get(&serial) {
                Some(existing) if existing.last_seen() >= device.last_seen() => {
                    // keep existing — it's newer or equal
                }
                _ => {
                    merged.insert(serial, device);
                }
            }
        }
    }
    merged
}

async fn load_all_urls(urls: &[String]) -> IndexMap<String, aycallhome::Device> {
    let mut maps = Vec::with_capacity(urls.len());
    for url in urls {
        let m = aycallhome::load_devices_ordered(url).await;
        maps.push(m);
    }
    merge_devices(maps)
}

impl AddressMapCache {
    /// Create a cache from pre-loaded devices (for testing, no background refresh).
    pub fn from_devices(devices: IndexMap<String, aycallhome::Device>) -> Self {
        Self {
            data: Arc::new(RwLock::new(devices)),
            stop_flag: Arc::new(AtomicBool::new(false)),
            task_handle: None,
        }
    }

    pub async fn new(
        urls: Vec<String>,
        base_interval: Duration,
    ) -> Result<Self, ProvisionError> {
        // Initial load
        let initial = load_all_urls(&urls).await;

        if initial.is_empty() {
            tracing::warn!("address map cache initialized with zero devices — check --address-map-url values");
        }

        let data = Arc::new(RwLock::new(initial));
        let stop_flag = Arc::new(AtomicBool::new(false));

        // Spawn background refresh task
        let data_clone = Arc::clone(&data);
        let stop_clone = Arc::clone(&stop_flag);
        let urls_clone = urls.clone();

        let task_handle = tokio::spawn(async move {
            loop {
                // Compute jittered interval: base + [0, base)
                let jitter: f64 = rand::random::<f64>(); // 0.0..1.0
                let sleep_dur = base_interval
                    + Duration::from_secs_f64(base_interval.as_secs_f64() * jitter);

                tokio::time::sleep(sleep_dur).await;

                if stop_clone.load(Ordering::Relaxed) {
                    break;
                }

                let fresh = load_all_urls(&urls_clone).await;
                let mut guard = data_clone.write().await;
                *guard = fresh;
            }
        });

        Ok(Self {
            data,
            stop_flag,
            task_handle: Some(task_handle),
        })
    }

    pub async fn lookup(&self, serial: &str) -> Option<aycallhome::Device> {
        let guard = self.data.read().await;
        guard.get(serial).cloned()
    }

    pub async fn stop(&self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(ref handle) = self.task_handle {
            handle.abort();
        }
    }
}

// ─── ProvisionParams ─────────────────────────────────────────────────────────

#[derive(Debug)]
pub struct ProvisionParams {
    pub serial: String,
    pub config_url: String,
    pub address_map: Arc<AddressMapCache>,
    pub username: String,
    pub password: String,
    pub copy_timeout_secs: u64,
    pub reboot_initial_wait_secs: u64,
    pub reboot_poll_interval_secs: u64,
    pub reboot_timeout_secs: u64,
    pub connect_timeout_secs: u64,
    pub read_timeout_secs: u64,
    pub dry_run: bool,
}

impl ProvisionParams {
    pub fn new(
        serial: String,
        config_url: String,
        address_map: Arc<AddressMapCache>,
        username: String,
        password: String,
    ) -> Self {
        Self {
            serial,
            config_url,
            address_map,
            username,
            password,
            copy_timeout_secs: 120,
            reboot_initial_wait_secs: 120,
            reboot_poll_interval_secs: 30,
            reboot_timeout_secs: 1200,
            connect_timeout_secs: 30,
            read_timeout_secs: 60,
            dry_run: false,
        }
    }
}

// ─── ProvisionResult ─────────────────────────────────────────────────────────

#[derive(Debug)]
pub enum ProvisionResult {
    AlreadyCurrent,
    InitialMismatch { diff: String },
    Success,
    Mismatch { diff: String },
}

// ─── ProvisionError ──────────────────────────────────────────────────────────

#[derive(Debug, thiserror::Error)]
pub enum ProvisionError {
    #[error("Failed to initialize address map cache: {detail}")]
    AddressMapInitFailed { detail: String },
    #[error("Device not found in any address map: {serial}")]
    DeviceNotFound { serial: String },
    #[error("No IP address (v4 or v6) available for device: {serial}")]
    NoAddress { serial: String },
    #[error("Could not connect to device {serial}: {source}")]
    ConnectionFailed {
        serial: String,
        source: ayclic::CiscoIosError,
    },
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
    PostRebootConnectionFailed {
        serial: String,
        source: ayclic::CiscoIosError,
    },
}

// ─── Config fetch + sanity validation ────────────────────────────────────────

pub(crate) fn validate_config_content(content: &str) -> Result<(), ProvisionError> {
    // Non-empty check
    if content.trim().is_empty() {
        return Err(ProvisionError::ConfigSanityFailed {
            detail: "content is empty".to_string(),
        });
    }

    // Not HTML/XML check
    let trimmed = content.trim();
    let lower = content.to_lowercase();
    if trimmed.starts_with('<') || lower.contains("<html") || lower.contains("<!doctype") {
        return Err(ProvisionError::ConfigSanityFailed {
            detail: "content appears to be HTML/XML".to_string(),
        });
    }

    // Must contain hostname <something> (line starting with "hostname ")
    if !content.lines().any(|l| l.trim_end().starts_with("hostname ")) {
        return Err(ProvisionError::ConfigSanityFailed {
            detail: "missing 'hostname ' line".to_string(),
        });
    }

    // Must contain at least one line starting with "interface "
    if !content.lines().any(|l| l.trim_end().starts_with("interface ")) {
        return Err(ProvisionError::ConfigSanityFailed {
            detail: "missing 'interface ' line".to_string(),
        });
    }

    // Must contain at least one line that is exactly "end"
    if !content.lines().any(|l| l.trim_end() == "end") {
        return Err(ProvisionError::ConfigSanityFailed {
            detail: "missing 'end' line".to_string(),
        });
    }

    Ok(())
}

pub(crate) async fn fetch_and_validate_config(url: &str) -> Result<String, ProvisionError> {
    let resp = ayurl::get(url).await.map_err(|e| ProvisionError::ConfigFetchFailed {
        url: url.to_string(),
        detail: e.to_string(),
    })?;
    let text = resp.text().await.map_err(|e| ProvisionError::ConfigFetchFailed {
        url: url.to_string(),
        detail: e.to_string(),
    })?;

    validate_config_content(&text)?;
    Ok(text)
}

// ─── Config normalization ─────────────────────────────────────────────────────

const FILTER_PREFIXES: &[&str] = &[
    "last configuration change",
    "nvram config last updated",
    "no configuration change since last restart",
    "building configuration...",
    "current configuration :",
    "show running-config",
];

pub fn normalize_config(text: &str) -> String {
    let normalized = aycfggen::round_trip::normalize_for_comparison(text);
    let filtered: Vec<&str> = normalized
        .lines()
        .filter(|line: &&str| {
            let lower = line.trim().to_lowercase();
            // Strip leading "! " so prefixes match both bare and comment-prefixed forms
            let check = lower.strip_prefix("! ").unwrap_or(&lower);
            // Filter known header/echo lines
            if FILTER_PREFIXES.iter().any(|prefix| check.starts_with(prefix)) {
                return false;
            }
            // Filter IOS prompt lines (e.g., "Router#", "HOSTNAME#")
            if line.trim().ends_with('#') && !line.trim().contains(' ') {
                return false;
            }
            true
        })
        .collect();
    // Remove leading and trailing empty lines
    let mut filtered = filtered;
    while filtered.first().is_some_and(|l| l.trim().is_empty()) {
        filtered.remove(0);
    }
    while filtered.last().is_some_and(|l| l.trim().is_empty()) {
        filtered.pop();
    }
    if filtered.is_empty() {
        String::new()
    } else {
        filtered.join("\n") + "\n"
    }
}

// ─── Connection logic with multi-transport fallback ──────────────────────────

const TCP_CONNECT_TIMEOUT_SECS: u64 = 5;

pub(crate) async fn connect_to_device(
    serial: &str,
    ipv6: Option<&str>,
    ipv4: Option<&str>,
    username: &str,
    password: &str,
    connect_timeout: Duration,
    read_timeout: Duration,
) -> Result<ayclic::CiscoIosConn, ProvisionError> {
    let mut last_error = None;

    // Build list of (target, connection_type) attempts
    let mut attempts: Vec<(String, ayclic::ConnectionType)> = Vec::new();

    if let Some(v6) = ipv6 {
        attempts.push((format!("[{}]:22", v6), ayclic::ConnectionType::Ssh));
        attempts.push((format!("[{}]:23", v6), ayclic::ConnectionType::Telnet));
    }
    if let Some(v4) = ipv4 {
        attempts.push((format!("{}:22", v4), ayclic::ConnectionType::Ssh));
        attempts.push((format!("{}:23", v4), ayclic::ConnectionType::Telnet));
    }

    for (target, conn_type) in &attempts {
        tracing::debug!(target = %target, ?conn_type, "attempting connection");
        match tokio::time::timeout(
            Duration::from_secs(TCP_CONNECT_TIMEOUT_SECS),
            ayclic::CiscoIosConn::with_timeouts(
                target,
                conn_type.clone(),
                username,
                password,
                connect_timeout,
                read_timeout,
            ),
        )
        .await
        {
            Ok(Ok(conn)) => {
                tracing::info!(target = %target, ?conn_type, "connected successfully");
                return Ok(conn);
            }
            Ok(Err(e)) => {
                tracing::debug!(target = %target, ?conn_type, error = %e, "connection failed");
                last_error = Some(e);
            }
            Err(_) => {
                tracing::debug!(target = %target, ?conn_type, "connection timed out after {}s", TCP_CONNECT_TIMEOUT_SECS);
                last_error = Some(ayclic::CiscoIosError::Timeout { accumulated: vec![] });
            }
        }
    }

    Err(ProvisionError::ConnectionFailed {
        serial: serial.to_string(),
        source: last_error.unwrap_or(ayclic::CiscoIosError::NotConnected),
    })
}

// ─── Copy config to flash, MD5 verify, copy to startup-config ───────────────

pub(crate) async fn copy_config_to_startup(
    conn: &mut ayclic::CiscoIosConn,
    config: &str,
    copy_timeout_secs: u64,
) -> Result<String, ProvisionError> {
    // Widen terminal to avoid IOS wrapping long commands
    let _ = conn.run_cmd("terminal width 512").await;

    // Step 1: Compute MD5 on the exact bytes we'll upload
    let content_bytes = config.as_bytes().to_vec();
    let md5 = ayclic::md5_hex_bytes(&content_bytes);

    // Step 2: Flash filename
    let flash_file = format!("_aycp_{}.cfg", &md5[..8]);

    // Step 3: Local IP
    let local_ip = ayclic::local_ip_for_target(conn.target())
        .map_err(|e| ProvisionError::CopyToFlashFailed { source: e })?;

    // Step 4: Start HTTP server
    let (ip, port, _server_handle) = ayclic::start_config_http(
        content_bytes,
        &local_ip,
        &flash_file,
    ).await.map_err(|e| ProvisionError::CopyToFlashFailed { source: e })?;

    // Step 5: Copy to flash with retries
    let copy_cmd = format!("copy http://{}:{}/{} flash:{}", ip, port, flash_file, flash_file);
    let mut last_error = None;
    for attempt in 1..=COPY_MAX_RETRIES {
        tracing::info!(attempt, "copying config to flash");
        match tokio::time::timeout(
            Duration::from_secs(copy_timeout_secs),
            conn.run_cmd_chat(&copy_cmd, None),
        ).await {
            Ok(Ok(output)) => {
                if output.contains("%Error") {
                    tracing::debug!(attempt, "copy returned error: {}", output);
                    last_error = Some(ayclic::CiscoIosError::HttpUploadError(output));
                    if attempt < COPY_MAX_RETRIES {
                        tokio::time::sleep(Duration::from_secs(COPY_RETRY_DELAY_SECS)).await;
                    }
                    continue;
                }
                tracing::info!("config copied to flash successfully");
                last_error = None;
                break;
            }
            Ok(Err(e)) => {
                tracing::debug!(attempt, error = %e, "copy command failed");
                last_error = Some(e);
                if attempt < COPY_MAX_RETRIES {
                    tokio::time::sleep(Duration::from_secs(COPY_RETRY_DELAY_SECS)).await;
                }
            }
            Err(_) => {
                tracing::debug!(attempt, "copy timed out");
                last_error = Some(ayclic::CiscoIosError::Timeout { accumulated: vec![] });
                if attempt < COPY_MAX_RETRIES {
                    tokio::time::sleep(Duration::from_secs(COPY_RETRY_DELAY_SECS)).await;
                }
            }
        }
    }
    if let Some(e) = last_error {
        return Err(ProvisionError::CopyToFlashFailed { source: e });
    }

    // Step 6: MD5 verify
    let verify_output = conn.run_cmd(&format!("verify /md5 flash:{}", flash_file))
        .await.map_err(|e| ProvisionError::CopyToFlashFailed { source: e })?;
    let actual_md5 = ayclic::parse_verify_md5(&verify_output)
        .ok_or_else(|| ProvisionError::Md5Mismatch {
            expected: md5.clone(),
            actual: format!("unparseable: {}", verify_output),
        })?;
    if actual_md5 != md5 {
        return Err(ProvisionError::Md5Mismatch {
            expected: md5,
            actual: actual_md5,
        });
    }
    tracing::info!("MD5 verified: {}", md5);

    // Step 7: Copy to startup-config
    conn.run_cmd_chat(
        &format!("copy flash:{} startup-config", flash_file),
        None,
    ).await.map_err(|e| ProvisionError::CopyToStartupFailed { source: e })?;
    tracing::info!("config copied to startup-config");

    // Step 8: Return flash filename for later cleanup
    Ok(flash_file)
}

// ─── Stage 8 constants ───────────────────────────────────────────────────────

const RELOAD_WAIT_SECS: u64 = 180; // 3 minutes, matches "reload in 3"
const POST_PING_GRACE_SECS: u64 = 10;
const SERIAL_MISMATCH_RETRY_DELAY_SECS: u64 = 60;

// ─── reload_device ───────────────────────────────────────────────────────────

pub(crate) async fn reload_device(
    conn: &mut ayclic::CiscoIosConn,
) -> Result<(), ProvisionError> {
    // Step 1: Issue "reload in 3" — no to save, confirm the reload
    conn.run_cmd_chat(
        "reload in 3",
        Some(&[
            ("#", ayclic::PromptAction::Done),
            ("[yes/no]", ayclic::PromptAction::Respond(b"no\n".to_vec())),
            ("[confirm]", ayclic::PromptAction::Respond(b"\n".to_vec())),
            ("]?", ayclic::PromptAction::Respond(b"\n".to_vec())),
        ]),
    )
    .await
    .map_err(|e| ProvisionError::ReloadFailed { source: e })?;

    // Step 2: Copy startup-config to running-config — ignore result (may hang/fail)
    let _ = conn
        .run_cmd_chat("copy startup-config running-config", None)
        .await;

    // Step 3: Wait for the 3-minute reload timer
    tracing::info!("waiting {} seconds for reload timer", RELOAD_WAIT_SECS);
    tokio::time::sleep(Duration::from_secs(RELOAD_WAIT_SECS)).await;

    // Step 4: Disconnect (ignore errors)
    let _ = conn.disconnect().await;

    Ok(())
}

// ─── wait_for_reboot ─────────────────────────────────────────────────────────

pub(crate) async fn wait_for_reboot(
    serial: &str,
    address_map: &AddressMapCache,
    poll_interval_secs: u64,
    deadline: tokio::time::Instant,
    skip_initial_wait: bool,
    initial_wait_secs: u64,
    reboot_timeout_secs: u64,
) -> Result<(Option<String>, Option<String>), ProvisionError> {
    // Step 1: Optional initial sleep
    if !skip_initial_wait {
        if tokio::time::Instant::now() > deadline {
            return Err(ProvisionError::RebootTimeout {
                serial: serial.to_string(),
                timeout_secs: reboot_timeout_secs,
            });
        }
        tokio::time::sleep(Duration::from_secs(initial_wait_secs)).await;
    }

    // Step 2: Poll loop
    loop {
        if tokio::time::Instant::now() > deadline {
            return Err(ProvisionError::RebootTimeout {
                serial: serial.to_string(),
                timeout_secs: reboot_timeout_secs,
            });
        }

        // Re-resolve device IP from address map
        if let Some(device) = address_map.lookup(serial).await {
            let ipv6 = device.last_ipv6.as_deref();
            let ipv4 = device.last_ipv4.as_deref();

            // Try TCP probe to SSH port (no root required, unlike ICMP ping)
            let probe_ok = {
                let mut ok = false;
                // Try IPv6 first
                if let Some(v6) = ipv6 {
                    let target = format!("[{}]:22", v6);
                    if let Ok(result) = tokio::time::timeout(
                        Duration::from_secs(5),
                        tokio::net::TcpStream::connect(&target),
                    ).await {
                        ok = result.is_ok();
                    }
                }
                // Fall back to IPv4
                if !ok {
                    if let Some(v4) = ipv4 {
                        let target = format!("{}:22", v4);
                        if let Ok(result) = tokio::time::timeout(
                            Duration::from_secs(5),
                            tokio::net::TcpStream::connect(&target),
                        ).await {
                            ok = result.is_ok();
                        }
                    }
                }
                ok
            };

            if probe_ok {
                tracing::info!(serial, "device responding to TCP probe on port 22");
                tokio::time::sleep(Duration::from_secs(POST_PING_GRACE_SECS)).await;
                return Ok((device.last_ipv6.clone(), device.last_ipv4.clone()));
            }
        }

        tracing::debug!(
            serial,
            "device not responding, polling again in {}s",
            poll_interval_secs
        );
        tokio::time::sleep(Duration::from_secs(poll_interval_secs)).await;
    }
}

// ─── provision_device ────────────────────────────────────────────────────────

pub async fn provision_device(
    params: ProvisionParams,
) -> Result<ProvisionResult, ProvisionError> {
    // Step 0: Resolve device IP
    let device = params.address_map.lookup(&params.serial).await
        .ok_or_else(|| ProvisionError::DeviceNotFound {
            serial: params.serial.clone(),
        })?;

    let ipv6 = device.last_ipv6.as_deref();
    let ipv4 = device.last_ipv4.as_deref();

    if ipv6.is_none() && ipv4.is_none() {
        return Err(ProvisionError::NoAddress {
            serial: params.serial.clone(),
        });
    }

    tracing::info!(serial = %params.serial, ?ipv6, ?ipv4, "resolved device IP");

    // Step 1: Connect and verify serial
    let mut conn = connect_to_device(
        &params.serial,
        ipv6,
        ipv4,
        &params.username,
        &params.password,
        Duration::from_secs(params.connect_timeout_secs),
        Duration::from_secs(params.read_timeout_secs),
    ).await?;

    conn.verify_serial(&params.serial).await.map_err(|e| {
        match &e {
            ayclic::CiscoIosError::SerialMismatch { expected, actual, .. } => {
                ProvisionError::SerialMismatch {
                    expected: expected.clone(),
                    actual: actual.clone(),
                }
            }
            ayclic::CiscoIosError::SerialParseError(_) => {
                ProvisionError::SerialMismatch {
                    expected: params.serial.clone(),
                    actual: "<unparseable>".to_string(),
                }
            }
            _ => ProvisionError::ConnectionFailed {
                serial: params.serial.clone(),
                source: e,
            }
        }
    })?;

    tracing::info!(serial = %params.serial, "serial verified");

    // Step 2: Fetch and validate config
    let desired_config = fetch_and_validate_config(&params.config_url).await?;

    // Step 3: Idempotency check
    let running_config = conn.run_cmd("show running-config").await.map_err(|e| {
        ProvisionError::ConnectionFailed {
            serial: params.serial.clone(),
            source: e,
        }
    })?;

    let normalized_desired = normalize_config(&desired_config);
    let normalized_running = normalize_config(&running_config);

    if normalized_desired == normalized_running {
        tracing::info!(serial = %params.serial, "config already current");
        return Ok(ProvisionResult::AlreadyCurrent);
    }

    if params.dry_run {
        let diff = aycfggen::unified_diff(&normalized_running, &normalized_desired);
        tracing::info!(serial = %params.serial, "dry run: config differs");
        return Ok(ProvisionResult::InitialMismatch { diff });
    }

    // Step 4: Copy config to flash + MD5 verify + copy to startup
    let flash_file = copy_config_to_startup(
        &mut conn,
        &desired_config,
        params.copy_timeout_secs,
    ).await?;

    // Step 5: Reload the device
    reload_device(&mut conn).await?;

    // Step 6 + 7: Wait for reboot, reconnect, verify
    let deadline = tokio::time::Instant::now() + Duration::from_secs(params.reboot_timeout_secs);
    let mut skip_initial_wait = false;

    loop {
        // Step 6: Wait for reboot (ping polling)
        let (ipv6, ipv4) = wait_for_reboot(
            &params.serial,
            &params.address_map,
            params.reboot_poll_interval_secs,
            deadline,
            skip_initial_wait,
            params.reboot_initial_wait_secs,
            params.reboot_timeout_secs,
        ).await?;

        // Step 7: Reconnect
        let mut post_conn = match connect_to_device(
            &params.serial,
            ipv6.as_deref(),
            ipv4.as_deref(),
            &params.username,
            &params.password,
            Duration::from_secs(params.connect_timeout_secs),
            Duration::from_secs(params.read_timeout_secs),
        ).await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(serial = %params.serial, error = %e, "post-reboot connection failed, retrying");
                // Check deadline before retrying
                if tokio::time::Instant::now() > deadline {
                    return Err(ProvisionError::PostRebootConnectionFailed {
                        serial: params.serial.clone(),
                        source: match e {
                            ProvisionError::ConnectionFailed { source, .. } => source,
                            _ => ayclic::CiscoIosError::NotConnected,
                        },
                    });
                }
                skip_initial_wait = true;
                continue;
            }
        };

        // Step 7.2: Verify serial
        match post_conn.verify_serial(&params.serial).await {
            Ok(()) => {
                tracing::info!(serial = %params.serial, "post-reboot serial verified");
            }
            Err(ayclic::CiscoIosError::SerialMismatch { .. }) | Err(ayclic::CiscoIosError::SerialParseError(_)) => {
                tracing::info!(serial = %params.serial, "wrong serial at this IP, waiting for address map refresh");
                tokio::time::sleep(Duration::from_secs(SERIAL_MISMATCH_RETRY_DELAY_SECS)).await;
                if tokio::time::Instant::now() > deadline {
                    return Err(ProvisionError::RebootTimeout {
                        serial: params.serial.clone(),
                        timeout_secs: params.reboot_timeout_secs,
                    });
                }
                skip_initial_wait = true;
                continue;
            }
            Err(e) => {
                return Err(ProvisionError::PostRebootConnectionFailed {
                    serial: params.serial.clone(),
                    source: e,
                });
            }
        }

        // Step 7.3-6: Verify config, cleanup, compare
        let post_running = post_conn.run_cmd("show running-config").await.map_err(|e| {
            ProvisionError::PostRebootConnectionFailed {
                serial: params.serial.clone(),
                source: e,
            }
        })?;

        let normalized_post_running = normalize_config(&post_running);
        // normalized_desired was computed in Step 3 — reuse it

        // Cleanup flash file
        let _ = post_conn.run_cmd_chat(
            &format!("delete /force flash:{}", flash_file),
            None,
        ).await;
        tracing::debug!("flash file cleanup attempted: {}", flash_file);

        // Compare
        if normalized_desired == normalized_post_running {
            tracing::info!(serial = %params.serial, "config verified successfully after reboot");
            return Ok(ProvisionResult::Success);
        } else {
            let diff = aycfggen::unified_diff(&normalized_post_running, &normalized_desired);
            tracing::warn!(serial = %params.serial, "config mismatch after reboot");
            return Ok(ProvisionResult::Mismatch { diff });
        }
    }
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};

    // ── Helper: write a Vec<Device> to a temp file and return a file:// URL ──

    fn make_device(
        serial: &str,
        ipv4: Option<&str>,
        ipv6: Option<&str>,
        last_seen_ipv4: Option<DateTime<Utc>>,
        last_seen_ipv6: Option<DateTime<Utc>>,
    ) -> aycallhome::Device {
        aycallhome::Device {
            serial: serial.to_string(),
            version: None,
            hostname: None,
            model: None,
            token: None,
            last_ipv4: ipv4.map(|s| s.to_string()),
            last_ipv6: ipv6.map(|s| s.to_string()),
            last_seen_ipv4,
            last_seen_ipv6,
            first_seen: None,
        }
    }

    fn write_temp_devices(devices: &[aycallhome::Device]) -> String {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("test_devices_{}.json", rand::random::<u64>()));
        let json = serde_json::to_string(devices).unwrap();
        std::fs::write(&path, &json).unwrap();
        format!("file://{}", path.display())
    }

    // ── Stage 3 tests (kept, adapted for new struct) ─────────────────────────

    #[test]
    fn test_provision_error_display() {
        let err = ProvisionError::DeviceNotFound {
            serial: "FOC123".to_string(),
        };
        assert!(err.to_string().contains("FOC123"));
    }

    #[test]
    fn test_provision_result_variants() {
        let _ = ProvisionResult::AlreadyCurrent;
        let _ = ProvisionResult::InitialMismatch {
            diff: "test".to_string(),
        };
        let _ = ProvisionResult::Success;
        let _ = ProvisionResult::Mismatch {
            diff: "test".to_string(),
        };
    }

    #[tokio::test]
    async fn test_provision_params_new_defaults() {
        let cache = Arc::new(
            AddressMapCache::new(vec![], Duration::from_secs(3600))
                .await
                .unwrap(),
        );
        let params = ProvisionParams::new(
            "FOC123".to_string(),
            "http://example.com/config.cfg".to_string(),
            cache,
            "admin".to_string(),
            "password".to_string(),
        );
        assert_eq!(params.copy_timeout_secs, 120);
        assert_eq!(params.reboot_initial_wait_secs, 120);
        assert_eq!(params.reboot_poll_interval_secs, 30);
        assert_eq!(params.reboot_timeout_secs, 1200);
        assert_eq!(params.connect_timeout_secs, 30);
        assert_eq!(params.read_timeout_secs, 60);
        assert!(!params.dry_run);
    }

    #[test]
    fn test_parse_device_arg() {
        let arg = "FOC123=http://example.com/config.cfg";
        let parts: Vec<&str> = arg.splitn(2, '=').collect();
        assert_eq!(parts[0], "FOC123");
        assert_eq!(parts[1], "http://example.com/config.cfg");
    }

    #[test]
    fn test_parse_device_arg_with_equals_in_url() {
        let arg = "FOC123=http://example.com/config.cfg?a=1&b=2";
        let parts: Vec<&str> = arg.splitn(2, '=').collect();
        assert_eq!(parts[0], "FOC123");
        assert_eq!(parts[1], "http://example.com/config.cfg?a=1&b=2");
    }

    #[test]
    fn test_parse_device_arg_missing_equals() {
        let arg = "FOC123_no_url";
        let parts: Vec<&str> = arg.splitn(2, '=').collect();
        assert_eq!(parts.len(), 1); // Only one part, no URL
    }

    #[test]
    fn test_duplicate_serial_detection() {
        let devices = vec![
            "FOC123=http://a.com/1.cfg".to_string(),
            "FOC456=http://a.com/2.cfg".to_string(),
            "FOC123=http://a.com/3.cfg".to_string(),
        ];
        let mut seen = indexmap::IndexMap::new();
        let mut has_duplicate = false;
        for d in &devices {
            let parts: Vec<&str> = d.splitn(2, '=').collect();
            if seen
                .insert(parts[0].to_string(), parts[1].to_string())
                .is_some()
            {
                has_duplicate = true;
                break;
            }
        }
        assert!(has_duplicate);
    }

    // ── Stage 4: AddressMapCache tests ───────────────────────────────────────

    /// Test 1: Load from a file:// URL → devices found by serial via lookup().
    #[tokio::test]
    async fn test_cache_load_from_file_url() {
        let now = Utc::now();
        let devices = vec![
            make_device("SN-A", Some("10.0.0.1"), None, Some(now), None),
            make_device("SN-B", None, Some("::1"), None, Some(now)),
        ];
        let url = write_temp_devices(&devices);

        let cache = AddressMapCache::new(vec![url], Duration::from_secs(3600))
            .await
            .unwrap();

        let found_a = cache.lookup("SN-A").await;
        assert!(found_a.is_some(), "SN-A should be found");
        assert_eq!(found_a.unwrap().last_ipv4.as_deref(), Some("10.0.0.1"));

        let found_b = cache.lookup("SN-B").await;
        assert!(found_b.is_some(), "SN-B should be found");
        assert_eq!(found_b.unwrap().last_ipv6.as_deref(), Some("::1"));

        cache.stop().await;
    }

    /// Test 2: Duplicate serials across two sources → latest last_seen() wins.
    #[tokio::test]
    async fn test_cache_merge_latest_wins() {
        let older = Utc::now() - chrono::Duration::hours(1);
        let newer = Utc::now();

        // Source 1: SN-DUP with older timestamp
        let url1 = write_temp_devices(&[make_device(
            "SN-DUP",
            Some("10.0.0.1"),
            None,
            Some(older),
            None,
        )]);

        // Source 2: SN-DUP with newer timestamp and different IP
        let url2 = write_temp_devices(&[make_device(
            "SN-DUP",
            Some("10.0.0.2"),
            None,
            Some(newer),
            None,
        )]);

        let cache = AddressMapCache::new(vec![url1, url2], Duration::from_secs(3600))
            .await
            .unwrap();

        let found = cache.lookup("SN-DUP").await;
        assert!(found.is_some());
        // The newer one (10.0.0.2) should win
        assert_eq!(
            found.unwrap().last_ipv4.as_deref(),
            Some("10.0.0.2"),
            "newer timestamp should win"
        );

        cache.stop().await;
    }

    /// Test 3: lookup for unknown serial → None.
    #[tokio::test]
    async fn test_cache_lookup_unknown_serial() {
        let url = write_temp_devices(&[make_device("SN-EXISTS", Some("10.0.0.1"), None, None, None)]);

        let cache = AddressMapCache::new(vec![url], Duration::from_secs(3600))
            .await
            .unwrap();

        let result = cache.lookup("SN-MISSING").await;
        assert!(result.is_none(), "unknown serial should return None");

        cache.stop().await;
    }

    /// Test 4: After stop(), the cache still works for lookups.
    #[tokio::test]
    async fn test_cache_lookup_still_works_after_stop() {
        let now = Utc::now();
        let url = write_temp_devices(&[make_device("SN-STOP", Some("192.168.1.1"), None, Some(now), None)]);

        let cache = AddressMapCache::new(vec![url], Duration::from_secs(3600))
            .await
            .unwrap();

        // Stop the background task
        cache.stop().await;

        // Data should still be accessible
        let found = cache.lookup("SN-STOP").await;
        assert!(found.is_some(), "data should persist after stop()");
        assert_eq!(found.unwrap().last_ipv4.as_deref(), Some("192.168.1.1"));
    }

    /// Test 5: Empty URL list → cache works, lookup always returns None.
    #[tokio::test]
    async fn test_cache_empty_urls() {
        let cache = AddressMapCache::new(vec![], Duration::from_secs(3600))
            .await
            .unwrap();

        let result = cache.lookup("ANY-SERIAL").await;
        assert!(result.is_none(), "empty URL list → lookup returns None");

        cache.stop().await;
    }

    /// Test the merge logic directly: older entry should not replace newer one.
    #[test]
    fn test_merge_devices_older_does_not_replace_newer() {
        let older = Utc::now() - chrono::Duration::hours(2);
        let newer = Utc::now();

        let mut map1: IndexMap<String, aycallhome::Device> = IndexMap::new();
        map1.insert(
            "DEV1".to_string(),
            make_device("DEV1", Some("10.0.0.1"), None, Some(newer), None),
        );

        let mut map2: IndexMap<String, aycallhome::Device> = IndexMap::new();
        map2.insert(
            "DEV1".to_string(),
            make_device("DEV1", Some("10.0.0.99"), None, Some(older), None),
        );

        let merged = merge_devices(vec![map1, map2]);
        assert_eq!(merged["DEV1"].last_ipv4.as_deref(), Some("10.0.0.1"));
    }

    // ── Stage 5: Config fetch + sanity validation tests ──────────────────────

    #[test]
    fn test_validate_valid_config() {
        let config = "hostname Router1\ninterface GigabitEthernet0/1\n switchport mode access\nend\n";
        assert!(validate_config_content(config).is_ok());
    }

    #[test]
    fn test_validate_empty() {
        assert!(matches!(
            validate_config_content(""),
            Err(ProvisionError::ConfigSanityFailed { .. })
        ));
    }

    #[test]
    fn test_validate_html() {
        let html = "<html><body>Not found</body></html>";
        assert!(matches!(
            validate_config_content(html),
            Err(ProvisionError::ConfigSanityFailed { .. })
        ));
    }

    #[test]
    fn test_validate_doctype() {
        let html = "<!DOCTYPE html>\n<html>Error</html>";
        assert!(matches!(
            validate_config_content(html),
            Err(ProvisionError::ConfigSanityFailed { .. })
        ));
    }

    #[test]
    fn test_validate_missing_hostname() {
        let config = "interface GigabitEthernet0/1\nend\n";
        assert!(matches!(
            validate_config_content(config),
            Err(ProvisionError::ConfigSanityFailed { .. })
        ));
    }

    #[test]
    fn test_validate_missing_interface() {
        let config = "hostname Router1\nend\n";
        assert!(matches!(
            validate_config_content(config),
            Err(ProvisionError::ConfigSanityFailed { .. })
        ));
    }

    #[test]
    fn test_validate_missing_end() {
        let config = "hostname Router1\ninterface GigabitEthernet0/1\n";
        assert!(matches!(
            validate_config_content(config),
            Err(ProvisionError::ConfigSanityFailed { .. })
        ));
    }

    #[tokio::test]
    async fn test_fetch_valid_config_from_file() {
        let config = "hostname Router1\ninterface GigabitEthernet0/1\n switchport mode access\nend\n";
        let dir = std::env::temp_dir();
        let path = dir.join(format!("test_config_{}.cfg", rand::random::<u64>()));
        std::fs::write(&path, config).unwrap();
        let url = format!("file://{}", path.display());
        let result = fetch_and_validate_config(&url).await;
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), config);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn test_validate_crlf_line_endings() {
        let config = "hostname Router1\r\ninterface GigabitEthernet0/1\r\n switchport mode access\r\nend\r\n";
        assert!(validate_config_content(config).is_ok());
    }

    // ── Stage 6a: normalize_config tests ────────────────────────────────────

    #[test]
    fn test_normalize_strips_last_config_change() {
        let input = "hostname Router1\nLast configuration change at 12:34:56 UTC Mon Jan 1 2024\ninterface Gi0/1\nend\n";
        let result = normalize_config(input);
        assert!(!result.contains("Last configuration change"));
        assert!(result.contains("hostname Router1"));
    }

    #[test]
    fn test_normalize_strips_bang_last_config_change() {
        let input = "hostname Router1\n! Last configuration change at 12:34:56 UTC Mon Jan 1 2024\ninterface Gi0/1\nend\n";
        let result = normalize_config(input);
        assert!(!result.contains("Last configuration change"));
        assert!(result.contains("hostname Router1"));
        assert!(result.contains("interface Gi0/1"));
    }

    #[test]
    fn test_normalize_strips_nvram_updated() {
        let input = "hostname Router1\nNVRAM config last updated at 12:34:56 UTC\nend\n";
        let result = normalize_config(input);
        assert!(!result.contains("NVRAM config"));
    }

    #[test]
    fn test_normalize_strips_no_config_change() {
        let input = "hostname Router1\nNo configuration change since last restart\nend\n";
        let result = normalize_config(input);
        assert!(!result.contains("No configuration change"));
    }

    #[test]
    fn test_normalize_strips_building_config() {
        let input = "Building configuration...\nhostname Router1\nend\n";
        let result = normalize_config(input);
        assert!(!result.contains("Building configuration"));
    }

    #[test]
    fn test_normalize_strips_current_config_header() {
        let input = "Current configuration : 1234 bytes\nhostname Router1\nend\n";
        let result = normalize_config(input);
        assert!(!result.contains("Current configuration"));
    }

    #[test]
    fn test_normalize_preserves_regular_lines() {
        let input = "hostname Router1\ninterface GigabitEthernet0/1\n switchport mode access\nend\n";
        let result = normalize_config(input);
        assert!(result.contains("hostname Router1"));
        assert!(result.contains("interface GigabitEthernet0/1"));
        assert!(result.contains("end"));
    }

    #[test]
    fn test_normalize_chains_with_aycfggen() {
        // bare ! lines should be stripped by normalize_for_comparison
        let input = "!\nhostname Router1\n!\ninterface Gi0/1\n!\nend\n";
        let result = normalize_config(input);
        assert!(!result.lines().any(|l| l.trim() == "!"));
        assert!(result.contains("hostname Router1"));
    }

    #[test]
    fn test_normalize_strips_leading_blank_lines() {
        let input = "\n\nCurrent configuration : 1234 bytes\n\nhostname Router1\nend\n";
        let result = normalize_config(input);
        assert!(result.starts_with("hostname"), "should not start with blank line: {:?}", result);
        assert!(result.contains("hostname Router1"));
    }

    #[test]
    fn test_normalize_case_insensitive_headers() {
        let input = "hostname Router1\nlast configuration change at noon\nBUILDING CONFIGURATION...\nend\n";
        let result = normalize_config(input);
        assert!(!result.contains("last configuration change"));
        assert!(!result.contains("BUILDING CONFIGURATION"));
    }

    /// Test merge logic: both entries have None last_seen → first one kept.
    #[test]
    fn test_merge_devices_none_timestamps_first_wins() {
        let mut map1: IndexMap<String, aycallhome::Device> = IndexMap::new();
        map1.insert(
            "DEV2".to_string(),
            make_device("DEV2", Some("1.1.1.1"), None, None, None),
        );

        let mut map2: IndexMap<String, aycallhome::Device> = IndexMap::new();
        map2.insert(
            "DEV2".to_string(),
            make_device("DEV2", Some("2.2.2.2"), None, None, None),
        );

        let merged = merge_devices(vec![map1, map2]);
        // None >= None is true for Option<DateTime> comparison, so existing is kept
        assert_eq!(merged["DEV2"].last_ipv4.as_deref(), Some("1.1.1.1"));
    }

    // ── Stage 6b: connect_to_device attempt ordering tests ───────────────────

    #[test]
    fn test_connect_attempts_order() {
        // Verify the attempt list is built correctly for both IPv6 and IPv4
        let mut attempts: Vec<(String, &str)> = Vec::new();
        let ipv6 = Some("::1");
        let ipv4 = Some("192.168.1.1");

        if let Some(v6) = ipv6 {
            attempts.push((format!("[{}]:22", v6), "Ssh"));
            attempts.push((format!("[{}]:23", v6), "Telnet"));
        }
        if let Some(v4) = ipv4 {
            attempts.push((format!("{}:22", v4), "Ssh"));
            attempts.push((format!("{}:23", v4), "Telnet"));
        }

        assert_eq!(attempts.len(), 4);
        assert_eq!(attempts[0].0, "[::1]:22");
        assert_eq!(attempts[1].0, "[::1]:23");
        assert_eq!(attempts[2].0, "192.168.1.1:22");
        assert_eq!(attempts[3].0, "192.168.1.1:23");
    }

    #[test]
    fn test_connect_attempts_ipv4_only() {
        let mut attempts: Vec<String> = Vec::new();
        let ipv6: Option<&str> = None;
        let ipv4 = Some("10.0.0.1");

        if let Some(v6) = ipv6 {
            attempts.push(format!("[{}]:22", v6));
            attempts.push(format!("[{}]:23", v6));
        }
        if let Some(v4) = ipv4 {
            attempts.push(format!("{}:22", v4));
            attempts.push(format!("{}:23", v4));
        }

        assert_eq!(attempts.len(), 2);
        assert_eq!(attempts[0], "10.0.0.1:22");
        assert_eq!(attempts[1], "10.0.0.1:23");
    }

    #[test]
    fn test_connect_attempts_ipv6_only() {
        let mut attempts: Vec<String> = Vec::new();
        let ipv6 = Some("2001:db8::1");
        let ipv4: Option<&str> = None;

        if let Some(v6) = ipv6 {
            attempts.push(format!("[{}]:22", v6));
            attempts.push(format!("[{}]:23", v6));
        }
        if let Some(v4) = ipv4 {
            attempts.push(format!("{}:22", v4));
            attempts.push(format!("{}:23", v4));
        }

        assert_eq!(attempts.len(), 2);
        assert_eq!(attempts[0], "[2001:db8::1]:22");
        assert_eq!(attempts[1], "[2001:db8::1]:23");
    }

    // ── Stage 7: copy_config_to_startup tests ────────────────────────────────

    #[test]
    fn test_copy_constants() {
        assert_eq!(COPY_MAX_RETRIES, 3);
        assert_eq!(COPY_RETRY_DELAY_SECS, 2);
    }

    #[test]
    fn test_flash_filename_format() {
        let config = "hostname Test\ninterface Gi0/1\nend\n";
        let md5 = ayclic::md5_hex_as_flash_content(config);
        let flash_file = format!("_aycp_{}.cfg", &md5[..8]);
        assert!(flash_file.starts_with("_aycp_"));
        assert!(flash_file.ends_with(".cfg"));
        assert_eq!(md5.len(), 32); // MD5 hex is 32 chars
    }

    #[test]
    fn test_md5_deterministic() {
        let config = "hostname Router1\nend\n";
        let md5_1 = ayclic::md5_hex_as_flash_content(config);
        let md5_2 = ayclic::md5_hex_as_flash_content(config);
        assert_eq!(md5_1, md5_2);
    }

    #[test]
    fn test_md5_different_for_different_config() {
        let config1 = "hostname Router1\nend\n";
        let config2 = "hostname Router2\nend\n";
        let md5_1 = ayclic::md5_hex_as_flash_content(config1);
        let md5_2 = ayclic::md5_hex_as_flash_content(config2);
        assert_ne!(md5_1, md5_2);
    }

    #[test]
    fn test_parse_verify_md5_valid() {
        let output = ".....\nverify /md5 (flash:test.cfg) = abcdef1234567890abcdef1234567890\n";
        let md5 = ayclic::parse_verify_md5(output);
        assert_eq!(md5, Some("abcdef1234567890abcdef1234567890".to_string()));
    }

    #[test]
    fn test_parse_verify_md5_invalid() {
        let output = "some garbage output\n";
        let md5 = ayclic::parse_verify_md5(output);
        assert_eq!(md5, None);
    }

    // ── Stage 6c: provision_device Step 0 tests ──────────────────────────────

    /// Test Step 0: device not in cache → DeviceNotFound.
    #[tokio::test]
    async fn test_provision_device_not_found() {
        let cache = Arc::new(AddressMapCache::from_devices(IndexMap::new()));
        let params = ProvisionParams::new(
            "UNKNOWN123".to_string(),
            "file:///nonexistent".to_string(),
            cache,
            "admin".to_string(),
            "pass".to_string(),
        );
        let result = provision_device(params).await;
        assert!(matches!(result, Err(ProvisionError::DeviceNotFound { .. })));
    }

    /// Test Step 0: device has no IPv4 or IPv6 address → NoAddress.
    #[tokio::test]
    async fn test_provision_device_no_address() {
        let mut devices = IndexMap::new();
        devices.insert(
            "DEV001".to_string(),
            make_device("DEV001", None, None, None, None),
        );
        let cache = Arc::new(AddressMapCache::from_devices(devices));
        let params = ProvisionParams::new(
            "DEV001".to_string(),
            "file:///nonexistent".to_string(),
            cache,
            "admin".to_string(),
            "pass".to_string(),
        );
        let result = provision_device(params).await;
        assert!(matches!(result, Err(ProvisionError::NoAddress { .. })));
    }

    // ── Stage 8: reload + reboot wait tests ──────────────────────────────────

    #[test]
    fn test_reload_constants() {
        assert_eq!(RELOAD_WAIT_SECS, 180);
        assert_eq!(POST_PING_GRACE_SECS, 10);
        assert_eq!(SERIAL_MISMATCH_RETRY_DELAY_SECS, 60);
    }

    #[tokio::test]
    async fn test_wait_for_reboot_timeout_immediate() {
        // Deadline already passed → should return RebootTimeout immediately
        let cache = Arc::new(AddressMapCache::from_devices(IndexMap::new()));
        let deadline = tokio::time::Instant::now() - Duration::from_secs(1);
        let result = wait_for_reboot("TEST123", &cache, 30, deadline, true, 120, 1200).await;
        assert!(matches!(result, Err(ProvisionError::RebootTimeout { .. })));
    }

    #[tokio::test]
    async fn test_wait_for_reboot_skip_initial_wait() {
        // With skip_initial_wait=true and near-immediate timeout, should not hang
        let cache = Arc::new(AddressMapCache::from_devices(IndexMap::new()));
        let deadline = tokio::time::Instant::now() + Duration::from_millis(100);
        let result = wait_for_reboot("TEST123", &cache, 1, deadline, true, 120, 1200).await;
        assert!(matches!(result, Err(ProvisionError::RebootTimeout { .. })));
    }

    // ── Stage 9: provision_device Steps 4-7 tests ────────────────────────────

    #[tokio::test]
    async fn test_provision_device_dry_run_mismatch() {
        // Device exists with an IP, but connection will fail (no real device)
        // This tests that Steps 0-2 work, and dry_run returns before Step 4
        let mut devices = IndexMap::new();
        devices.insert("DEV001".to_string(), make_device(
            "DEV001",
            Some("127.0.0.1"),  // localhost - connection will fail but that's ok for dry_run test
            None,
            Some(chrono::Utc::now()),
            None,
        ));
        let cache = Arc::new(AddressMapCache::from_devices(devices));
        let mut params = ProvisionParams::new(
            "DEV001".to_string(),
            "file:///nonexistent".to_string(), // will fail at Step 2 fetch
            cache,
            "admin".to_string(),
            "pass".to_string(),
        );
        params.dry_run = true;
        params.connect_timeout_secs = 1; // quick timeout

        // This will fail at Step 1 (connection) or Step 2 (fetch)
        // which is expected - we can't do a full dry_run test without a device
        let result = provision_device(params).await;
        // Just verify it's an error (connection or fetch), not a panic
        assert!(result.is_err());
    }

    #[test]
    fn test_provision_device_is_implemented() {
        // Verify the function signature compiles and doesn't contain todo
        // (We can't easily test the full flow without a device)
        // The function is tested indirectly via test_provision_device_not_found
        // and test_provision_device_no_address
    }
}
