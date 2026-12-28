use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum::Router;
use starburst_core::{
    CoreError, ParticleCloudClient, ParticleCloudConfig, RelayChannel, RelayController,
    DEFAULT_BORON_DEVICE_ID, DEFAULT_PRODUCT_ID,
};
use serde::Deserialize;
use serde_json::json;

const INDEX_HTML: &str = include_str!("../static/index.html");

#[derive(Clone)]
struct AppState {
    controller: Arc<RelayController>,
}

#[derive(Debug, Deserialize)]
struct SetRelayRequest {
    on: bool,
}

#[derive(Debug, Deserialize)]
struct PulseRelayRequest {
    duration_ms: u32,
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
    let device_id = std::env::var("PARTICLE_DEVICE_ID")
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

    let controller = match std::env::var("PARTICLE_ACCESS_TOKEN") {
        Ok(token) if !token.trim().is_empty() => {
            match product_id {
                Some(pid) => println!(
                    "Mode: LIVE Particle Cloud LTE (product {pid}, device {device_id}, fn '{function_name}')"
                ),
                None => println!(
                    "Mode: LIVE Particle Cloud LTE (personal device {device_id}, fn '{function_name}')"
                ),
            }
            let config = ParticleCloudConfig::new(&device_id, token)
                .with_product_id(product_id)
                .with_function_name(function_name);
            let client =
                ParticleCloudClient::new(config).expect("failed to initialize Particle client");
            RelayController::new_cloud(client)
        }
        _ => {
            println!(
                "Mode: SIMULATION / MOCK (set PARTICLE_ACCESS_TOKEN for live Boron LTE control)"
            );
            RelayController::new_mock(&device_id)
        }
    };

    let state = AppState {
        controller: Arc::new(controller),
    };

    let app = Router::new()
        .route("/", get(index))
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
    println!("StarBurst Technologies Relay Dashboard listening at http://{addr}");

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("failed to bind TCP listener");
    axum::serve(listener, app).await.expect("server error");
}

async fn index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn get_status(State(state): State<AppState>) -> Result<Json<starburst_core::SystemStatus>, ApiError> {
    Ok(Json(state.controller.status().await?))
}

async fn set_relay(
    State(state): State<AppState>,
    Path(channel): Path<u8>,
    Json(body): Json<SetRelayRequest>,
) -> Result<Json<starburst_core::SystemStatus>, ApiError> {
    let ch = RelayChannel::try_from(channel)?;
    Ok(Json(state.controller.set_relay(ch, body.on).await?))
}

async fn pulse_relay(
    State(state): State<AppState>,
    Path(channel): Path<u8>,
    Json(body): Json<PulseRelayRequest>,
) -> Result<Json<starburst_core::SystemStatus>, ApiError> {
    let ch = RelayChannel::try_from(channel)?;
    Ok(Json(
        state.controller.pulse_relay(ch, body.duration_ms).await?,
    ))
}

async fn all_off(State(state): State<AppState>) -> Result<Json<starburst_core::SystemStatus>, ApiError> {
    Ok(Json(state.controller.all_off().await?))
}
