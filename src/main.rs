use clap::Parser;
use indexmap::IndexMap;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(name = "aycfgpush", about = "Push configuration to Cisco IOS devices")]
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

    // Parse and validate --device args, detecting duplicate serials
    let mut device_map: IndexMap<String, String> = IndexMap::new();
    for device_arg in &cli.devices {
        let parts: Vec<&str> = device_arg.splitn(2, '=').collect();
        if parts.len() != 2 {
            eprintln!(
                "error: invalid --device value {:?}: expected SERIAL=CONFIG_URL",
                device_arg
            );
            std::process::exit(1);
        }
        let serial = parts[0].to_string();
        let config_url = parts[1].to_string();
        if device_map.insert(serial.clone(), config_url).is_some() {
            eprintln!(
                "error: duplicate serial {:?} in --device arguments",
                serial
            );
            std::process::exit(1);
        }
    }

    let username = std::env::var("IOS_USERNAME")
        .expect("IOS_USERNAME environment variable must be set");
    let password = std::env::var("IOS_PASSWORD")
        .expect("IOS_PASSWORD environment variable must be set");

    // Print parsed devices (stub)
    for (serial, config_url) in &device_map {
        tracing::info!(serial, config_url, "device");
    }

    tracing::info!(
        concurrency = cli.concurrency,
        dry_run = cli.dry_run,
        address_map_urls = ?cli.address_map_urls,
        "parsed CLI args"
    );
}
