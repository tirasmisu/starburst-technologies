# StarBurst Technologies: Fiber & Copper Relay Controller

Rust core library, CLI, Axum web dashboard, and Particle Boron LTE firmware for controlling fiber and copper verification relays.

## Workspace Layout

- `crates/starburst-core`: Pure Rust core library (uses `rustls-tls`, no OpenSSL dependency):
  - 3-relay channel model (`RelayChannel`, `RelayAction`, `RelayState`, `SystemStatus`).
  - Shared wire protocol (`1:on`, `1:off`, `1:toggle`, `1:pulse:5000`, `all:off`) and BLE GATT UUIDs matching the Boron firmware.
  - Async `ParticleCloudClient` for Particle Cloud over LTE.
  - `RelayController` supporting both live LTE Cloud and offline simulation/mock mode.
- `crates/starburst-cli`: Command-line utility for testing and controlling relays.
- `crates/starburst-web`: Local Axum web dashboard (`http://127.0.0.1:3000`) for desktop and mobile browser control.
- `firmware/starburst-vfl`: Particle Boron LTE firmware for the 3-channel fiber VFL relay unit.
- `firmware/starburst-robotoner`: Particle Boron LTE firmware for the copper Robotoner dual latching relay unit.

## Quick Start

### 1. Run the CLI (Simulation Mode)

```powershell
cargo run -p starburst-cli -- --mock status
cargo run -p starburst-cli -- --mock set 1 on
cargo run -p starburst-cli -- --mock pulse 2 --ms 5000
cargo run -p starburst-cli -- --mock all-off
```

### 2. Run the Web Dashboard

```powershell
cargo run -p starburst-web
```

Open `http://127.0.0.1:3000` in your browser. Without `PARTICLE_ACCESS_TOKEN`, it runs in **Simulation Mode**.

### 3. Connect to a Live Particle Boron LTE

1. Sign in to Particle CLI on this machine (or generate a token in the Particle Console):
   ```powershell
   particle login
   particle token create
   ```
2. Set your environment variables in PowerShell:
   ```powershell
   $env:PARTICLE_DEVICE_ID = "<your-device-id>"
   # Set to your Particle Product ID, or 0 for the personal /v1/devices API
   $env:PARTICLE_PRODUCT_ID = "<your-product-id>"
   $env:PARTICLE_ACCESS_TOKEN = "<your-particle-token>"
   # Optional if your Boron firmware uses a function name other than "relay":
   $env:PARTICLE_RELAY_FUNCTION = "relay"
   ```
3. Run `cargo run -p starburst-cli -- status` or `cargo run -p starburst-web`.

## Shared Wire Protocol (LTE Cloud + BLE)

| Command | Meaning |
| --- | --- |
| `1:on` / `2:on` / `3:on` | Turn relay channel on |
| `1:off` / `2:off` / `3:off` | Turn relay channel off |
| `1:toggle` / `2:toggle` / `3:toggle` | Toggle relay channel |
| `1:pulse:<ms>` | Pulse relay for `<ms>` ms (`100..=300000`) |
| `all:off` | Safety shutoff for all 3 relays |

BLE GATT UUIDs defined in `crates/starburst-core/src/protocol.rs`:
- Service: `6e400001-7b4d-4d5a-9c5f-2d3f4a5b6c70`
- Command characteristic: `6e400002-7b4d-4d5a-9c5f-2d3f4a5b6c70`
- State bitmask characteristic: `6e400003-7b4d-4d5a-9c5f-2d3f4a5b6c70`
