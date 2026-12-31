use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// Placeholder Device ID for the Fiber VFL Boron LTE board (override via `PARTICLE_DEVICE_ID`).
pub const DEFAULT_BORON_DEVICE_ID: &str = "000000000000000000000001";

/// Placeholder Device ID for the Copper Robotoner Boron LTE board (override via `PARTICLE_DEVICE_ID`).
pub const DEFAULT_COPPER_DEVICE_ID: &str = "000000000000000000000002";

/// Placeholder Particle Product ID (override via `PARTICLE_PRODUCT_ID`, use `0` for personal `/v1/devices`).
pub const DEFAULT_PRODUCT_ID: u32 = 10000;

/// Minimum allowed optical-trace pulse duration (milliseconds).
pub const MIN_PULSE_MS: u32 = 100;

/// Maximum allowed optical-trace pulse duration (milliseconds).
pub const MAX_PULSE_MS: u32 = 300_000;

/// Hardware profile distinguishing Fiber Optic VFL vs Copper Toner units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    FiberVfl,
    CopperToner,
}

impl DeviceKind {
    pub fn detect(device_id: &str, name: Option<&str>, variables: &[String]) -> Self {
        if device_id == DEFAULT_COPPER_DEVICE_ID {
            return DeviceKind::CopperToner;
        }
        if let Some(n) = name {
            let lower = n.to_ascii_lowercase();
            if lower.contains("toner") || lower.contains("copper") {
                return DeviceKind::CopperToner;
            }
        }
        if variables
            .iter()
            .any(|v| v == "analog_v" || v == "i2c_devices")
        {
            return DeviceKind::CopperToner;
        }
        DeviceKind::FiberVfl
    }

    pub fn channel_count(self) -> usize {
        match self {
            DeviceKind::FiberVfl => 3,
            DeviceKind::CopperToner => 2,
        }
    }
}

/// One of the relay channels connected to the Boron LTE (3 for Fiber VFL, 2 latching pairs for Copper Robotoner).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum RelayChannel {
    Relay1 = 1,
    Relay2 = 2,
    Relay3 = 3,
}

impl RelayChannel {
    pub const ALL: [RelayChannel; 3] = [
        RelayChannel::Relay1,
        RelayChannel::Relay2,
        RelayChannel::Relay3,
    ];

    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn as_index(self) -> usize {
        (self.as_u8() - 1) as usize
    }

    pub fn default_label(self) -> &'static str {
        self.label_for(DeviceKind::FiberVfl)
    }

    pub fn label_for(self, kind: DeviceKind) -> &'static str {
        match (kind, self) {
            (DeviceKind::FiberVfl, RelayChannel::Relay1) => "L1 — Fiber VFL Left (D0)",
            (DeviceKind::FiberVfl, RelayChannel::Relay2) => "L2 — Fiber VFL Middle (D1)",
            (DeviceKind::FiberVfl, RelayChannel::Relay3) => "L3 — Fiber VFL Right (D2)",
            (DeviceKind::CopperToner, RelayChannel::Relay1) => {
                "Open / Not Open (Red + Black · D6/D7)"
            }
            (DeviceKind::CopperToner, RelayChannel::Relay2) => {
                "Short / No Short (Red + Black · D4/D5)"
            }
            (DeviceKind::CopperToner, RelayChannel::Relay3) => "Unused (CH3)",
        }
    }
}

impl TryFrom<u8> for RelayChannel {
    type Error = CoreError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(RelayChannel::Relay1),
            2 => Ok(RelayChannel::Relay2),
            3 => Ok(RelayChannel::Relay3),
            other => Err(CoreError::InvalidChannel(other)),
        }
    }
}

/// Action to execute on a relay channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RelayAction {
    On,
    Off,
    Toggle,
    Pulse { duration_ms: u32 },
}

impl RelayAction {
    pub fn validate(self) -> Result<Self, CoreError> {
        if let RelayAction::Pulse { duration_ms } = self {
            if !(MIN_PULSE_MS..=MAX_PULSE_MS).contains(&duration_ms) {
                return Err(CoreError::InvalidDuration(duration_ms));
            }
        }
        Ok(self)
    }
}

/// Transport used to reach the Boron LTE.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportMode {
    CloudLte,
    Ble,
    Mock,
}

/// Snapshot of a single relay channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayState {
    pub channel: u8,
    pub label: String,
    pub is_on: bool,
    pub pulse_remaining_ms: Option<u32>,
    pub last_updated_epoch_ms: u64,
}

/// Metadata reported by Particle Cloud for the Boron LTE device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub device_id: String,
    pub name: Option<String>,
    pub connected: bool,
    pub cellular: bool,
    pub last_heard: Option<String>,
    pub functions: Vec<String>,
    pub variables: Vec<String>,
}

/// Battery & charging telemetry from the Boron's MAX17043 FuelGauge and PMIC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatteryInfo {
    pub charge_pct: Option<f64>,
    pub voltage: Option<f64>,
    pub state: Option<String>,
    pub power_source: Option<String>,
}

/// Sensor & bus telemetry reported by the Copper `Robotoner` unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopperTelemetry {
    pub i2c_devices: Option<String>,
    pub analog_v: Option<String>,
    pub glitch_count: Option<u64>,
    pub tone_mode: Option<String>,
    pub tone_pin: Option<String>,
}

/// Cellular LTE signal strength & quality reported by `Cellular.RSSI()`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignalInfo {
    pub strength_pct: Option<f64>,
    pub quality_pct: Option<f64>,
}

/// Full system status returned to CLI and Web clients.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SystemStatus {
    pub device_id: String,
    pub name: Option<String>,
    pub device_kind: DeviceKind,
    pub transport: TransportMode,
    pub connected: bool,
    pub relays: Vec<RelayState>,
    pub battery: Option<BatteryInfo>,
    pub signal: Option<SignalInfo>,
    pub copper: Option<CopperTelemetry>,
    pub functions: Vec<String>,
    pub variables: Vec<String>,
}
