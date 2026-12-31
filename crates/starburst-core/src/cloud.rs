use std::time::{SystemTime, UNIX_EPOCH};

use reqwest::Client;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::RwLock;

use crate::error::CoreError;
use crate::model::{
    BatteryInfo, CopperTelemetry, DeviceInfo, DeviceKind, RelayAction, RelayChannel, RelayState,
    SignalInfo, SystemStatus, TransportMode, DEFAULT_BORON_DEVICE_ID, DEFAULT_PRODUCT_ID,
};
use crate::protocol::{
    encode_all_off, encode_both_command, encode_relay_command, parse_relay_bitmask,
};

/// Configuration for connecting to a Particle Boron LTE via Particle Cloud over LTE.
#[derive(Debug, Clone)]
pub struct ParticleCloudConfig {
    pub device_id: String,
    pub product_id: Option<u32>,
    pub access_token: String,
    pub function_name: String,
    pub base_url: String,
}

impl ParticleCloudConfig {
    pub fn new(device_id: impl Into<String>, access_token: impl Into<String>) -> Self {
        Self {
            device_id: device_id.into(),
            product_id: Some(DEFAULT_PRODUCT_ID),
            access_token: access_token.into(),
            function_name: "relay".to_string(),
            base_url: "https://api.particle.io".to_string(),
        }
    }

    pub fn with_product_id(mut self, product_id: Option<u32>) -> Self {
        self.product_id = product_id;
        self
    }

    pub fn with_function_name(mut self, name: impl Into<String>) -> Self {
        self.function_name = name.into();
        self
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }
}

/// Async REST client for the Particle Cloud API (uses `rustls-tls`, no OpenSSL dependency).
#[derive(Debug, Clone)]
pub struct ParticleCloudClient {
    config: ParticleCloudConfig,
    http: Client,
}

#[derive(Debug, Deserialize)]
struct ParticleDeviceResponse {
    id: String,
    name: Option<String>,
    #[serde(default)]
    connected: bool,
    #[serde(default)]
    cellular: bool,
    last_heard: Option<String>,
    #[serde(default)]
    functions: Vec<String>,
    #[serde(default)]
    variables: serde_json::Map<String, Value>,
}

#[derive(Debug, Deserialize)]
struct ParticleProductDevicesResponse {
    #[serde(default)]
    devices: Vec<ParticleDeviceResponse>,
}

#[derive(Debug, Deserialize)]
struct ParticleFunctionResponse {
    return_value: i64,
}

#[derive(Debug, Deserialize)]
struct ParticleVariableResponse {
    result: Value,
}

#[derive(Debug, Deserialize)]
struct TelemetryPacket {
    m: Option<i64>,
    bp: Option<f64>,
    bv: Option<f64>,
    bs: Option<String>,
    ps: Option<String>,
    rs: Option<f64>,
    rq: Option<f64>,
    gc: Option<u64>,
    i2c: Option<String>,
    av: Option<String>,
    tn: Option<String>,
    tp: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ParticleErrorResponse {
    error: Option<String>,
    error_description: Option<String>,
}

impl ParticleCloudClient {
    pub fn new(config: ParticleCloudConfig) -> Result<Self, CoreError> {
        if config.access_token.trim().is_empty() {
            return Err(CoreError::MissingCredentials);
        }
        let http = Client::builder()
            .timeout(std::time::Duration::from_secs(12))
            .build()
            .map_err(|e| CoreError::Http(e.to_string()))?;
        Ok(Self { config, http })
    }

    pub fn device_id(&self) -> &str {
        &self.config.device_id
    }

    pub fn function_name(&self) -> &str {
        &self.config.function_name
    }

    pub fn device_base_url(&self) -> String {
        match self.config.product_id {
            Some(pid) => format!(
                "{}/v1/products/{pid}/devices/{}",
                self.config.base_url, self.config.device_id
            ),
            None => format!(
                "{}/v1/devices/{}",
                self.config.base_url, self.config.device_id
            ),
        }
    }

    pub async fn get_device_info(&self) -> Result<DeviceInfo, CoreError> {
        let url = self.device_base_url();
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&self.config.access_token)
            .send()
            .await
            .map_err(|e| CoreError::Http(e.to_string()))?;

        let status = resp.status();
        if !status.is_success() {
            return Err(Self::parse_error(status.as_u16(), resp).await);
        }

        let body: ParticleDeviceResponse = resp
            .json()
            .await
            .map_err(|e| CoreError::Protocol(format!("invalid device JSON: {e}")))?;

        Ok(DeviceInfo {
            device_id: body.id,
            name: body.name,
            connected: body.connected,
            cellular: body.cellular,
            last_heard: body.last_heard,
            functions: body.functions,
            variables: body.variables.into_iter().map(|(k, _)| k).collect(),
        })
    }

    pub async fn list_product_devices(&self) -> Result<Vec<DeviceInfo>, CoreError> {
        let url = match self.config.product_id {
            Some(pid) => format!("{}/v1/products/{pid}/devices", self.config.base_url),
            None => format!("{}/v1/devices", self.config.base_url),
        };
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&self.config.access_token)
            .send()
            .await
            .map_err(|e| CoreError::Http(e.to_string()))?;

        let status = resp.status();
        if !status.is_success() {
            return Err(Self::parse_error(status.as_u16(), resp).await);
        }

        let items: Vec<ParticleDeviceResponse> = if self.config.product_id.is_some() {
            let body: ParticleProductDevicesResponse = resp
                .json()
                .await
                .map_err(|e| CoreError::Protocol(format!("invalid product devices JSON: {e}")))?;
            body.devices
        } else {
            resp.json()
                .await
                .map_err(|e| CoreError::Protocol(format!("invalid devices JSON: {e}")))?
        };

        Ok(items
            .into_iter()
            .map(|body| DeviceInfo {
                device_id: body.id,
                name: body.name,
                connected: body.connected,
                cellular: body.cellular,
                last_heard: body.last_heard,
                functions: body.functions,
                variables: body.variables.into_iter().map(|(k, _)| k).collect(),
            })
            .collect())
    }

    pub async fn call_function(&self, function_name: &str, arg: &str) -> Result<i64, CoreError> {
        let url = format!("{}/{function_name}", self.device_base_url());
        let resp = self
            .http
            .post(&url)
            .bearer_auth(&self.config.access_token)
            .form(&[("arg", arg)])
            .send()
            .await
            .map_err(|e| CoreError::Http(e.to_string()))?;

        let status = resp.status();
        if !status.is_success() {
            return Err(Self::parse_error(status.as_u16(), resp).await);
        }

        let body: ParticleFunctionResponse = resp
            .json()
            .await
            .map_err(|e| CoreError::Protocol(format!("invalid function JSON: {e}")))?;

        Ok(body.return_value)
    }

    pub async fn get_variable(&self, variable_name: &str) -> Result<Value, CoreError> {
        let url = format!("{}/{variable_name}", self.device_base_url());
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&self.config.access_token)
            .send()
            .await
            .map_err(|e| CoreError::Http(e.to_string()))?;

        let status = resp.status();
        if !status.is_success() {
            return Err(Self::parse_error(status.as_u16(), resp).await);
        }

        let body: ParticleVariableResponse = resp
            .json()
            .await
            .map_err(|e| CoreError::Protocol(format!("invalid variable JSON: {e}")))?;

        Ok(body.result)
    }

    async fn parse_error(status: u16, resp: reqwest::Response) -> CoreError {
        let text = resp.text().await.unwrap_or_default();
        let message = serde_json::from_str::<ParticleErrorResponse>(&text)
            .ok()
            .and_then(|e| e.error_description.or(e.error))
            .unwrap_or_else(|| {
                if text.is_empty() {
                    "request failed".to_string()
                } else {
                    text
                }
            });
        CoreError::ParticleApi { status, message }
    }
}

enum Backend {
    Cloud(ParticleCloudClient),
    Mock { device_id: String },
}

/// High-level controller managing the relays over either Particle Cloud LTE or offline mock mode.
pub struct RelayController {
    backend: Backend,
    relays: RwLock<[RelayState; 3]>,
    device_kind: RwLock<DeviceKind>,
    last_name: RwLock<Option<String>>,
    last_battery: RwLock<Option<BatteryInfo>>,
    last_signal: RwLock<Option<SignalInfo>>,
    last_copper: RwLock<Option<CopperTelemetry>>,
}

impl RelayController {
    pub fn new_cloud(client: ParticleCloudClient) -> Self {
        let kind = DeviceKind::detect(client.device_id(), None, &[]);
        Self {
            backend: Backend::Cloud(client),
            relays: RwLock::new(default_relay_states(kind)),
            device_kind: RwLock::new(kind),
            last_name: RwLock::new(None),
            last_battery: RwLock::new(None),
            last_signal: RwLock::new(None),
            last_copper: RwLock::new(None),
        }
    }

    pub fn new_mock(device_id: impl Into<String>) -> Self {
        let id = device_id.into();
        let device_id = if id.trim().is_empty() {
            DEFAULT_BORON_DEVICE_ID.to_string()
        } else {
            id
        };
        let kind = DeviceKind::detect(&device_id, None, &[]);
        let is_copper = kind == DeviceKind::CopperToner;
        let name = if is_copper {
            Some("Robotoner".to_string())
        } else {
            Some("Wireless_Multi-VFL".to_string())
        };
        let copper = if is_copper {
            Some(CopperTelemetry {
                i2c_devices: Some("none".to_string()),
                analog_v: Some("A0=0.01 A1=0.00 A2=0.00 A3=0.00 A4=0.00 A5=0.00".to_string()),
                glitch_count: Some(0),
                tone_mode: Some("off".to_string()),
                tone_pin: Some("diff".to_string()),
            })
        } else {
            None
        };
        Self {
            backend: Backend::Mock { device_id },
            relays: RwLock::new(default_relay_states(kind)),
            device_kind: RwLock::new(kind),
            last_name: RwLock::new(name),
            last_battery: RwLock::new(Some(BatteryInfo {
                charge_pct: Some(85.0),
                voltage: Some(4.02),
                state: Some("charging".to_string()),
                power_source: Some("usb_host".to_string()),
            })),
            last_signal: RwLock::new(Some(SignalInfo {
                strength_pct: Some(78.0),
                quality_pct: Some(84.0),
            })),
            last_copper: RwLock::new(copper),
        }
    }

    pub fn transport(&self) -> TransportMode {
        match &self.backend {
            Backend::Cloud(_) => TransportMode::CloudLte,
            Backend::Mock { .. } => TransportMode::Mock,
        }
    }

    pub async fn status(&self) -> Result<SystemStatus, CoreError> {
        match &self.backend {
            Backend::Cloud(client) => {
                let info = client.get_device_info().await?;
                let mut relays = self.relays.write().await;

                let has_var = |name: &str| info.variables.iter().any(|v| v == name);
                let mut battery = None;
                let mut signal = None;
                let mut copper = None;

                // Fast path: 1 single CoAP round-trip for firmwares exposing compact JSON `telemetry`.
                if has_var("telemetry") {
                    if let Ok(Value::String(raw)) = client.get_variable("telemetry").await {
                        if let Ok(pkt) = serde_json::from_str::<TelemetryPacket>(&raw) {
                            if let Some(mask) = pkt.m {
                                let bits = parse_relay_bitmask(mask);
                                let now = now_epoch_ms();
                                for (i, is_on) in bits.into_iter().enumerate() {
                                    relays[i].is_on = is_on;
                                    relays[i].last_updated_epoch_ms = now;
                                }
                            }
                            if pkt.bp.is_some()
                                || pkt.bv.is_some()
                                || pkt.bs.is_some()
                                || pkt.ps.is_some()
                            {
                                let b = BatteryInfo {
                                    charge_pct: pkt.bp,
                                    voltage: pkt.bv,
                                    state: pkt.bs,
                                    power_source: pkt.ps,
                                };
                                *self.last_battery.write().await = Some(b.clone());
                                battery = Some(b);
                            }
                            let rs = pkt.rs.filter(|&v| v >= 0.0);
                            let rq = pkt.rq.filter(|&v| v >= 0.0);
                            if rs.is_some() || rq.is_some() {
                                let s = SignalInfo {
                                    strength_pct: rs,
                                    quality_pct: rq,
                                };
                                *self.last_signal.write().await = Some(s.clone());
                                signal = Some(s);
                            }
                            if pkt.i2c.is_some()
                                || pkt.av.is_some()
                                || pkt.gc.is_some()
                                || pkt.tn.is_some()
                                || pkt.tp.is_some()
                            {
                                let c = CopperTelemetry {
                                    i2c_devices: pkt.i2c,
                                    analog_v: pkt.av,
                                    glitch_count: pkt.gc,
                                    tone_mode: pkt.tn,
                                    tone_pin: pkt.tp,
                                };
                                *self.last_copper.write().await = Some(c.clone());
                                copper = Some(c);
                            }
                        }
                    }
                } else {
                    // Fallback for older firmware versions without `telemetry` JSON.
                    if has_var("relay_mask") {
                        if let Ok(Value::Number(n)) = client.get_variable("relay_mask").await {
                            if let Some(mask) = n.as_i64() {
                                let bits = parse_relay_bitmask(mask);
                                let now = now_epoch_ms();
                                for (i, is_on) in bits.into_iter().enumerate() {
                                    relays[i].is_on = is_on;
                                    relays[i].last_updated_epoch_ms = now;
                                }
                            }
                        }
                    }

                    if has_var("battery_pct")
                        || has_var("battery_v")
                        || has_var("battery_state")
                        || has_var("power_source")
                    {
                        let (pct_res, v_res, state_res, src_res) = tokio::join!(
                            async {
                                if has_var("battery_pct") {
                                    client.get_variable("battery_pct").await.ok()
                                } else {
                                    None
                                }
                            },
                            async {
                                if has_var("battery_v") {
                                    client.get_variable("battery_v").await.ok()
                                } else {
                                    None
                                }
                            },
                            async {
                                if has_var("battery_state") {
                                    client.get_variable("battery_state").await.ok()
                                } else {
                                    None
                                }
                            },
                            async {
                                if has_var("power_source") {
                                    client.get_variable("power_source").await.ok()
                                } else {
                                    None
                                }
                            },
                        );
                        let b = BatteryInfo {
                            charge_pct: pct_res.and_then(|v| v.as_f64()),
                            voltage: v_res.and_then(|v| v.as_f64()),
                            state: state_res.and_then(|v| v.as_str().map(str::to_string)),
                            power_source: src_res.and_then(|v| v.as_str().map(str::to_string)),
                        };
                        *self.last_battery.write().await = Some(b.clone());
                        battery = Some(b);
                    }

                    if has_var("i2c_devices") || has_var("analog_v") {
                        let (i2c_res, analog_res) = tokio::join!(
                            async {
                                if has_var("i2c_devices") {
                                    client.get_variable("i2c_devices").await.ok()
                                } else {
                                    None
                                }
                            },
                            async {
                                if has_var("analog_v") {
                                    client.get_variable("analog_v").await.ok()
                                } else {
                                    None
                                }
                            },
                        );
                        let c = CopperTelemetry {
                            i2c_devices: i2c_res.and_then(|v| v.as_str().map(str::to_string)),
                            analog_v: analog_res.and_then(|v| v.as_str().map(str::to_string)),
                            glitch_count: None,
                            tone_mode: None,
                            tone_pin: None,
                        };
                        *self.last_copper.write().await = Some(c.clone());
                        copper = Some(c);
                    }
                }

                *self.last_name.write().await = info.name.clone();
                let device_kind =
                    DeviceKind::detect(&info.device_id, info.name.as_deref(), &info.variables);
                *self.device_kind.write().await = device_kind;
                for ch in RelayChannel::ALL {
                    relays[ch.as_index()].label = ch.label_for(device_kind).to_string();
                }

                Ok(SystemStatus {
                    device_id: info.device_id,
                    name: info.name,
                    device_kind,
                    transport: TransportMode::CloudLte,
                    connected: info.connected,
                    relays: visible_relays(&relays, device_kind),
                    battery,
                    signal,
                    copper,
                    functions: info.functions,
                    variables: info.variables,
                })
            }
            Backend::Mock { device_id } => {
                let relays = self.relays.read().await;
                let device_kind = *self.device_kind.read().await;
                let name = self.last_name.read().await.clone();
                let battery = self.last_battery.read().await.clone();
                let signal = self.last_signal.read().await.clone();
                let copper = self.last_copper.read().await.clone();
                Ok(SystemStatus {
                    device_id: device_id.clone(),
                    name,
                    device_kind,
                    transport: TransportMode::Mock,
                    connected: true,
                    relays: visible_relays(&relays, device_kind),
                    battery,
                    signal,
                    copper,
                    functions: vec!["relay".to_string()],
                    variables: vec![
                        "relay_mask".to_string(),
                        "battery_pct".to_string(),
                        "battery_v".to_string(),
                        "battery_state".to_string(),
                        "power_source".to_string(),
                    ],
                })
            }
        }
    }

    pub async fn set_relay(
        &self,
        channel: RelayChannel,
        on: bool,
    ) -> Result<SystemStatus, CoreError> {
        let kind = *self.device_kind.read().await;
        if channel.as_u8() as usize > kind.channel_count() {
            return Err(CoreError::InvalidChannel(channel.as_u8()));
        }
        let action = if on {
            RelayAction::On
        } else {
            RelayAction::Off
        };
        let cmd = encode_relay_command(channel, action)?;

        let returned_mask = match &self.backend {
            Backend::Cloud(client) => Some(client.call_function(client.function_name(), &cmd).await?),
            Backend::Mock { .. } => None,
        };

        {
            let mut relays = self.relays.write().await;
            let now = now_epoch_ms();
            if let Some(mask) = returned_mask.filter(|&m| m >= 0) {
                let bits = parse_relay_bitmask(mask);
                for (i, is_on) in bits.into_iter().enumerate() {
                    relays[i].is_on = is_on;
                    relays[i].last_updated_epoch_ms = now;
                }
                relays[channel.as_index()].pulse_remaining_ms = None;
            } else {
                let state = &mut relays[channel.as_index()];
                state.is_on = on;
                state.pulse_remaining_ms = None;
                state.last_updated_epoch_ms = now;
            }
        }

        self.snapshot().await
    }

    pub async fn pulse_relay(
        &self,
        channel: RelayChannel,
        duration_ms: u32,
    ) -> Result<SystemStatus, CoreError> {
        let kind = *self.device_kind.read().await;
        if channel.as_u8() as usize > kind.channel_count() {
            return Err(CoreError::InvalidChannel(channel.as_u8()));
        }
        let cmd = encode_relay_command(channel, RelayAction::Pulse { duration_ms })?;

        let returned_mask = match &self.backend {
            Backend::Cloud(client) => Some(client.call_function(client.function_name(), &cmd).await?),
            Backend::Mock { .. } => None,
        };

        {
            let mut relays = self.relays.write().await;
            let now = now_epoch_ms();
            if let Some(mask) = returned_mask.filter(|&m| m >= 0) {
                let bits = parse_relay_bitmask(mask);
                for (i, is_on) in bits.into_iter().enumerate() {
                    relays[i].is_on = is_on;
                    relays[i].last_updated_epoch_ms = now;
                }
                relays[channel.as_index()].pulse_remaining_ms = Some(duration_ms);
            } else {
                let state = &mut relays[channel.as_index()];
                state.is_on = true;
                state.pulse_remaining_ms = Some(duration_ms);
                state.last_updated_epoch_ms = now;
            }
        }

        self.snapshot().await
    }

    pub async fn set_both(&self, on: bool) -> Result<SystemStatus, CoreError> {
        let action = if on {
            RelayAction::On
        } else {
            RelayAction::Off
        };
        let cmd = encode_both_command(action)?;
        let returned_mask = match &self.backend {
            Backend::Cloud(client) => Some(client.call_function(client.function_name(), &cmd).await?),
            Backend::Mock { .. } => None,
        };

        {
            let mut relays = self.relays.write().await;
            let now = now_epoch_ms();
            if let Some(mask) = returned_mask.filter(|&m| m >= 0) {
                let bits = parse_relay_bitmask(mask);
                for (i, is_on) in bits.into_iter().enumerate() {
                    relays[i].is_on = is_on;
                    relays[i].last_updated_epoch_ms = now;
                }
                relays[0].pulse_remaining_ms = None;
                relays[1].pulse_remaining_ms = None;
            } else {
                for i in 0..2 {
                    relays[i].is_on = on;
                    relays[i].pulse_remaining_ms = None;
                    relays[i].last_updated_epoch_ms = now;
                }
            }
        }

        self.snapshot().await
    }

    pub async fn pulse_both(&self, duration_ms: u32) -> Result<SystemStatus, CoreError> {
        let cmd = encode_both_command(RelayAction::Pulse { duration_ms })?;
        let returned_mask = match &self.backend {
            Backend::Cloud(client) => Some(client.call_function(client.function_name(), &cmd).await?),
            Backend::Mock { .. } => None,
        };

        {
            let mut relays = self.relays.write().await;
            let now = now_epoch_ms();
            if let Some(mask) = returned_mask.filter(|&m| m >= 0) {
                let bits = parse_relay_bitmask(mask);
                for (i, is_on) in bits.into_iter().enumerate() {
                    relays[i].is_on = is_on;
                    relays[i].last_updated_epoch_ms = now;
                }
                relays[0].pulse_remaining_ms = Some(duration_ms);
                relays[1].pulse_remaining_ms = Some(duration_ms);
            } else {
                for i in 0..2 {
                    relays[i].is_on = true;
                    relays[i].pulse_remaining_ms = Some(duration_ms);
                    relays[i].last_updated_epoch_ms = now;
                }
            }
        }

        self.snapshot().await
    }

    pub async fn all_off(&self) -> Result<SystemStatus, CoreError> {
        let cmd = encode_all_off();

        match &self.backend {
            Backend::Cloud(client) => {
                client.call_function(client.function_name(), cmd).await?;
            }
            Backend::Mock { .. } => {}
        }

        {
            let mut relays = self.relays.write().await;
            let now = now_epoch_ms();
            for relay in relays.iter_mut() {
                relay.is_on = false;
                relay.pulse_remaining_ms = None;
                relay.last_updated_epoch_ms = now;
            }
        }

        self.snapshot().await
    }

    /// Invoke an arbitrary Particle Cloud function (e.g. the `"pin"` GPIO finder).
    pub async fn call_raw_function(
        &self,
        function_name: &str,
        arg: &str,
    ) -> Result<i64, CoreError> {
        match &self.backend {
            Backend::Cloud(client) => client.call_function(function_name, arg).await,
            Backend::Mock { .. } => Ok(1),
        }
    }

    async fn snapshot(&self) -> Result<SystemStatus, CoreError> {
        let relays = self.relays.read().await.clone();
        let device_kind = *self.device_kind.read().await;
        let name = self.last_name.read().await.clone();
        let battery = self.last_battery.read().await.clone();
        let signal = self.last_signal.read().await.clone();
        let copper = self.last_copper.read().await.clone();
        match &self.backend {
            Backend::Cloud(client) => Ok(SystemStatus {
                device_id: client.device_id().to_string(),
                name,
                device_kind,
                transport: TransportMode::CloudLte,
                connected: true,
                relays: visible_relays(&relays, device_kind),
                battery,
                signal,
                copper,
                functions: vec![client.function_name().to_string()],
                variables: Vec::new(),
            }),
            Backend::Mock { device_id } => Ok(SystemStatus {
                device_id: device_id.clone(),
                name,
                device_kind,
                transport: TransportMode::Mock,
                connected: true,
                relays: visible_relays(&relays, device_kind),
                battery,
                signal,
                copper,
                functions: vec!["relay".to_string()],
                variables: vec!["relay_mask".to_string()],
            }),
        }
    }
}

fn visible_relays(relays: &[RelayState; 3], kind: DeviceKind) -> Vec<RelayState> {
    relays[..kind.channel_count()].to_vec()
}

fn default_relay_states(kind: DeviceKind) -> [RelayState; 3] {
    let now = now_epoch_ms();
    [
        RelayState {
            channel: 1,
            label: RelayChannel::Relay1.label_for(kind).to_string(),
            is_on: false,
            pulse_remaining_ms: None,
            last_updated_epoch_ms: now,
        },
        RelayState {
            channel: 2,
            label: RelayChannel::Relay2.label_for(kind).to_string(),
            is_on: false,
            pulse_remaining_ms: None,
            last_updated_epoch_ms: now,
        },
        RelayState {
            channel: 3,
            label: RelayChannel::Relay3.label_for(kind).to_string(),
            is_on: false,
            pulse_remaining_ms: None,
            last_updated_epoch_ms: now,
        },
    ]
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
