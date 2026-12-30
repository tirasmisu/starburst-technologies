use clap::{Parser, Subcommand, ValueEnum};
use starburst_core::{
    ParticleCloudClient, ParticleCloudConfig, RelayChannel, RelayController, SystemStatus,
    DEFAULT_BORON_DEVICE_ID, DEFAULT_COPPER_DEVICE_ID, DEFAULT_PRODUCT_ID,
};

#[derive(Debug, Parser)]
#[command(
    name = "starburst-cli",
    about = "Control the 3 fiber/copper relays on the StarBurst Technologies Particle Boron LTE"
)]
struct Cli {
    /// Particle Boron LTE Device ID
    #[arg(
        long,
        env = "PARTICLE_DEVICE_ID",
        default_value = DEFAULT_BORON_DEVICE_ID,
        global = true
    )]
    device_id: String,

    /// Particle Product ID (use 0 for personal /v1/devices API)
    #[arg(
        long,
        env = "PARTICLE_PRODUCT_ID",
        default_value_t = DEFAULT_PRODUCT_ID,
        global = true
    )]
    product_id: u32,

    /// Particle Cloud access token
    #[arg(long, env = "PARTICLE_ACCESS_TOKEN", global = true)]
    token: Option<String>,

    /// Particle Cloud function name exposed by the Boron firmware
    #[arg(long, default_value = "relay", global = true)]
    function: String,

    /// Run offline against a simulated relay controller
    #[arg(long, global = true)]
    mock: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// List all devices in the Particle Product (Fiber + Copper)
    Devices,
    /// Show device connectivity, discovered functions/variables, and relay states
    Status,
    /// Turn a relay channel (1, 2, or 3) on or off
    Set {
        #[arg(value_parser = clap::value_parser!(u8).range(1..=3))]
        channel: u8,
        state: OnOff,
    },
    /// Pulse a relay channel for optical/copper line tracing
    Pulse {
        #[arg(value_parser = clap::value_parser!(u8).range(1..=3))]
        channel: u8,
        #[arg(long, default_value_t = 5000)]
        ms: u32,
    },
    /// Safety shutoff: turn all three relays off
    AllOff,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum OnOff {
    On,
    Off,
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();

    if let Commands::Devices = cli.command {
        if cli.mock {
            println!("Mock devices:");
            println!("  [online ] {DEFAULT_BORON_DEVICE_ID}  Wireless_Multi-VFL  (fn: relay)");
            println!("  [online ] {DEFAULT_COPPER_DEVICE_ID}  Robotoner           (fn: relay, pin)");
            return;
        }
        let token = cli.token.unwrap_or_else(|| {
            eprintln!("error: PARTICLE_ACCESS_TOKEN is not set (pass --token or use --mock)");
            std::process::exit(2);
        });
        let product_id = if cli.product_id == 0 {
            None
        } else {
            Some(cli.product_id)
        };
        let config = ParticleCloudConfig::new(cli.device_id, token)
            .with_product_id(product_id)
            .with_function_name(cli.function);
        let client = ParticleCloudClient::new(config).unwrap_or_else(|err| {
            eprintln!("error: {err}");
            std::process::exit(1);
        });
        match client.list_product_devices().await {
            Ok(devices) => {
                for d in devices {
                    let st = if d.connected { "online " } else { "offline" };
                    let name = d.name.as_deref().unwrap_or("<unnamed>");
                    let fns = if d.functions.is_empty() {
                        "none".to_string()
                    } else {
                        d.functions.join(", ")
                    };
                    println!("  [{st}] {}  {name:<20} (fn: {fns})", d.device_id);
                }
            }
            Err(err) => {
                eprintln!("error: {err}");
                std::process::exit(1);
            }
        }
        return;
    }

    let controller = if cli.mock {
        RelayController::new_mock(cli.device_id)
    } else {
        let token = cli.token.unwrap_or_else(|| {
            eprintln!("error: PARTICLE_ACCESS_TOKEN is not set (pass --token or use --mock)");
            std::process::exit(2);
        });
        let product_id = if cli.product_id == 0 {
            None
        } else {
            Some(cli.product_id)
        };
        let config = ParticleCloudConfig::new(cli.device_id, token)
            .with_product_id(product_id)
            .with_function_name(cli.function);
        match ParticleCloudClient::new(config) {
            Ok(client) => RelayController::new_cloud(client),
            Err(err) => {
                eprintln!("error: {err}");
                std::process::exit(1);
            }
        }
    };

    let result = match cli.command {
        Commands::Devices => unreachable!(),
        Commands::Status => controller.status().await,
        Commands::Set { channel, state } => {
            let ch = RelayChannel::try_from(channel).expect("clap validated range 1..=3");
            let on = matches!(state, OnOff::On);
            controller.set_relay(ch, on).await
        }
        Commands::Pulse { channel, ms } => {
            let ch = RelayChannel::try_from(channel).expect("clap validated range 1..=3");
            controller.pulse_relay(ch, ms).await
        }
        Commands::AllOff => controller.all_off().await,
    };

    match result {
        Ok(status) => print_status(&status),
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(1);
        }
    }
}

fn print_status(status: &SystemStatus) {
    if let Some(name) = &status.name {
        println!("Name      : {name}");
    }
    println!("Mode      : {:?}", status.device_kind);
    println!("Device ID : {}", status.device_id);
    println!("Transport : {:?}", status.transport);
    println!(
        "Connected : {}",
        if status.connected { "yes" } else { "no" }
    );
    if !status.functions.is_empty() {
        println!("Functions : {}", status.functions.join(", "));
    }
    if !status.variables.is_empty() {
        println!("Variables : {}", status.variables.join(", "));
    }
    if let Some(b) = &status.battery {
        let pct = b
            .charge_pct
            .map(|p| format!("{p:.1}%"))
            .unwrap_or_else(|| "—".to_string());
        let volts = b
            .voltage
            .map(|v| format!("{v:.2}V"))
            .unwrap_or_else(|| "—".to_string());
        let state = b.state.as_deref().unwrap_or("unknown");
        let src = b.power_source.as_deref().unwrap_or("unknown");
        println!("Battery   : {pct} ({volts}, {state}, {src})");
    }
    if let Some(s) = &status.signal {
        let st = s
            .strength_pct
            .map(|p| format!("{p:.0}%"))
            .unwrap_or_else(|| "—".to_string());
        let ql = s
            .quality_pct
            .map(|q| format!("quality {q:.0}%"))
            .unwrap_or_else(|| "quality —".to_string());
        println!("Signal    : {st} ({ql})");
    }
    if let Some(c) = &status.copper {
        if let Some(i2c) = &c.i2c_devices {
            println!("I2C Bus   : {i2c}");
        }
        if let Some(analog) = &c.analog_v {
            println!("Analog V  : {analog}");
        }
    }
    println!();
    for relay in &status.relays {
        let state = if relay.is_on { "ON " } else { "OFF" };
        let pulse = match relay.pulse_remaining_ms {
            Some(ms) => format!(" (pulse {ms}ms)"),
            None => String::new(),
        };
        println!("  [{}] CH{}  {}{}", state, relay.channel, relay.label, pulse);
    }
}
