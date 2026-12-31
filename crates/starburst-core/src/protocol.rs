use crate::error::CoreError;
use crate::model::{RelayAction, RelayChannel};

/// Custom BLE GATT Service UUID shared between Boron LTE firmware and Swift CoreBluetooth.
pub const BLE_SERVICE_UUID: &str = "6e400001-7b4d-4d5a-9c5f-2d3f4a5b6c70";

/// BLE GATT Characteristic UUID for writing relay commands (e.g. `"1:on"`, `"1:pulse:5000"`).
pub const BLE_COMMAND_CHAR_UUID: &str = "6e400002-7b4d-4d5a-9c5f-2d3f4a5b6c70";

/// BLE GATT Characteristic UUID for reading/subscribing to relay state bitmask updates.
pub const BLE_STATE_CHAR_UUID: &str = "6e400003-7b4d-4d5a-9c5f-2d3f4a5b6c70";

/// BLE GATT Read-Only Characteristic UUID returning JSON device info & single-account owner lock:
/// `{"id":"...","kind":"fiber_vfl|copper_toner","fw":"...","owner":"..."}`.
pub const BLE_DEVICE_INFO_CHAR_UUID: &str = "6e400004-7b4d-4d5a-9c5f-2d3f4a5b6c70";

/// Encode a single relay command into the compact UTF-8 wire format used by both
/// Particle Cloud `Particle.function("relay", ...)` and BLE GATT writes.
pub fn encode_relay_command(
    channel: RelayChannel,
    action: RelayAction,
) -> Result<String, CoreError> {
    let action = action.validate()?;
    let ch = channel.as_u8();
    let encoded = match action {
        RelayAction::On => format!("{ch}:on"),
        RelayAction::Off => format!("{ch}:off"),
        RelayAction::Toggle => format!("{ch}:toggle"),
        RelayAction::Pulse { duration_ms } => format!("{ch}:pulse:{duration_ms}"),
    };
    Ok(encoded)
}

/// Encode a command targeting both Copper leads (Red CH1 + Black CH2) simultaneously.
pub fn encode_both_command(action: RelayAction) -> Result<String, CoreError> {
    let action = action.validate()?;
    let encoded = match action {
        RelayAction::On => "both:on".to_string(),
        RelayAction::Off => "both:off".to_string(),
        RelayAction::Toggle => "both:toggle".to_string(),
        RelayAction::Pulse { duration_ms } => format!("both:pulse:{duration_ms}"),
    };
    Ok(encoded)
}

/// Encode the safety command that turns all three relays off simultaneously.
pub fn encode_all_off() -> &'static str {
    "all:off"
}

/// Decode a 3-bit relay state bitmask returned by firmware (bit 0 = Relay 1, bit 1 = Relay 2, bit 2 = Relay 3).
pub fn parse_relay_bitmask(mask: i64) -> [bool; 3] {
    [(mask & 0b001) != 0, (mask & 0b010) != 0, (mask & 0b100) != 0]
}
