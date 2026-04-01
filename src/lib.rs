use std::sync::Arc;

#[derive(Debug)]
pub struct AddressMapCache;

impl AddressMapCache {
    pub async fn new(_urls: Vec<String>, _base_interval: std::time::Duration) -> Result<Self, ProvisionError> {
        todo!()
    }
    pub async fn lookup(&self, _serial: &str) -> Option<aycallhome::Device> {
        todo!()
    }
    pub async fn stop(&self) {
        todo!()
    }
}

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

#[derive(Debug)]
pub enum ProvisionResult {
    AlreadyCurrent,
    InitialMismatch { diff: String },
    Success,
    Mismatch { diff: String },
}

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

pub async fn provision_device(
    params: ProvisionParams,
) -> Result<ProvisionResult, ProvisionError> {
    todo!("Not yet implemented")
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn test_provision_params_new_defaults() {
        let cache = Arc::new(AddressMapCache);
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
}
