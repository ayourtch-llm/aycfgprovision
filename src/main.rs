use std::sync::Arc;

use clap::Parser;
use indexmap::IndexMap;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(name = "aycfgprovision", about = "Push configuration to Cisco IOS devices")]
struct Cli {
    /// Device serial + config URL pair (SERIAL=CONFIG_URL), can repeat
    #[arg(long = "device", required = true)]
    devices: Vec<String>,

    /// URL(s) to aycallhome Device JSON lists, can repeat
    #[arg(long = "address-map-url", required = true)]
    address_map_urls: Vec<String>,

    /// Max simultaneous provisioning operations
    #[arg(long, default_value = "1")]
    concurrency: usize,

    /// Stop after idempotency check; report match/mismatch without pushing
    #[arg(long)]
    dry_run: bool,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();

    let cli = Cli::parse();

    // Parse --device args: split on first '='
    let mut device_pairs: IndexMap<String, String> = IndexMap::new();
    for device_arg in &cli.devices {
        let parts: Vec<&str> = device_arg.splitn(2, '=').collect();
        if parts.len() != 2 {
            eprintln!(
                "Error: invalid --device format '{}', expected SERIAL=CONFIG_URL",
                device_arg
            );
            std::process::exit(1);
        }
        let serial = parts[0].to_string();
        let config_url = parts[1].to_string();
        if device_pairs.contains_key(&serial) {
            eprintln!("Error: duplicate serial '{}'", serial);
            std::process::exit(1);
        }
        device_pairs.insert(serial, config_url);
    }

    // Read credentials from env
    let username = std::env::var("IOS_USERNAME").unwrap_or_else(|_| {
        eprintln!("Error: IOS_USERNAME environment variable must be set");
        std::process::exit(1);
    });
    let password = std::env::var("IOS_PASSWORD").unwrap_or_else(|_| {
        eprintln!("Error: IOS_PASSWORD environment variable must be set");
        std::process::exit(1);
    });

    // Create address map cache
    eprintln!("Map URLs: {:?}", &cli.address_map_urls);
    let cache = match aycfgprovision::AddressMapCache::new(
        cli.address_map_urls.clone(),
        std::time::Duration::from_secs(60),
    )
    .await
    {
        Ok(c) => Arc::new(c),
        Err(e) => {
            eprintln!("Error: failed to initialize address map: {}", e);
            std::process::exit(1);
        }
    };

    eprintln!("Address map: {:?}", &cache);

    // Spawn provisioning tasks with concurrency limit
    let semaphore = Arc::new(tokio::sync::Semaphore::new(cli.concurrency));
    let mut handles = Vec::new();

    for (serial, config_url) in device_pairs {
        let sem = semaphore.clone();
        let cache = cache.clone();
        let username = username.clone();
        let password = password.clone();
        let dry_run = cli.dry_run;

        let handle = tokio::spawn(async move {
            let _permit = sem.acquire().await.unwrap();
            let mut params = aycfgprovision::ProvisionParams::new(
                serial.clone(),
                config_url,
                cache,
                username,
                password,
            );
            params.dry_run = dry_run;

            (serial, aycfgprovision::provision_device(params).await)
        });
        handles.push(handle);
    }

    // Collect results
    let mut all_ok = true;
    for handle in handles {
        match handle.await {
            Ok((serial, result)) => match result {
                Ok(aycfgprovision::ProvisionResult::AlreadyCurrent) => {
                    tracing::info!(serial = %serial, "config already current");
                }
                Ok(aycfgprovision::ProvisionResult::InitialMismatch { diff }) => {
                    tracing::info!(serial = %serial, "dry run: config differs");
                    println!("{}", diff);
                    all_ok = false;
                }
                Ok(aycfgprovision::ProvisionResult::Success) => {
                    tracing::info!(serial = %serial, "provisioning successful");
                }
                Ok(aycfgprovision::ProvisionResult::Mismatch { diff }) => {
                    tracing::warn!(serial = %serial, "config mismatch after provisioning");
                    println!("{}", diff);
                    all_ok = false;
                }
                Err(e) => {
                    tracing::error!(serial = %serial, error = %e, "provisioning failed");
                    eprintln!("Error [{}]: {}", serial, e);
                    all_ok = false;
                }
            },
            Err(e) => {
                eprintln!("Error: task panicked: {}", e);
                all_ok = false;
            }
        }
    }

    // Stop cache background refresh
    cache.stop().await;

    // Exit code: 0 if all devices succeeded or were already current, 1 otherwise
    if all_ok {
        std::process::exit(0);
    } else {
        std::process::exit(1);
    }
}
