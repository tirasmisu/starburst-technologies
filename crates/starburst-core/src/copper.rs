use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// Standard copper temperature coefficient of resistance per °C around 20 °C (68 °F).
pub const COPPER_TEMP_COEFF_PER_C: f64 = 0.00393;

const FEET_TO_METERS: f64 = 0.3048;

/// Common AT&T / telecom twisted-pair copper wire gauges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireGauge {
    Awg26,
    Awg24,
    Awg22,
    Awg19,
}

impl WireGauge {
    /// Round-trip loop resistance (Red + Black conductors combined) in ohms per 1,000 ft at 20 °C.
    pub fn loop_ohms_per_1000ft_at_20c(self) -> f64 {
        match self {
            WireGauge::Awg26 => 81.62,
            WireGauge::Awg24 => 51.34,
            WireGauge::Awg22 => 32.28,
            WireGauge::Awg19 => 16.10,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            WireGauge::Awg26 => "26 AWG",
            WireGauge::Awg24 => "24 AWG",
            WireGauge::Awg22 => "22 AWG",
            WireGauge::Awg19 => "19 AWG",
        }
    }
}

/// Inputs for calculating copper wire length and optional fault/break distance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CopperCalculationRequest {
    /// Total round-trip loop resistance (Ω) measured with the far-end Robotoner short enabled.
    pub loop_ohms: f64,
    /// Optional resistance (Ω) measured to a fault/short along the pair.
    pub fault_ohms: Option<f64>,
    pub gauge: WireGauge,
    /// Ambient cable temperature in °F (defaults to 68 °F / 20 °C).
    pub temp_f: Option<f64>,
}

/// Calculated cable distance and fault position results.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CopperCalculationResult {
    pub gauge: WireGauge,
    pub temp_f: f64,
    pub effective_ohms_per_1000ft: f64,
    pub loop_ohms: f64,
    pub total_distance_ft: f64,
    pub total_distance_m: f64,
    pub fault_ohms: Option<f64>,
    pub fault_distance_ft: Option<f64>,
    pub fault_distance_m: Option<f64>,
    pub fault_pct: Option<f64>,
}

/// Calculate one-way wire length and optional fault location from loop resistance.
pub fn calculate_copper_line(
    req: &CopperCalculationRequest,
) -> Result<CopperCalculationResult, CoreError> {
    if !req.loop_ohms.is_finite() || req.loop_ohms <= 0.0 {
        return Err(CoreError::Protocol(
            "loop_ohms must be a positive number".to_string(),
        ));
    }

    let temp_f = req.temp_f.unwrap_or(68.0);
    if !temp_f.is_finite() {
        return Err(CoreError::Protocol(
            "temp_f must be a finite number".to_string(),
        ));
    }
    let temp_c = (temp_f - 32.0) * (5.0 / 9.0);
    let temp_factor = 1.0 + COPPER_TEMP_COEFF_PER_C * (temp_c - 20.0);
    if temp_factor <= 0.0 {
        return Err(CoreError::Protocol(
            "temperature out of valid physical range".to_string(),
        ));
    }

    let effective_ohms_per_1000ft = req.gauge.loop_ohms_per_1000ft_at_20c() * temp_factor;
    let total_distance_ft = (req.loop_ohms / effective_ohms_per_1000ft) * 1000.0;
    let total_distance_m = total_distance_ft * FEET_TO_METERS;

    let (fault_ohms, fault_distance_ft, fault_distance_m, fault_pct) = match req.fault_ohms {
        Some(fo) => {
            if !fo.is_finite() || fo < 0.0 {
                return Err(CoreError::Protocol(
                    "fault_ohms must be zero or positive".to_string(),
                ));
            }
            if fo > req.loop_ohms {
                return Err(CoreError::Protocol(
                    "fault_ohms cannot exceed loop_ohms".to_string(),
                ));
            }
            let dist_ft = (fo / effective_ohms_per_1000ft) * 1000.0;
            let dist_m = dist_ft * FEET_TO_METERS;
            let pct = ((fo / req.loop_ohms) * 100.0).clamp(0.0, 100.0);
            (Some(fo), Some(dist_ft), Some(dist_m), Some(pct))
        }
        None => (None, None, None, None),
    };

    Ok(CopperCalculationResult {
        gauge: req.gauge,
        temp_f,
        effective_ohms_per_1000ft,
        loop_ohms: req.loop_ohms,
        total_distance_ft,
        total_distance_m,
        fault_ohms,
        fault_distance_ft,
        fault_distance_m,
        fault_pct,
    })
}

/// Convert a voltage-divider ADC reading from a future second tester unit into resistance (Ω).
pub fn voltage_divider_ohms(v_supply: f64, v_measured: f64, r_ref_ohms: f64) -> Option<f64> {
    if !v_supply.is_finite()
        || !v_measured.is_finite()
        || !r_ref_ohms.is_finite()
        || v_supply <= 0.0
        || r_ref_ohms <= 0.0
        || v_measured <= 0.0
        || v_measured >= v_supply
    {
        return None;
    }
    Some(r_ref_ohms * (v_measured / (v_supply - v_measured)))
}

/// Typical mutual capacitance of standard telecom twisted-pair copper cable (nF per 1,000 ft).
pub const DEFAULT_TWISTED_PAIR_NF_PER_1000FT: f64 = 15.7;

/// Typical mutual capacitance of Cat 6 UTP Ethernet cable (nF per 1,000 ft).
pub const CAT6_NF_PER_1000FT: f64 = 15.0;

/// Inputs for estimating distance to an open wire break using capacitance (nF).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenBreakRequest {
    pub capacitance_nf: f64,
    pub nf_per_1000ft: Option<f64>,
}

/// Calculated distance to an open wire break from capacitance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenBreakResult {
    pub capacitance_nf: f64,
    pub nf_per_1000ft: f64,
    pub distance_ft: f64,
    pub distance_m: f64,
}

/// Estimate one-way distance to an open wire break from measured mutual capacitance (nF).
pub fn calculate_open_break(req: &OpenBreakRequest) -> Result<OpenBreakResult, CoreError> {
    if !req.capacitance_nf.is_finite() || req.capacitance_nf <= 0.0 {
        return Err(CoreError::Protocol(
            "capacitance_nf must be a positive number".to_string(),
        ));
    }
    let nf_per_1000ft = req
        .nf_per_1000ft
        .unwrap_or(DEFAULT_TWISTED_PAIR_NF_PER_1000FT);
    if !nf_per_1000ft.is_finite() || nf_per_1000ft <= 0.0 {
        return Err(CoreError::Protocol(
            "nf_per_1000ft must be a positive number".to_string(),
        ));
    }
    let distance_ft = (req.capacitance_nf / nf_per_1000ft) * 1000.0;
    let distance_m = distance_ft * FEET_TO_METERS;
    Ok(OpenBreakResult {
        capacitance_nf: req.capacitance_nf,
        nf_per_1000ft,
        distance_ft,
        distance_m,
    })
}
