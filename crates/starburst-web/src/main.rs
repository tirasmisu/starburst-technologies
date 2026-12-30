use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;
use serde_json::json;
use starburst_core::{
    CoreError, DeviceInfo, ParticleCloudClient, ParticleCloudConfig, RelayChannel, RelayController,
    DEFAULT_BORON_DEVICE_ID, DEFAULT_COPPER_DEVICE_ID, DEFAULT_PRODUCT_ID,
};
use tokio::sync::RwLock;

const INDEX_HTML: &str = include_str!("../static/index.html");

#[derive(Clone)]
struct AppState {
    default_device_id: String,
    product_id: Option<u32>,
    access_token: Option<String>,
    function_name: String,
    controllers: Arc<RwLock<HashMap<String, Arc<RelayController>>>>,
}

impl AppState {
    async fn controller_for(&self, device_id: &str) -> Result<Arc<RelayController>, ApiError> {
        let id = device_id.trim();
        if let Some(existing) = self.controllers.read().await.get(id).cloned() {
            return Ok(existing);
        }

        let ctrl = match &self.access_token {
            Some(token) => {
                let config = ParticleCloudConfig::new(id, token)
                    .with_product_id(self.product_id)
                    .with_function_name(&self.function_name);
                let client = ParticleCloudClient::new(config)?;
                Arc::new(RelayController::new_cloud(client))
            }
            None => Arc::new(RelayController::new_mock(id)),
        };

        self.controllers
            .write()
            .await
            .insert(id.to_string(), ctrl.clone());
        Ok(ctrl)
    }

    fn cloud_client_for_listing(&self) -> Result<Option<ParticleCloudClient>, ApiError> {
        match &self.access_token {
            Some(token) => {
                let config = ParticleCloudConfig::new(&self.default_device_id, token)
                    .with_product_id(self.product_id)
                    .with_function_name(&self.function_name);
                Ok(Some(ParticleCloudClient::new(config)?))
            }
            None => Ok(None),
        }
    }
}

#[derive(Debug, Deserialize)]
struct SetRelayRequest {
    on: bool,
}

#[derive(Debug, Deserialize)]
struct PulseRelayRequest {
    duration_ms: u32,
}

#[derive(Debug, Deserialize)]
struct PinTestRequest {
    pin: String,
    action: String,
    duration_ms: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct RawCommandRequest {
    cmd: String,
}

struct ApiError(CoreError);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match self.0 {
            CoreError::InvalidChannel(_) | CoreError::InvalidDuration(_) => {
                StatusCode::BAD_REQUEST
            }
            CoreError::MissingCredentials => StatusCode::UNAUTHORIZED,
            CoreError::ParticleApi { status, .. } => {
                StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY)
            }
            CoreError::Http(_) | CoreError::Protocol(_) => StatusCode::BAD_GATEWAY,
        };
        (status, Json(json!({ "error": self.0.to_string() }))).into_response()
    }
}

impl From<CoreError> for ApiError {
    fn from(value: CoreError) -> Self {
        Self(value)
    }
}

#[tokio::main]
async fn main() {
    let default_device_id = std::env::var("PARTICLE_DEVICE_ID")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_BORON_DEVICE_ID.to_string());

    let function_name = std::env::var("PARTICLE_RELAY_FUNCTION")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "relay".to_string());

    let product_id = match std::env::var("PARTICLE_PRODUCT_ID") {
        Ok(raw) if !raw.trim().is_empty() => match raw.trim().parse::<u32>() {
            Ok(0) => None,
            Ok(id) => Some(id),
            Err(_) => Some(DEFAULT_PRODUCT_ID),
        },
        _ => Some(DEFAULT_PRODUCT_ID),
    };

    let access_token = std::env::var("PARTICLE_ACCESS_TOKEN")
        .ok()
        .filter(|s| !s.trim().is_empty());

    match (&access_token, product_id) {
        (Some(_), Some(pid)) => println!(
            "Mode: LIVE Particle Cloud LTE (product {pid}, default device {default_device_id}, fn '{function_name}')"
        ),
        (Some(_), None) => println!(
            "Mode: LIVE Particle Cloud LTE (personal device {default_device_id}, fn '{function_name}')"
        ),
        (None, _) => println!(
            "Mode: SIMULATION / MOCK (set PARTICLE_ACCESS_TOKEN for live Boron LTE control)"
        ),
    }

    let state = AppState {
        default_device_id,
        product_id,
        access_token,
        function_name,
        controllers: Arc::new(RwLock::new(HashMap::new())),
    };

    let app = Router::new()
        .route("/", get(index))
        .route("/api/devices", get(list_devices))
        .route("/api/devices/{device_id}/status", get(get_device_status))
        .route(
            "/api/devices/{device_id}/relays/{channel}/set",
            post(set_device_relay),
        )
        .route(
            "/api/devices/{device_id}/relays/{channel}/pulse",
            post(pulse_device_relay),
        )
        .route(
            "/api/devices/{device_id}/relays/all-off",
            post(all_off_device),
        )
        .route(
            "/api/devices/{device_id}/relays/both/set",
            post(set_both_device),
        )
        .route(
            "/api/devices/{device_id}/relays/both/pulse",
            post(pulse_both_device),
        )
        .route("/api/devices/{device_id}/pin-test", post(device_pin_test))
        .route("/api/devices/{device_id}/command", post(device_raw_command))
        .route("/api/devices/{device_id}/ping", post(device_ping))
        .route("/api/copper/calculate", post(copper_calculate))
        .route("/api/copper/open-break", post(copper_open_break))
        .route("/api/copper/mixed-gauge", post(copper_mixed_gauge))
        .route("/api/copper/murray-loop", post(copper_murray_loop))
        .route("/api/copper/unbalance", post(copper_unbalance))
        .route("/api/copper/line-health", post(copper_line_health))
        .route("/api/copper/insulation", post(copper_insulation))
        .route("/api/fiber/sheath-convert", post(fiber_sheath_convert))
        // Backwards-compatible single-device routes
        .route("/api/status", get(get_status))
        .route("/api/relays/{channel}/set", post(set_relay))
        .route("/api/relays/{channel}/pulse", post(pulse_relay))
        .route("/api/relays/all-off", post(all_off))
        .with_state(state);

    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3000);
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    println!("StarBurst Technologies Multi-VFL Dashboard listening at http://{addr}");

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("failed to bind TCP listener");
    axum::serve(listener, app).await.expect("server error");
}

async fn index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn list_devices(State(state): State<AppState>) -> Result<Json<Vec<DeviceInfo>>, ApiError> {
    if let Some(client) = state.cloud_client_for_listing()? {
        return Ok(Json(client.list_product_devices().await?));
    }

    Ok(Json(vec![
        DeviceInfo {
            device_id: DEFAULT_BORON_DEVICE_ID.to_string(),
            name: Some("Wireless_Multi-VFL".to_string()),
            connected: true,
            cellular: true,
            last_heard: None,
            functions: vec!["relay".to_string()],
            variables: vec!["relay_mask".to_string(), "battery_pct".to_string()],
        },
        DeviceInfo {
            device_id: DEFAULT_COPPER_DEVICE_ID.to_string(),
            name: Some("Robotoner".to_string()),
            connected: true,
            cellular: true,
            last_heard: None,
            functions: vec!["relay".to_string(), "pin".to_string()],
            variables: vec![
                "relay_mask".to_string(),
                "i2c_devices".to_string(),
                "analog_v".to_string(),
            ],
        },
    ]))
}

async fn get_device_status(
    State(state): State<AppState>,
    Path(device_id): Path<String>,
) -> Result<Json<starburst_core::SystemStatus>, ApiError> {
    let ctrl = state.controller_for(&device_id).await?;
    Ok(Json(ctrl.status().await?))
}

async fn set_device_relay(
    State(state): State<AppState>,
    Path((device_id, channel)): Path<(String, u8)>,
    Json(body): Json<SetRelayRequest>,
) -> Result<Json<starburst_core::SystemStatus>, ApiError> {
    let ch = RelayChannel::try_from(channel)?;
    let ctrl = state.controller_for(&device_id).await?;
    Ok(Json(ctrl.set_relay(ch, body.on).await?))
}

async fn pulse_device_relay(
    State(state): State<AppState>,
    Path((device_id, channel)): Path<(String, u8)>,
    Json(body): Json<PulseRelayRequest>,
) -> Result<Json<starburst_core::SystemStatus>, ApiError> {
    let ch = RelayChannel::try_from(channel)?;
    let ctrl = state.controller_for(&device_id).await?;
    Ok(Json(ctrl.pulse_relay(ch, body.duration_ms).await?))
}

async fn all_off_device(
    State(state): State<AppState>,
    Path(device_id): Path<String>,
) -> Result<Json<starburst_core::SystemStatus>, ApiError> {
    let ctrl = state.controller_for(&device_id).await?;
    Ok(Json(ctrl.all_off().await?))
}

async fn set_both_device(
    State(state): State<AppState>,
    Path(device_id): Path<String>,
    Json(body): Json<SetRelayRequest>,
) -> Result<Json<starburst_core::SystemStatus>, ApiError> {
    let ctrl = state.controller_for(&device_id).await?;
    Ok(Json(ctrl.set_both(body.on).await?))
}

async fn pulse_both_device(
    State(state): State<AppState>,
    Path(device_id): Path<String>,
    Json(body): Json<PulseRelayRequest>,
) -> Result<Json<starburst_core::SystemStatus>, ApiError> {
    let ctrl = state.controller_for(&device_id).await?;
    Ok(Json(ctrl.pulse_both(body.duration_ms).await?))
}

async fn device_pin_test(
    State(state): State<AppState>,
    Path(device_id): Path<String>,
    Json(body): Json<PinTestRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let pin = body.pin.trim().to_ascii_lowercase();
    let action = body.action.trim().to_ascii_lowercase();
    let arg = if pin == "all" && action == "off" {
        "all:off".to_string()
    } else {
        match action.as_str() {
            "on" | "off" => format!("{pin}:{action}"),
            "pulse" => {
                let duration_ms = body.duration_ms.unwrap_or(1500);
                if !(100..=10_000).contains(&duration_ms) {
                    return Err(ApiError(CoreError::InvalidDuration(duration_ms)));
                }
                format!("{pin}:pulse:{duration_ms}")
            }
            _ => {
                return Err(ApiError(CoreError::Protocol(format!(
                    "invalid pin action '{action}'; expected on, off, or pulse"
                ))));
            }
        }
    };

    let ctrl = state.controller_for(&device_id).await?;
    let return_value = ctrl.call_raw_function("pin", &arg).await?;
    Ok(Json(json!({
        "ok": return_value >= 0,
        "pin": pin,
        "action": action,
        "return_value": return_value,
    })))
}

async fn get_status(
    State(state): State<AppState>,
) -> Result<Json<starburst_core::SystemStatus>, ApiError> {
    let ctrl = state.controller_for(&state.default_device_id).await?;
    Ok(Json(ctrl.status().await?))
}

async fn set_relay(
    State(state): State<AppState>,
    Path(channel): Path<u8>,
    Json(body): Json<SetRelayRequest>,
) -> Result<Json<starburst_core::SystemStatus>, ApiError> {
    let ch = RelayChannel::try_from(channel)?;
    let ctrl = state.controller_for(&state.default_device_id).await?;
    Ok(Json(ctrl.set_relay(ch, body.on).await?))
}

async fn pulse_relay(
    State(state): State<AppState>,
    Path(channel): Path<u8>,
    Json(body): Json<PulseRelayRequest>,
) -> Result<Json<starburst_core::SystemStatus>, ApiError> {
    let ch = RelayChannel::try_from(channel)?;
    let ctrl = state.controller_for(&state.default_device_id).await?;
    Ok(Json(ctrl.pulse_relay(ch, body.duration_ms).await?))
}

async fn all_off(
    State(state): State<AppState>,
) -> Result<Json<starburst_core::SystemStatus>, ApiError> {
    let ctrl = state.controller_for(&state.default_device_id).await?;
    Ok(Json(ctrl.all_off().await?))
}

async fn copper_calculate(
    Json(body): Json<starburst_core::CopperCalculationRequest>,
) -> Result<Json<starburst_core::CopperCalculationResult>, ApiError> {
    Ok(Json(starburst_core::calculate_copper_line(&body)?))
}

async fn copper_open_break(
    Json(body): Json<starburst_core::OpenBreakRequest>,
) -> Result<Json<starburst_core::OpenBreakResult>, ApiError> {
    Ok(Json(starburst_core::calculate_open_break(&body)?))
}

async fn copper_mixed_gauge(
    Json(body): Json<starburst_core::MixedGaugeRequest>,
) -> Result<Json<starburst_core::MixedGaugeResult>, ApiError> {
    Ok(Json(starburst_core::calculate_mixed_gauge(&body)?))
}

async fn copper_murray_loop(
    Json(body): Json<starburst_core::MurrayLoopRequest>,
) -> Result<Json<starburst_core::MurrayLoopResult>, ApiError> {
    Ok(Json(starburst_core::calculate_murray_loop(&body)?))
}

async fn copper_unbalance(
    Json(body): Json<starburst_core::UnbalanceRequest>,
) -> Result<Json<starburst_core::UnbalanceResult>, ApiError> {
    Ok(Json(starburst_core::calculate_unbalance(&body)?))
}

async fn copper_line_health(
    Json(body): Json<starburst_core::LineHealthRequest>,
) -> Result<Json<starburst_core::LineHealthResult>, ApiError> {
    Ok(Json(starburst_core::calculate_line_health(&body)?))
}

async fn copper_insulation(
    Json(body): Json<starburst_core::InsulationResistanceRequest>,
) -> Result<Json<starburst_core::InsulationResistanceResult>, ApiError> {
    Ok(Json(starburst_core::calculate_insulation_resistance(&body)?))
}

async fn fiber_sheath_convert(
    Json(body): Json<starburst_core::FiberLengthRequest>,
) -> Result<Json<starburst_core::FiberLengthResult>, ApiError> {
    Ok(Json(starburst_core::calculate_fiber_sheath(&body)?))
}

async fn device_raw_command(
    State(state): State<AppState>,
    Path(device_id): Path<String>,
    Json(body): Json<RawCommandRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let ctrl = state.controller_for(&device_id).await?;
    let cmd = body.cmd.trim().to_ascii_lowercase();
    let return_value = ctrl.call_raw_function("relay", &cmd).await?;
    Ok(Json(json!({ "ok": return_value >= 0, "cmd": cmd, "return_value": return_value })))
}

async fn device_ping(
    State(state): State<AppState>,
    Path(device_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let ctrl = state.controller_for(&device_id).await?;
    let return_value = ctrl.call_raw_function("ping", "beep").await?;
    Ok(Json(json!({ "ok": return_value >= 0, "return_value": return_value })))
}
