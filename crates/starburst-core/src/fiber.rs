use serde::{Deserialize, Serialize};

use crate::error::CoreError;

const FEET_TO_METERS: f64 = 0.3048;

/// Inputs for converting between optical fiber length and physical cable sheath footage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FiberLengthRequest {
    pub length_ft: f64,
    /// Loose-tube fiber helix/excess factor in percent (typically 1.0%–3.0%, default 2.0%).
    pub helix_factor_pct: Option<f64>,
    /// If `false` (default), converts OTDR/optical footage -> physical sheath footage.
    /// If `true`, converts physical sheath footage -> optical fiber footage.
    pub sheath_to_optical: Option<bool>,
}

/// Converted optical fiber vs. physical sheath footage result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FiberLengthResult {
    pub optical_ft: f64,
    pub optical_m: f64,
    pub sheath_ft: f64,
    pub sheath_m: f64,
    pub excess_ft: f64,
    pub helix_factor_pct: f64,
}

/// Convert between optical fiber footage and physical cable sheath footage using a helix factor.
pub fn calculate_fiber_sheath(req: &FiberLengthRequest) -> Result<FiberLengthResult, CoreError> {
    if !req.length_ft.is_finite() || req.length_ft <= 0.0 {
        return Err(CoreError::Protocol(
            "length_ft must be a positive number".to_string(),
        ));
    }

    let helix_factor_pct = req.helix_factor_pct.unwrap_or(2.0);
    if !helix_factor_pct.is_finite() || !(0.0..=20.0).contains(&helix_factor_pct) {
        return Err(CoreError::Protocol(
            "helix_factor_pct must be between 0 and 20".to_string(),
        ));
    }

    let factor = 1.0 + (helix_factor_pct / 100.0);
    let (optical_ft, sheath_ft) = if req.sheath_to_optical.unwrap_or(false) {
        (req.length_ft * factor, req.length_ft)
    } else {
        (req.length_ft, req.length_ft / factor)
    };

    Ok(FiberLengthResult {
        optical_ft,
        optical_m: optical_ft * FEET_TO_METERS,
        sheath_ft,
        sheath_m: sheath_ft * FEET_TO_METERS,
        excess_ft: optical_ft - sheath_ft,
        helix_factor_pct,
    })
}

