//! StarBurst Technologies Core Library
//!
//! iOS / SwiftUI Integration Notes (see `IOS_HANDOFF.md` for full spec):
//! - Bridge via UniFFI targeting `aarch64-apple-ios` (`rustls-tls` avoids OpenSSL).
//! - Hands-Free Control: expose `RelayController` actions via Swift `AppIntents` (Siri voice commands).
//! - BLE Proximity & Speaker: onboard Boron RGB LED is enclosed inside the box; use BLE RSSI
//!   proximity + `Particle.function("ping", "beep")` once the external piezo speaker is wired.
//! - Ticket History: keep strictly on-device (`SwiftData` / `UserDefaults`), never on a server.
//! - No auto-shutoff: intentionally omitted per hardware owner preference for now.

pub mod cloud;
pub mod copper;
pub mod error;
pub mod fiber;
pub mod model;
pub mod protocol;

pub use cloud::{ParticleCloudClient, ParticleCloudConfig, RelayController};
pub use copper::{
    calculate_copper_line, calculate_insulation_resistance, calculate_line_health,
    calculate_mixed_gauge, calculate_murray_loop, calculate_open_break, calculate_unbalance,
    voltage_divider_ohms, CableSegment, CopperCalculationRequest, CopperCalculationResult,
    InsulationResistanceRequest, InsulationResistanceResult, LineHealthRequest, LineHealthResult,
    MixedGaugeRequest, MixedGaugeResult, MurrayLoopRequest, MurrayLoopResult, OhmUnit,
    OpenBreakRequest, OpenBreakResult, UnbalanceRequest, UnbalanceResult, WireGauge,
    CAT6_NF_PER_1000FT, COPPER_TEMP_COEFF_PER_C, DEFAULT_TWISTED_PAIR_NF_PER_1000FT,
};
pub use fiber::{calculate_fiber_sheath, FiberLengthRequest, FiberLengthResult};
pub use error::CoreError;
pub use model::{
    BatteryInfo, CopperTelemetry, DeviceInfo, DeviceKind, RelayAction, RelayChannel, RelayState,
    SignalInfo, SystemStatus, TransportMode, DEFAULT_BORON_DEVICE_ID, DEFAULT_COPPER_DEVICE_ID,
    DEFAULT_PRODUCT_ID, MAX_PULSE_MS, MIN_PULSE_MS,
};
pub use protocol::{
    encode_all_off, encode_both_command, encode_relay_command, parse_relay_bitmask,
    BLE_COMMAND_CHAR_UUID, BLE_SERVICE_UUID, BLE_STATE_CHAR_UUID,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_channel_conversion() {
        assert_eq!(RelayChannel::try_from(1).unwrap(), RelayChannel::Relay1);
        assert_eq!(RelayChannel::try_from(2).unwrap(), RelayChannel::Relay2);
        assert_eq!(RelayChannel::try_from(3).unwrap(), RelayChannel::Relay3);
        assert!(matches!(
            RelayChannel::try_from(0),
            Err(CoreError::InvalidChannel(0))
        ));
        assert!(matches!(
            RelayChannel::try_from(4),
            Err(CoreError::InvalidChannel(4))
        ));
    }

    #[test]
    fn protocol_encoding_and_validation() {
        assert_eq!(
            encode_relay_command(RelayChannel::Relay1, RelayAction::On).unwrap(),
            "1:on"
        );
        assert_eq!(
            encode_relay_command(RelayChannel::Relay2, RelayAction::Off).unwrap(),
            "2:off"
        );
        assert_eq!(
            encode_relay_command(RelayChannel::Relay3, RelayAction::Toggle).unwrap(),
            "3:toggle"
        );
        assert_eq!(
            encode_relay_command(
                RelayChannel::Relay1,
                RelayAction::Pulse { duration_ms: 5000 }
            )
            .unwrap(),
            "1:pulse:5000"
        );
        assert_eq!(encode_all_off(), "all:off");

        assert!(matches!(
            encode_relay_command(RelayChannel::Relay1, RelayAction::Pulse { duration_ms: 50 }),
            Err(CoreError::InvalidDuration(50))
        ));
        assert!(matches!(
            encode_relay_command(
                RelayChannel::Relay1,
                RelayAction::Pulse {
                    duration_ms: 500_000
                }
            ),
            Err(CoreError::InvalidDuration(500_000))
        ));
    }

    #[test]
    fn relay_bitmask_decoding() {
        assert_eq!(parse_relay_bitmask(0b000), [false, false, false]);
        assert_eq!(parse_relay_bitmask(0b001), [true, false, false]);
        assert_eq!(parse_relay_bitmask(0b101), [true, false, true]);
        assert_eq!(parse_relay_bitmask(0b111), [true, true, true]);
    }

    #[tokio::test]
    async fn mock_controller_lifecycle() {
        let controller = RelayController::new_mock(DEFAULT_BORON_DEVICE_ID);

        let initial = controller.status().await.unwrap();
        assert_eq!(initial.transport, TransportMode::Mock);
        assert!(initial.connected);
        assert!(initial.relays.iter().all(|r| !r.is_on));

        let after_on = controller
            .set_relay(RelayChannel::Relay1, true)
            .await
            .unwrap();
        assert!(after_on.relays[0].is_on);
        assert!(!after_on.relays[1].is_on);

        let after_pulse = controller
            .pulse_relay(RelayChannel::Relay2, 5000)
            .await
            .unwrap();
        assert!(after_pulse.relays[1].is_on);
        assert_eq!(after_pulse.relays[1].pulse_remaining_ms, Some(5000));

        let after_off = controller.all_off().await.unwrap();
        assert!(after_off.relays.iter().all(|r| !r.is_on));
        assert!(after_off
            .relays
            .iter()
            .all(|r| r.pulse_remaining_ms.is_none()));
    }

    #[test]
    fn product_and_personal_device_urls() {
        let product_cfg = ParticleCloudConfig::new(DEFAULT_BORON_DEVICE_ID, "test-token");
        let product_client = ParticleCloudClient::new(product_cfg).unwrap();
        assert_eq!(
            product_client.device_base_url(),
            format!("https://api.particle.io/v1/products/{DEFAULT_PRODUCT_ID}/devices/{DEFAULT_BORON_DEVICE_ID}")
        );

        let personal_cfg =
            ParticleCloudConfig::new(DEFAULT_BORON_DEVICE_ID, "test-token").with_product_id(None);
        let personal_client = ParticleCloudClient::new(personal_cfg).unwrap();
        assert_eq!(
            personal_client.device_base_url(),
            format!("https://api.particle.io/v1/devices/{DEFAULT_BORON_DEVICE_ID}")
        );
    }

    #[test]
    fn device_kind_detection_and_labels() {
        assert_eq!(
            DeviceKind::detect(DEFAULT_BORON_DEVICE_ID, Some("Wireless_Multi-VFL"), &[]),
            DeviceKind::FiberVfl
        );
        assert_eq!(
            DeviceKind::detect(DEFAULT_COPPER_DEVICE_ID, None, &[]),
            DeviceKind::CopperToner
        );
        assert_eq!(
            DeviceKind::detect("other-id", Some("Field Toner"), &[]),
            DeviceKind::CopperToner
        );
        assert_eq!(
            DeviceKind::detect("other-id", None, &["analog_v".to_string()]),
            DeviceKind::CopperToner
        );
        assert_ne!(
            RelayChannel::Relay1.label_for(DeviceKind::FiberVfl),
            RelayChannel::Relay1.label_for(DeviceKind::CopperToner)
        );
    }

    #[tokio::test]
    async fn copper_mock_has_two_channels_and_both() {
        let fiber = RelayController::new_mock(DEFAULT_BORON_DEVICE_ID)
            .status()
            .await
            .unwrap();
        assert_eq!(fiber.relays.len(), 3);

        let copper_ctrl = RelayController::new_mock(DEFAULT_COPPER_DEVICE_ID);
        let copper = copper_ctrl.status().await.unwrap();
        assert_eq!(copper.relays.len(), 2);
        assert!(matches!(
            copper_ctrl.set_relay(RelayChannel::Relay3, true).await,
            Err(CoreError::InvalidChannel(3))
        ));

        let both_on = copper_ctrl.set_both(true).await.unwrap();
        assert!(both_on.relays[0].is_on && both_on.relays[1].is_on);

        let both_pulse = copper_ctrl.pulse_both(2000).await.unwrap();
        assert!(both_pulse.relays[0].is_on && both_pulse.relays[1].is_on);
        assert_eq!(both_pulse.relays[0].pulse_remaining_ms, Some(2000));
        assert_eq!(both_pulse.relays[1].pulse_remaining_ms, Some(2000));

        let both_off = copper_ctrl.set_both(false).await.unwrap();
        assert!(!both_off.relays[0].is_on && !both_off.relays[1].is_on);
    }

    #[test]
    fn copper_distance_24awg_and_26awg() {
        let r24 = calculate_copper_line(&CopperCalculationRequest {
            loop_ohms: 51.34,
            fault_ohms: None,
            gauge: WireGauge::Awg24,
            temp_f: Some(68.0),
        })
        .unwrap();
        assert!((r24.total_distance_ft - 1000.0).abs() < 0.5);
        assert!((r24.total_distance_m - 304.8).abs() < 0.5);

        let r26 = calculate_copper_line(&CopperCalculationRequest {
            loop_ohms: 81.62,
            fault_ohms: None,
            gauge: WireGauge::Awg26,
            temp_f: Some(68.0),
        })
        .unwrap();
        assert!((r26.total_distance_ft - 1000.0).abs() < 0.5);
    }

    #[test]
    fn copper_fault_position_and_temp_comp() {
        let res = calculate_copper_line(&CopperCalculationRequest {
            loop_ohms: 100.0,
            fault_ohms: Some(35.0),
            gauge: WireGauge::Awg24,
            temp_f: Some(95.0),
        })
        .unwrap();
        assert!((res.fault_pct.unwrap() - 35.0).abs() < 0.01);
        assert!(res.effective_ohms_per_1000ft > WireGauge::Awg24.loop_ohms_per_1000ft_at_20c());
        assert!(res.fault_distance_ft.unwrap() < res.total_distance_ft);

        let err = calculate_copper_line(&CopperCalculationRequest {
            loop_ohms: 50.0,
            fault_ohms: Some(60.0),
            gauge: WireGauge::Awg24,
            temp_f: None,
        });
        assert!(err.is_err());
    }

    #[test]
    fn voltage_divider_resistance() {
        let ohms = voltage_divider_ohms(3.3, 1.65, 100.0).unwrap();
        assert!((ohms - 100.0).abs() < 0.01);
        assert!(voltage_divider_ohms(3.3, 0.0, 100.0).is_none());
        assert!(voltage_divider_ohms(3.3, 3.3, 100.0).is_none());
    }

    #[test]
    fn copper_open_break_capacitance() {
        let res = calculate_open_break(&OpenBreakRequest {
            capacitance_nf: 15.7,
            nf_per_1000ft: None,
        })
        .unwrap();
        assert!((res.distance_ft - 1000.0).abs() < 0.1);
        assert!((res.distance_m - 304.8).abs() < 0.1);

        let err = calculate_open_break(&OpenBreakRequest {
            capacitance_nf: 0.0,
            nf_per_1000ft: None,
        });
        assert!(err.is_err());
    }

    #[test]
    fn copper_mixed_gauge_fault_location() {
        // 1000 ft of 22 AWG (32.28 Ω) + 1000 ft of 24 AWG (51.34 Ω) = 83.62 Ω total at 68°F
        let res = calculate_mixed_gauge(&MixedGaugeRequest {
            segments: vec![
                CableSegment {
                    gauge: WireGauge::Awg22,
                    length_ft: 1000.0,
                },
                CableSegment {
                    gauge: WireGauge::Awg24,
                    length_ft: 1000.0,
                },
            ],
            fault_ohms: 32.28 + 25.67, // 500 ft into segment 2 (1500 ft total)
            temp_f: Some(68.0),
        })
        .unwrap();
        assert_eq!(res.fault_segment_index, 1);
        assert_eq!(res.fault_segment_gauge, WireGauge::Awg24);
        assert!((res.offset_in_segment_ft - 500.0).abs() < 1.0);
        assert!((res.fault_distance_ft - 1500.0).abs() < 1.0);
    }

    #[test]
    fn copper_murray_loop_midpoint() {
        // Fault at 500 ft on a 1,000 ft pair -> R_b / (R_a + R_b) = 0.25 -> x = 2 * 1000 * 0.25 = 500 ft
        let res = calculate_murray_loop(&MurrayLoopRequest {
            total_length_ft: 1000.0,
            r_a_ohms: 750.0,
            r_b_ohms: 250.0,
        })
        .unwrap();
        assert!((res.distance_to_fault_ft - 500.0).abs() < 0.1);
        assert!((res.fault_pct - 50.0).abs() < 0.1);
        assert!(!res.arms_swapped_hint);
    }

    #[test]
    fn copper_resistance_unbalance() {
        let ok = calculate_unbalance(&UnbalanceRequest {
            r_red_ohms: 25.5,
            r_black_ohms: 25.0,
        })
        .unwrap();
        assert_eq!(ok.status, "pass");

        let bad = calculate_unbalance(&UnbalanceRequest {
            r_red_ohms: 35.0,
            r_black_ohms: 20.0,
        })
        .unwrap();
        assert_eq!(bad.status, "fail");
        assert_eq!(bad.higher_lead, "red");
    }

    #[test]
    fn copper_line_health_and_dsl() {
        let res = calculate_line_health(&LineHealthRequest {
            loop_ohms: 100.0,
            gauge: WireGauge::Awg24,
            co_voltage: None,
            co_feed_ohms: None,
            temp_f: Some(68.0),
        })
        .unwrap();
        assert!((res.loop_current_ma - 96.0).abs() < 0.5);
        assert_eq!(res.spec_status, "pass");
        assert_eq!(res.vdsl_status, "pass");
        assert!((res.attenuation_17mhz_db - res.attenuation_1mhz_db * 3.1).abs() < 0.01);
        assert!(res.estimated_dsl_profile.contains("VDSL2"));
    }

    #[test]
    fn ohm_unit_conversions() {
        assert!((OhmUnit::Milliohm.to_ohms(500.0) - 0.5).abs() < 1e-9);
        assert!((OhmUnit::Ohm.to_ohms(42.0) - 42.0).abs() < 1e-9);
        assert!((OhmUnit::Kiloohm.to_ohms(2.5) - 2500.0).abs() < 1e-9);
        assert!((OhmUnit::Megaohm.to_ohms(15.0) - 15_000_000.0).abs() < 1e-9);
    }

    #[test]
    fn copper_insulation_resistance_thresholds() {
        let pass = calculate_insulation_resistance(&InsulationResistanceRequest {
            tip_to_ground_ohms: OhmUnit::Megaohm.to_ohms(15.0),
            ring_to_ground_ohms: OhmUnit::Megaohm.to_ohms(12.0),
            tip_to_ring_ohms: OhmUnit::Megaohm.to_ohms(20.0),
        })
        .unwrap();
        assert_eq!(pass.status, "pass");
        assert!(pass.vdsl_ready);
        assert!(pass.failing_paths.is_empty());

        let marginal = calculate_insulation_resistance(&InsulationResistanceRequest {
            tip_to_ground_ohms: OhmUnit::Megaohm.to_ohms(5.0),
            ring_to_ground_ohms: OhmUnit::Megaohm.to_ohms(12.0),
            tip_to_ring_ohms: OhmUnit::Megaohm.to_ohms(15.0),
        })
        .unwrap();
        assert_eq!(marginal.status, "marginal");
        assert!(!marginal.vdsl_ready);

        let fail = calculate_insulation_resistance(&InsulationResistanceRequest {
            tip_to_ground_ohms: OhmUnit::Kiloohm.to_ohms(450.0),
            ring_to_ground_ohms: OhmUnit::Megaohm.to_ohms(12.0),
            tip_to_ring_ohms: OhmUnit::Kiloohm.to_ohms(800.0),
        })
        .unwrap();
        assert_eq!(fail.status, "fail");
        assert!(!fail.vdsl_ready);
        assert_eq!(fail.failing_paths, vec!["T-G", "T-R"]);
    }

    #[test]
    fn fiber_optical_to_sheath_conversion() {
        let res = calculate_fiber_sheath(&FiberLengthRequest {
            length_ft: 1020.0,
            helix_factor_pct: Some(2.0),
            sheath_to_optical: Some(false),
        })
        .unwrap();
        assert!((res.sheath_ft - 1000.0).abs() < 0.1);
        assert!((res.excess_ft - 20.0).abs() < 0.1);
    }
}
