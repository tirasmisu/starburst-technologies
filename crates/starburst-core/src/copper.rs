use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// Standard copper temperature coefficient of resistance per °C around 20 °C (68 °F).
pub const COPPER_TEMP_COEFF_PER_C: f64 = 0.00393;

const FEET_TO_METERS: f64 = 0.3048;

/// Metric unit multiplier for resistance values entered by field technicians.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OhmUnit {
    Milliohm,
    Ohm,
    Kiloohm,
    Megaohm,
}

impl OhmUnit {
    pub fn to_ohms(self, value: f64) -> f64 {
        match self {
            OhmUnit::Milliohm => value * 1e-3,
            OhmUnit::Ohm => value,
            OhmUnit::Kiloohm => value * 1e3,
            OhmUnit::Megaohm => value * 1e6,
        }
    }
}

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

/// One uniform-gauge segment inside a mixed-gauge outside-plant copper run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CableSegment {
    pub gauge: WireGauge,
    pub length_ft: f64,
}

/// Inputs for locating a fault along a multi-segment mixed-gauge copper run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MixedGaugeRequest {
    pub segments: Vec<CableSegment>,
    pub fault_ohms: f64,
    pub temp_f: Option<f64>,
}

/// Fault location mapped onto the exact segment and footage of a mixed-gauge run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MixedGaugeResult {
    pub total_length_ft: f64,
    pub total_loop_ohms: f64,
    pub fault_ohms: f64,
    pub fault_distance_ft: f64,
    pub fault_distance_m: f64,
    pub fault_pct: f64,
    pub fault_segment_index: usize,
    pub fault_segment_gauge: WireGauge,
    pub offset_in_segment_ft: f64,
}

/// Walk stacked copper segments sequentially to locate a fault resistance (Ω) precisely.
pub fn calculate_mixed_gauge(req: &MixedGaugeRequest) -> Result<MixedGaugeResult, CoreError> {
    if req.segments.is_empty() {
        return Err(CoreError::Protocol(
            "at least one cable segment is required".to_string(),
        ));
    }
    if !req.fault_ohms.is_finite() || req.fault_ohms < 0.0 {
        return Err(CoreError::Protocol(
            "fault_ohms must be zero or positive".to_string(),
        ));
    }

    let temp_f = req.temp_f.unwrap_or(68.0);
    let temp_c = (temp_f - 32.0) * (5.0 / 9.0);
    let temp_factor = 1.0 + COPPER_TEMP_COEFF_PER_C * (temp_c - 20.0);
    if !temp_factor.is_finite() || temp_factor <= 0.0 {
        return Err(CoreError::Protocol(
            "temperature out of valid physical range".to_string(),
        ));
    }

    let mut total_length_ft = 0.0;
    let mut total_loop_ohms = 0.0;
    for seg in &req.segments {
        if !seg.length_ft.is_finite() || seg.length_ft <= 0.0 {
            return Err(CoreError::Protocol(
                "segment length_ft must be positive".to_string(),
            ));
        }
        total_length_ft += seg.length_ft;
        total_loop_ohms += (seg.length_ft / 1000.0) * seg.gauge.loop_ohms_per_1000ft_at_20c() * temp_factor;
    }

    if req.fault_ohms > total_loop_ohms {
        return Err(CoreError::Protocol(
            "fault_ohms exceeds total mixed-gauge loop resistance".to_string(),
        ));
    }

    let mut remaining_ohms = req.fault_ohms;
    let mut cumulative_ft = 0.0;
    let mut fault_segment_index = req.segments.len() - 1;
    let mut fault_segment_gauge = req.segments[fault_segment_index].gauge;
    let mut offset_in_segment_ft = req.segments[fault_segment_index].length_ft;

    for (idx, seg) in req.segments.iter().enumerate() {
        let rate = seg.gauge.loop_ohms_per_1000ft_at_20c() * temp_factor;
        let seg_ohms = (seg.length_ft / 1000.0) * rate;
        if remaining_ohms <= seg_ohms || idx == req.segments.len() - 1 {
            fault_segment_index = idx;
            fault_segment_gauge = seg.gauge;
            offset_in_segment_ft = (remaining_ohms / rate * 1000.0).clamp(0.0, seg.length_ft);
            cumulative_ft += offset_in_segment_ft;
            break;
        }
        remaining_ohms -= seg_ohms;
        cumulative_ft += seg.length_ft;
    }

    let fault_pct = ((req.fault_ohms / total_loop_ohms) * 100.0).clamp(0.0, 100.0);

    Ok(MixedGaugeResult {
        total_length_ft,
        total_loop_ohms,
        fault_ohms: req.fault_ohms,
        fault_distance_ft: cumulative_ft,
        fault_distance_m: cumulative_ft * FEET_TO_METERS,
        fault_pct,
        fault_segment_index,
        fault_segment_gauge,
        offset_in_segment_ft,
    })
}

/// Inputs for the Murray Loop bridge test (cancels out high-resistance wet-splice ground faults).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MurrayLoopRequest {
    pub total_length_ft: f64,
    pub r_a_ohms: f64,
    pub r_b_ohms: f64,
}

/// Output from the Murray Loop wet-splice fault locator.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MurrayLoopResult {
    pub total_length_ft: f64,
    pub distance_to_fault_ft: f64,
    pub distance_to_fault_m: f64,
    pub fault_pct: f64,
    pub arms_swapped_hint: bool,
}

/// Compute distance to a ground fault along a pair with a far-end Robotoner short:
/// `x = (2 * L * R_b) / (R_a + R_b)`.
pub fn calculate_murray_loop(req: &MurrayLoopRequest) -> Result<MurrayLoopResult, CoreError> {
    if !req.total_length_ft.is_finite() || req.total_length_ft <= 0.0 {
        return Err(CoreError::Protocol(
            "total_length_ft must be a positive number".to_string(),
        ));
    }
    if !req.r_a_ohms.is_finite()
        || !req.r_b_ohms.is_finite()
        || req.r_a_ohms < 0.0
        || req.r_b_ohms < 0.0
        || (req.r_a_ohms + req.r_b_ohms) <= 0.0
    {
        return Err(CoreError::Protocol(
            "bridge resistances must be non-negative and sum to > 0".to_string(),
        ));
    }

    let raw_ft = (2.0 * req.total_length_ft * req.r_b_ohms) / (req.r_a_ohms + req.r_b_ohms);
    let arms_swapped_hint = req.r_b_ohms > req.r_a_ohms;
    let distance_to_fault_ft = raw_ft.clamp(0.0, req.total_length_ft);
    let fault_pct = ((distance_to_fault_ft / req.total_length_ft) * 100.0).clamp(0.0, 100.0);

    Ok(MurrayLoopResult {
        total_length_ft: req.total_length_ft,
        distance_to_fault_ft,
        distance_to_fault_m: distance_to_fault_ft * FEET_TO_METERS,
        fault_pct,
        arms_swapped_hint,
    })
}

/// Inputs for Tip/Ring (Red vs. Black) resistance unbalance check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnbalanceRequest {
    pub r_red_ohms: f64,
    pub r_black_ohms: f64,
}

/// Result of Tip/Ring resistance unbalance analysis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnbalanceResult {
    pub total_ohms: f64,
    pub delta_ohms: f64,
    pub unbalance_pct: f64,
    pub higher_lead: String,
    pub status: String,
    pub summary: String,
}

/// Evaluate Red vs. Black lead resistance balance to detect corroded splices or loose posts.
pub fn calculate_unbalance(req: &UnbalanceRequest) -> Result<UnbalanceResult, CoreError> {
    if !req.r_red_ohms.is_finite()
        || !req.r_black_ohms.is_finite()
        || req.r_red_ohms < 0.0
        || req.r_black_ohms < 0.0
        || (req.r_red_ohms + req.r_black_ohms) <= 0.0
    {
        return Err(CoreError::Protocol(
            "r_red_ohms and r_black_ohms must be non-negative and sum to > 0".to_string(),
        ));
    }

    let total_ohms = req.r_red_ohms + req.r_black_ohms;
    let delta_ohms = (req.r_red_ohms - req.r_black_ohms).abs();
    let unbalance_pct = (delta_ohms / total_ohms) * 100.0;

    let higher_lead = if delta_ohms < 0.01 {
        "balanced".to_string()
    } else if req.r_red_ohms > req.r_black_ohms {
        "red".to_string()
    } else {
        "black".to_string()
    };

    let (status, summary) = if unbalance_pct < 2.0 {
        ("pass".to_string(), "Healthy balanced copper pair".to_string())
    } else if unbalance_pct <= 5.0 {
        (
            "marginal".to_string(),
            format!("Marginal unbalance — inspect {higher_lead} lead splices"),
        )
    } else {
        (
            "fail".to_string(),
            format!("High unbalance — likely corroded splice or loose post on {higher_lead} lead"),
        )
    };

    Ok(UnbalanceResult {
        total_ohms,
        delta_ohms,
        unbalance_pct,
        higher_lead,
        status,
        summary,
    })
}

/// Inputs for AT&T working-loop current spec check & VDSL2/ADSL2+ speed estimate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LineHealthRequest {
    pub loop_ohms: f64,
    pub gauge: WireGauge,
    pub co_voltage: Option<f64>,
    pub co_feed_ohms: Option<f64>,
    pub temp_f: Option<f64>,
}

/// Output of loop current specification check and estimated DSL attenuation/profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LineHealthResult {
    pub loop_length_ft: f64,
    pub loop_length_m: f64,
    pub loop_current_ma: f64,
    pub spec_status: String,
    pub attenuation_1mhz_db: f64,
    pub attenuation_17mhz_db: f64,
    pub vdsl_status: String,
    pub estimated_dsl_profile: String,
}

/// Calculate expected loop current (mA), AT&T spec status, 1 MHz & 17 MHz attenuation, and VDSL2 tier.
pub fn calculate_line_health(req: &LineHealthRequest) -> Result<LineHealthResult, CoreError> {
    if !req.loop_ohms.is_finite() || req.loop_ohms <= 0.0 {
        return Err(CoreError::Protocol(
            "loop_ohms must be a positive number".to_string(),
        ));
    }

    let co_voltage = req.co_voltage.unwrap_or(48.0);
    let co_feed_ohms = req.co_feed_ohms.unwrap_or(400.0);
    if !co_voltage.is_finite() || co_voltage <= 0.0 || !co_feed_ohms.is_finite() || co_feed_ohms < 0.0
    {
        return Err(CoreError::Protocol(
            "co_voltage must be positive and co_feed_ohms non-negative".to_string(),
        ));
    }

    let line = calculate_copper_line(&CopperCalculationRequest {
        loop_ohms: req.loop_ohms,
        fault_ohms: None,
        gauge: req.gauge,
        temp_f: req.temp_f,
    })?;

    let loop_current_ma = (co_voltage / (req.loop_ohms + co_feed_ohms)) * 1000.0;
    let spec_status = if loop_current_ma >= 23.0 && req.loop_ohms <= 1300.0 {
        "pass".to_string()
    } else if loop_current_ma >= 20.0 && req.loop_ohms <= 1500.0 {
        "marginal".to_string()
    } else {
        "fail".to_string()
    };

    let db_per_kft = match req.gauge {
        WireGauge::Awg26 => 7.4,
        WireGauge::Awg24 => 5.9,
        WireGauge::Awg22 => 4.7,
        WireGauge::Awg19 => 3.3,
    };
    let attenuation_1mhz_db = (line.total_distance_ft / 1000.0) * db_per_kft;
    let attenuation_17mhz_db = attenuation_1mhz_db * 3.1;

    let vdsl_status = if line.total_distance_ft <= 4000.0 && req.loop_ohms <= 250.0 {
        "pass".to_string()
    } else if line.total_distance_ft <= 6000.0 {
        "marginal".to_string()
    } else {
        "fail".to_string()
    };

    let estimated_dsl_profile = if line.total_distance_ft <= 1000.0 {
        "VDSL2 17a/35b (~100–300 Mbps)".to_string()
    } else if line.total_distance_ft <= 2500.0 {
        "VDSL2 17a (~50–100 Mbps)".to_string()
    } else if line.total_distance_ft <= 4000.0 {
        "VDSL2 8b/12a (~25–50 Mbps)".to_string()
    } else if line.total_distance_ft <= 9000.0 {
        "ADSL2+ (~10–24 Mbps)".to_string()
    } else {
        "Long Loop ADSL2+ (< 10 Mbps)".to_string()
    };

    Ok(LineHealthResult {
        loop_length_ft: line.total_distance_ft,
        loop_length_m: line.total_distance_m,
        loop_current_ma,
        spec_status,
        attenuation_1mhz_db,
        attenuation_17mhz_db,
        vdsl_status,
        estimated_dsl_profile,
    })
}

/// Inputs for Insulation Resistance (IR) testing across Tip–Ground, Ring–Ground, and Tip–Ring (in Ω).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InsulationResistanceRequest {
    pub tip_to_ground_ohms: f64,
    pub ring_to_ground_ohms: f64,
    pub tip_to_ring_ohms: f64,
}

/// Result of Insulation Resistance qualification for VDSL2 and POTS copper pairs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InsulationResistanceResult {
    pub min_ohms: f64,
    pub status: String,
    pub vdsl_ready: bool,
    pub failing_paths: Vec<String>,
    pub summary: String,
}

/// Evaluate Tip–Ground, Ring–Ground, and Tip–Ring insulation resistance against AT&T VDSL2 thresholds.
/// - >= 10 MΩ on all paths: pass (VDSL2 & POTS ready)
/// - >= 1 MΩ min: marginal (POTS OK, VDSL2 risk)
/// - < 1 MΩ on any path: fail (moisture / short / ground fault)
pub fn calculate_insulation_resistance(
    req: &InsulationResistanceRequest,
) -> Result<InsulationResistanceResult, CoreError> {
    let vals = [
        ("T-G", req.tip_to_ground_ohms),
        ("R-G", req.ring_to_ground_ohms),
        ("T-R", req.tip_to_ring_ohms),
    ];
    for (name, v) in vals {
        if !v.is_finite() || v < 0.0 {
            return Err(CoreError::Protocol(format!(
                "{name} insulation resistance must be zero or positive"
            )));
        }
    }

    let min_ohms = vals
        .iter()
        .map(|(_, v)| *v)
        .fold(f64::INFINITY, f64::min);

    let failing_paths: Vec<String> = vals
        .iter()
        .filter(|(_, v)| *v < 1_000_000.0)
        .map(|(name, _)| (*name).to_string())
        .collect();

    let (status, vdsl_ready, summary) = if min_ohms >= 10_000_000.0 {
        (
            "pass".to_string(),
            true,
            "VDSL2 & POTS Spec Pass (≥10 MΩ)".to_string(),
        )
    } else if min_ohms >= 1_000_000.0 {
        (
            "marginal".to_string(),
            false,
            "Marginal — POTS OK, VDSL2 risk (1–10 MΩ wet splice)".to_string(),
        )
    } else {
        (
            "fail".to_string(),
            false,
            format!(
                "Fail — leakage/fault (<1 MΩ) on {}",
                failing_paths.join(", ")
            ),
        )
    };

    Ok(InsulationResistanceResult {
        min_ohms,
        status,
        vdsl_ready,
        failing_paths,
        summary,
    })
}
