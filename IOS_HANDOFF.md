# StarBurst Technologies — iOS Handoff Guide (for Antigravity on Mac)

This repo powers **StarBurst Technologies** Fiber & Copper field-verification hardware built on **Particle Boron LTE** (`Product 18492`: `Starburst Multi-VFL`).

## Hardware Devices (Particle Product `18492`)

| Device Name | Device ID | Kind | Firmware | Channels / Role |
| --- | --- | --- | --- | --- |
| `Wireless_Multi-VFL` | `e00fce68b95a20483e95b3c8` | `fiber_vfl` | `firmware/starburst-vfl` (`0.12.0`) | 3 optical VFL lasers: `L1` (`D0`), `L2` (`D1`), `L3` (`D2`) |
| `Robotoner` | `e00fce68bd5290907b5f1e39` | `copper_toner` | `firmware/starburst-robotoner` (`0.11.0`) | **Verified against Dad's schematic — 4 × Adafruit Latching Mini Relay FeatherWings (`NEC/KEM EE2-3TNU`)** wired in 2 dual-coil latching pairs: **Button 1 (`CH1`)** = **`Open / Not Open`** (Left 2 relays: `SET = D6`, `UNSET = D7`, routes Tone to clips), **Button 2 (`CH2`)** = **`Short / No Short`** (Right 2 relays: `SET = D4`, `UNSET = D5`, shorts alligator clips), **Button 3** = **`Analog Toner`** (`toner:on` / `toner:off` / `tone:*`: turns ON frequency on `D3`/`A3` AND automatically latches `Open` `D6` ON with `Short` `D5` OFF). Staggered 100 ms pulses (20 ms gap, 0 mA hold). `D7` is **NOT** a status LED. |

> **Important Hardware Notes:**
> - Particle Boron LTE has **LTE Cellular + BLE 5.0** (no Wi-Fi chip).
> - The Boron's **onboard RGB LED is enclosed inside the box**, so do **not** rely on visual RGB locate. Instead, use **BLE RSSI proximity** and `Particle.function("ping", "beep")` (which will trigger an external piezo speaker once wired to `BUZZER_PIN`).
> - **No auto-shutoff:** intentionally omitted per owner preference for now.
> - **QR Code pairing:** already planned/present in the iOS app.

## Shared Wire & BLE GATT Protocol

- **BLE Service UUID:** `6e400001-7b4d-4d5a-9c5f-2d3f4a5b6c70`
- **Command Characteristic (`WRITE` / `WRITE_WO_RSP`):** `6e400002-7b4d-4d5a-9c5f-2d3f4a5b6c70`
- **State Bitmask Characteristic (`READ` / `NOTIFY`):** `6e400003-7b4d-4d5a-9c5f-2d3f4a5b6c70`
- **BLE Local Names:** `StarBurst-VFL` (Fiber), `StarBurst-Robotoner` (Copper)
- **BLE Advertising & Auto-Reconnect:** Both firmwares split `advData` (128-bit Service UUID only, 21 bytes) and `scanRespData` (Local Name only) so neither exceeds the 31-byte legacy BLE limit; both set `setAdvertisingInterval(160)` (100 ms), `setAdvertisingTimeout(0)` (never expire), push `relayMask` on connect, and immediately re-advertise on disconnect (plus a `loop()` watchdog guard) so iOS `StarBurstBLEManager` auto-connects whenever in range.
- **BLE `ping`:** Both firmwares accept `ping` / `ping:beep` over BLE in addition to `Particle.function("ping", ...)`.

Commands accepted by both `Particle.function("relay", ...)` and BLE GATT writes:
- `1:on` / `1:off` / `1:toggle` / `1:pulse:<ms>` (same for `2`, and `3` on Fiber)
- `both:on` / `both:off` / `both:pulse:<ms>` (also accepts `short:` — latches both pairs ON `D4+D6` or OFF `D5+D7` with 50 ms pulses)
- `all:off`
- `sweep:3000` / `sweep:off` (Fiber `L1 → L2 → L3` auto-sweep)
- `invert:1` / `invert:2` (Swap SET/UNSET coil polarity for Red CH1 or Black CH2 latching pair)
- `shake:on` / `shake:off` (Copper 100 Hz intermittent-fault glitch counter)
- `toner:on` / `toner:off` (Analog Toner button: starts frequency + latches `Open` `D6` with `Short` `D5` off; `toner:off` stops frequency + unlatches `Open` `D7`)
- `tone:577` / `tone:577p` / `tone:warble` / `tone:1004` / `tone:hz:<60-4000>` / `tone:pin:d3|a3` / `tone:off` (Copper long-range Boron tone generator)

Single-packet JSON `Particle.variable("telemetry", ...)`:
```json
{"m":0,"up":120,"rr":"dfu","bp":96.1,"bv":4.09,"bs":"charging","ps":"usb_host","rs":78,"rq":84,"gc":0,"i2c":"none","av":"A0=0.20 A1=0.21 ...","tn":"off","tp":"d3"}
```

## Rust Core → Swift (UniFFI)

- `crates/starburst-core` already uses `rustls-tls` (no OpenSSL) so it compiles cleanly for `aarch64-apple-ios`.
- Reuse its models and calculators directly: `RelayController`, `DeviceKind`, `BatteryInfo`, `SignalInfo`, `CopperTelemetry`, `calculate_copper_line`, `calculate_open_break`, `calculate_mixed_gauge`.

## iOS Feature Checklist (Requested by Owner)

1. **Hands-Free Siri / `AppIntents`:**
   - Voice intents: *"Turn on L1 laser"*, *"Turn off all relays"*, *"Start fiber sweep"*, *"Enable Robotoner short"*, *"Check box battery"*.
2. **Seamless BLE ↔ LTE Cloud Handoff + Offline Queue:**
   - Prefer `CoreBluetooth` when nearby (works in vaults/basements with zero cell signal); fall back to Particle Cloud LTE when remote. Queue commands locally if both are offline and flush when reconnected.
3. **Haptics & Audio Confirmation:**
   - Play distinct `UIImpactFeedbackGenerator` + subtle confirmation tone when the Boron confirms `ON`, `OFF`, `Short ON`, or `All Off`.
4. **BLE Proximity "Find My Box" + External Speaker Ping:**
   - Hot/Cold meter using `CoreBluetooth` RSSI + **Ping Box** button calling `Particle.function("ping", "beep")` (ready for external speaker wired to `BUZZER_PIN`).
5. **MapKit Box Location Pins + Auto-Pin on BLE Connect:**
   - Auto-save GPS coordinates when BLE connects at a pedestal so techs never leave a box behind; show all saved Fiber/Copper pins on a `MapKit` map with Apple Maps directions.
6. **On-Device Ticket History ONLY (`SwiftData` / `UserDefaults`):**
   - Save past field snapshots (Ticket #, Device, Color Tags, Loop/Open/Mixed-Gauge calculations, GPS pin, timestamp) **strictly on the iPhone — never upload ticket history to a server**.
7. **Low-Battery Local Notifications (`UNUserNotificationCenter`):**
   - Alert when any active box drops below **20%**, plus show estimated remaining runtime when discharging.
8. **Daylight High-Contrast Mode + Active Test Lock:**
   - Outdoor sunlight theme with glove-friendly buttons, plus a lock toggle preventing accidental taps / `All Off` mid-measurement.
9. **Temporary Wire/Fiber Color Tags:**
   - Cat 6 / 25-pair split-color tags for Copper Red/Black leads and TIA-598 12-color strand tags for Fiber L1–L3, stored locally on device with 1-tap Clear.
10. **Copper Tools (Copper Mode Only):**
    - Loop Short (`Ω` + Far-End Short), Open Break (`nF` capacitance), Mixed-Gauge stacked segments, **Murray Loop** wet-splice fault locator (`calculate_murray_loop`), **Red vs. Black Resistance Unbalance %** (`calculate_unbalance`), **AT&T Loop Current & VDSL2/ADSL2+ Line Health** (`calculate_line_health` incl. `17 MHz` loss & `vdsl_status`), **Insulation Resistance (`T–G`, `R–G`, `T–R`)** (`calculate_insulation_resistance`), **Metric Unit Selectors** (`OhmUnit`: `mΩ`, `Ω`, `kΩ`, `MΩ` and `pF`/`nF`/`µF`), **Opens** (`NOT OPEN` / `OPENED`) vs **Short** (`NOT SHORTED` / `SHORTED`) tabs, live Foreign-Voltage warning before shorting, and 100 Hz Shake-Test glitch counter.
11. **Fiber Tools (Fiber Mode Only):**
    - **Optical ↔ Sheath Footage Converter** (`calculate_fiber_sheath` with 1%–3% helix factor, default 2.0%).
