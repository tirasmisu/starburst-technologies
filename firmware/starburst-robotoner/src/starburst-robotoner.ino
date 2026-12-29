#include "Particle.h"
#include <ctype.h>
#include <stdlib.h>
#include <string.h>

STARTUP(System.enableFeature(FEATURE_RESET_INFO));

SYSTEM_MODE(SEMI_AUTOMATIC);
SYSTEM_THREAD(ENABLED);

SerialLogHandler logHandler;

// Verified Robotoner relay pinout (all active-HIGH, non-latching relays):
//   CH1 = D4 (Right bank — Red / Short)
//   CH2 = D5 (Right bank — Green)
//   CH3 = D6 (Left bank — Red)
//   CH4 = D7 (Left bank — Green)
// NOTE: Do NOT use D7 as a status LED — it drives the Left bank Green relay!
constexpr int NUM_RELAYS = 4;
pin_t relayPins[NUM_RELAYS] = { D4, D5, D6, D7 };
constexpr bool RELAY_ACTIVE_LOW = false;

constexpr uint32_t MIN_PULSE_MS = 100;
constexpr uint32_t MAX_PULSE_MS = 300000;

// Shared StarBurst BLE GATT UUIDs matching crates/starburst-core/src/protocol.rs
const BleUuid serviceUuid("6e400001-7b4d-4d5a-9c5f-2d3f4a5b6c70");
const BleUuid commandCharUuid("6e400002-7b4d-4d5a-9c5f-2d3f4a5b6c70");
const BleUuid stateCharUuid("6e400003-7b4d-4d5a-9c5f-2d3f4a5b6c70");

void onBleCommandReceived(const uint8_t* data, size_t len, const BlePeerDevice& peer, void* context);

BleCharacteristic commandChar(
    "cmd",
    BleCharacteristicProperty::WRITE | BleCharacteristicProperty::WRITE_WO_RSP,
    commandCharUuid,
    serviceUuid,
    onBleCommandReceived,
    nullptr
);

BleCharacteristic stateChar(
    "state",
    BleCharacteristicProperty::READ | BleCharacteristicProperty::NOTIFY,
    stateCharUuid,
    serviceUuid
);

volatile bool relayStates[NUM_RELAYS] = { false, false, false, false };
volatile bool pulseActive[NUM_RELAYS] = { false, false, false, false };
volatile system_tick_t pulseEndMs[NUM_RELAYS] = { 0, 0, 0, 0 };

bool bleReady = false;
volatile bool bleStateDirty = false;
volatile bool bleCmdPending = false;
char blePendingCmd[32] = { 0 };

bool cellularEnabled = false;
bool pinTestActive = false;
pin_t pinTestPin = D2;
system_tick_t pinTestEndMs = 0;

FuelGauge fuel;
double batteryPct = -1.0;
double batteryV = 0.0;
String batteryState = "unknown";
String powerSource = "unknown";

// Future hardware speaker / piezo buzzer pin. Set to a real GPIO (e.g. D5) once wired.
#define BUZZER_PIN PIN_INVALID

double cellStrength = -1.0;
double cellQuality = -1.0;
bool shakeTestActive = false;
unsigned long glitchCount = 0;
int lastSenseAdc[6] = { 0, 0, 0, 0, 0, 0 };
String i2cDevices = "none";
String analogV = "";
String telemetryJson = "{}";
int relayMask = 0;
int uptimeSec = 0;
String resetReason = "unknown";
String fwVersion = "0.6.0-starburst-robotoner";

void updateTelemetryJson() {
    char buf[280];
    snprintf(buf, sizeof(buf),
        "{\"m\":%d,\"up\":%d,\"rr\":\"%s\",\"bp\":%.1f,\"bv\":%.2f,\"bs\":\"%s\",\"ps\":\"%s\",\"rs\":%.0f,\"rq\":%.0f,\"gc\":%lu,\"i2c\":\"%s\",\"av\":\"%s\"}",
        relayMask, uptimeSec, resetReason.c_str(),
        batteryPct, batteryV, batteryState.c_str(), powerSource.c_str(),
        cellStrength, cellQuality, glitchCount,
        i2cDevices.c_str(), analogV.c_str());
    telemetryJson = String(buf);
}

int handlePing(String arg) {
    (void)arg;
    // TODO(hardware): Once a piezo speaker/buzzer is wired to BUZZER_PIN, this plays 3 audible locate beeps.
    // Onboard RGB LED is enclosed inside the box and not used for visual locate.
    if (BUZZER_PIN != PIN_INVALID) {
        for (int i = 0; i < 3; i++) {
            tone(BUZZER_PIN, 2400, 150);
            delay(220);
        }
        return 1;
    }
    Serial.println("ROBO PING (speaker not wired yet)");
    return 1;
}

constexpr pin_t ALL_TEST_PINS[] = {
    D0, D1, D2, D3, D4, D5, D6, D7, D8,
    A0, A1, A2, A3, A4, A5,
    TX, RX, MISO, MOSI, SCK
};

String formatResetReason(int reason) {
    switch (reason) {
        case RESET_REASON_POWER_BROWNOUT: return "brownout";
        case RESET_REASON_POWER_DOWN: return "power_down";
        case RESET_REASON_PANIC: return "panic";
        case RESET_REASON_WATCHDOG: return "watchdog";
        case RESET_REASON_USER: return "user";
        case RESET_REASON_UPDATE: return "update";
        case RESET_REASON_DFU_MODE: return "dfu";
        default: return String(reason);
    }
}

String formatBatteryState(int state) {
    switch (state) {
        case BATTERY_STATE_CHARGING: return "charging";
        case BATTERY_STATE_CHARGED: return "charged";
        case BATTERY_STATE_DISCHARGING: return "discharging";
        case BATTERY_STATE_DISCONNECTED: return "disconnected";
        case BATTERY_STATE_FAULT: return "fault";
        default: return "unknown";
    }
}

String formatPowerSource(int src) {
    switch (src) {
        case POWER_SOURCE_VIN: return "vin";
        case POWER_SOURCE_USB_HOST: return "usb_host";
        case POWER_SOURCE_USB_ADAPTER: return "usb_adapter";
        case POWER_SOURCE_USB_OTG: return "usb_otg";
        case POWER_SOURCE_BATTERY: return "battery";
        default: return "unknown";
    }
}

String scanI2cBus() {
    Wire.begin();
    String found = "";
    for (uint8_t addr = 0x03; addr <= 0x77; addr++) {
        Wire.beginTransmission(addr);
        uint8_t err = Wire.endTransmission();
        if (err == 0) {
            if (found.length() > 0) {
                found += ",";
            }
            char hexBuf[8];
            snprintf(hexBuf, sizeof(hexBuf), "0x%02X", addr);
            found += hexBuf;
        }
    }
    if (found.length() == 0) {
        Wire.end();
        return "none";
    }
    return found;
}

void sampleAnalogVoltages() {
    char buf[96];
    snprintf(buf, sizeof(buf),
        "A0=%.2f A1=%.2f A2=%.2f A3=%.2f A4=%.2f A5=%.2f",
        analogRead(A0) * 3.3 / 4095.0,
        analogRead(A1) * 3.3 / 4095.0,
        analogRead(A2) * 3.3 / 4095.0,
        analogRead(A3) * 3.3 / 4095.0,
        analogRead(A4) * 3.3 / 4095.0,
        analogRead(A5) * 3.3 / 4095.0);
    analogV = String(buf);
}

void applyRelayOutputs() {
    int mask = 0;
    for (int i = 0; i < NUM_RELAYS; i++) {
        bool on = relayStates[i];
        int level = (on ^ RELAY_ACTIVE_LOW) ? HIGH : LOW;
        digitalWrite(relayPins[i], level);
        if (on) {
            mask |= (1 << i);
        }
    }

    relayMask = mask;
    bleStateDirty = true;
    updateTelemetryJson();
}

int applyCommandCstr(const char* raw) {
    if (!raw) {
        return -1;
    }

    char buf[32];
    while (*raw != '\0' && isspace(static_cast<unsigned char>(*raw))) {
        raw++;
    }
    size_t len = 0;
    while (raw[len] != '\0' && len < sizeof(buf) - 1) {
        buf[len] = static_cast<char>(tolower(static_cast<unsigned char>(raw[len])));
        len++;
    }
    while (len > 0 && isspace(static_cast<unsigned char>(buf[len - 1]))) {
        len--;
    }
    buf[len] = '\0';

    if (len == 0) {
        return -1;
    }

    if (strcmp(buf, "all:off") == 0) {
        shakeTestActive = false;
        for (int i = 0; i < NUM_RELAYS; i++) {
            pulseActive[i] = false;
            relayStates[i] = false;
        }
        applyRelayOutputs();
        return relayMask;
    }

    if (strcmp(buf, "shake:on") == 0) {
        glitchCount = 0;
        lastSenseAdc[0] = analogRead(A0);
        lastSenseAdc[1] = analogRead(A1);
        lastSenseAdc[2] = analogRead(A2);
        lastSenseAdc[3] = analogRead(A3);
        lastSenseAdc[4] = analogRead(A4);
        lastSenseAdc[5] = analogRead(A5);
        shakeTestActive = true;
        updateTelemetryJson();
        return 0;
    }

    if (strcmp(buf, "shake:off") == 0) {
        shakeTestActive = false;
        updateTelemetryJson();
        return static_cast<int>(glitchCount);
    }

    if (strncmp(buf, "both:", 5) == 0 || strncmp(buf, "short:", 6) == 0) {
        const char* action = (strncmp(buf, "both:", 5) == 0) ? (buf + 5) : (buf + 6);
        if (strcmp(action, "on") == 0) {
            pulseActive[0] = false;
            pulseActive[2] = false;
            relayStates[0] = true;
            relayStates[2] = true;
        } else if (strcmp(action, "off") == 0) {
            pulseActive[0] = false;
            pulseActive[2] = false;
            relayStates[0] = false;
            relayStates[2] = false;
        } else if (strncmp(action, "pulse:", 6) == 0) {
            long ms = atol(action + 6);
            if (ms < static_cast<long>(MIN_PULSE_MS) || ms > static_cast<long>(MAX_PULSE_MS)) {
                return -3;
            }
            system_tick_t endMs = millis() + static_cast<system_tick_t>(ms);
            relayStates[0] = true;
            relayStates[2] = true;
            pulseEndMs[0] = endMs;
            pulseEndMs[2] = endMs;
            pulseActive[0] = true;
            pulseActive[2] = true;
        } else {
            return -1;
        }
        applyRelayOutputs();
        return relayMask;
    }

    if (len < 4 || buf[1] != ':') {
        return -1;
    }
    if (buf[0] < '1' || buf[0] > '4') {
        return -2;
    }

    int idx = buf[0] - '1';
    const char* action = buf + 2;

    if (strcmp(action, "on") == 0) {
        pulseActive[idx] = false;
        relayStates[idx] = true;
    } else if (strcmp(action, "off") == 0) {
        pulseActive[idx] = false;
        relayStates[idx] = false;
    } else if (strcmp(action, "toggle") == 0) {
        pulseActive[idx] = false;
        relayStates[idx] = !relayStates[idx];
    } else if (strncmp(action, "pulse:", 6) == 0) {
        long ms = atol(action + 6);
        if (ms < static_cast<long>(MIN_PULSE_MS) || ms > static_cast<long>(MAX_PULSE_MS)) {
            return -3;
        }
        relayStates[idx] = true;
        pulseEndMs[idx] = millis() + static_cast<system_tick_t>(ms);
        pulseActive[idx] = true;
    } else {
        return -1;
    }

    applyRelayOutputs();
    return relayMask;
}

int handleRelayCommand(String cmd) {
    return applyCommandCstr(cmd.c_str());
}

bool resolvePin(const char* name, pin_t& outPin) {
    if (strcmp(name, "d0") == 0) { outPin = D0; return true; }
    if (strcmp(name, "d1") == 0) { outPin = D1; return true; }
    if (strcmp(name, "d2") == 0) { outPin = D2; return true; }
    if (strcmp(name, "d3") == 0) { outPin = D3; return true; }
    if (strcmp(name, "d4") == 0) { outPin = D4; return true; }
    if (strcmp(name, "d5") == 0) { outPin = D5; return true; }
    if (strcmp(name, "d6") == 0) { outPin = D6; return true; }
    if (strcmp(name, "d7") == 0) { outPin = D7; return true; }
    if (strcmp(name, "d8") == 0) { outPin = D8; return true; }
    if (strcmp(name, "a0") == 0) { outPin = A0; return true; }
    if (strcmp(name, "a1") == 0) { outPin = A1; return true; }
    if (strcmp(name, "a2") == 0) { outPin = A2; return true; }
    if (strcmp(name, "a3") == 0) { outPin = A3; return true; }
    if (strcmp(name, "a4") == 0) { outPin = A4; return true; }
    if (strcmp(name, "a5") == 0) { outPin = A5; return true; }
    if (strcmp(name, "tx") == 0) { outPin = TX; return true; }
    if (strcmp(name, "rx") == 0) { outPin = RX; return true; }
    if (strcmp(name, "miso") == 0) { outPin = MISO; return true; }
    if (strcmp(name, "mosi") == 0) { outPin = MOSI; return true; }
    if (strcmp(name, "sck") == 0) { outPin = SCK; return true; }
    return false;
}

int handlePinTest(String cmd) {
    char buf[32];
    cmd.trim();
    cmd.toLowerCase();
    strncpy(buf, cmd.c_str(), sizeof(buf) - 1);
    buf[sizeof(buf) - 1] = '\0';

    if (strcmp(buf, "all:off") == 0) {
        pinTestActive = false;
        for (size_t i = 0; i < sizeof(ALL_TEST_PINS) / sizeof(ALL_TEST_PINS[0]); i++) {
            pinMode(ALL_TEST_PINS[i], OUTPUT);
            digitalWrite(ALL_TEST_PINS[i], LOW);
        }
        for (int i = 0; i < NUM_RELAYS; i++) {
            pulseActive[i] = false;
            relayStates[i] = false;
        }
        applyRelayOutputs();
        return 0;
    }

    char* colon = strchr(buf, ':');
    if (!colon) {
        return -1;
    }
    *colon = '\0';
    const char* pinName = buf;
    const char* action = colon + 1;

    pin_t targetPin = D2;
    if (!resolvePin(pinName, targetPin)) {
        return -2;
    }

    if (strcmp(action, "on") == 0) {
        pinMode(targetPin, OUTPUT);
        digitalWrite(targetPin, HIGH);
        if (pinTestActive && pinTestPin == targetPin) {
            pinTestActive = false;
        }
        return 1;
    } else if (strcmp(action, "off") == 0) {
        pinMode(targetPin, OUTPUT);
        digitalWrite(targetPin, LOW);
        if (pinTestActive && pinTestPin == targetPin) {
            pinTestActive = false;
        }
        return 0;
    } else if (strcmp(action, "pulse") == 0 || strncmp(action, "pulse:", 6) == 0) {
        long ms = (strncmp(action, "pulse:", 6) == 0) ? atol(action + 6) : 1500;
        if (ms < 100 || ms > 10000) {
            return -3;
        }
        if (pinTestActive) {
            digitalWrite(pinTestPin, LOW);
        }
        pinMode(targetPin, OUTPUT);
        digitalWrite(targetPin, HIGH);
        pinTestPin = targetPin;
        pinTestEndMs = millis() + static_cast<system_tick_t>(ms);
        pinTestActive = true;
        return 1;
    }

    return -1;
}

void onBleCommandReceived(const uint8_t* data, size_t len, const BlePeerDevice& peer, void* context) {
    if (!data || len == 0 || bleCmdPending) {
        return;
    }
    size_t copyLen = len < (sizeof(blePendingCmd) - 1) ? len : (sizeof(blePendingCmd) - 1);
    memcpy(blePendingCmd, data, copyLen);
    blePendingCmd[copyLen] = '\0';
    bleCmdPending = true;
}

void setup() {
    Serial.begin(115200);
    resetReason = formatResetReason(System.resetReason());

    // Scan I2C before initializing loop.
    i2cDevices = scanI2cBus();

    for (int i = 0; i < NUM_RELAYS; i++) {
        pinMode(relayPins[i], OUTPUT);
    }
    applyRelayOutputs();
    sampleAnalogVoltages();

    Particle.function("relay", handleRelayCommand);
    Particle.function("pin", handlePinTest);
    Particle.function("ping", handlePing);
    Particle.variable("relay_mask", relayMask);
    Particle.variable("fw_version", fwVersion);
    Particle.variable("i2c_devices", i2cDevices);
    Particle.variable("analog_v", analogV);
    Particle.variable("uptime_sec", uptimeSec);
    Particle.variable("reset_reason", resetReason);
    Particle.variable("battery_pct", batteryPct);
    Particle.variable("battery_v", batteryV);
    Particle.variable("battery_state", batteryState);
    Particle.variable("power_source", powerSource);
    Particle.variable("telemetry", telemetryJson);

    BLE.on();
    BLE.addCharacteristic(commandChar);
    BLE.addCharacteristic(stateChar);

    uint8_t initialMask = static_cast<uint8_t>(relayMask);
    stateChar.setValue(&initialMask, 1);

    BleAdvertisingData advData;
    advData.appendLocalName("StarBurst-Robotoner");
    advData.appendServiceUUID(serviceUuid);
    BLE.advertise(&advData);

    bleReady = true;
    bleStateDirty = false;

    batteryPct = System.batteryCharge();
    batteryV = fuel.getVCell();
    batteryState = formatBatteryState(System.batteryState());
    powerSource = formatPowerSource(System.powerSource());

    if (batteryPct >= 0.0 && batteryPct < 10.0 && batteryV > 0.5 && batteryV < 3.70) {
        cellularEnabled = false;
        Cellular.off();
        Serial.println("ROBO low-battery charging hold (<10% / <3.70V): LTE paused");
    } else {
        cellularEnabled = true;
        Cellular.on();
        Particle.connect();
    }

    Log.info("StarBurst Robotoner %s ready (i2c=%s, bat=%.1f%% %.2fV)",
        fwVersion.c_str(), i2cDevices.c_str(), batteryPct, batteryV);
}

void loop() {
    system_tick_t now = millis();
    uptimeSec = static_cast<int>(now / 1000);

    if (bleCmdPending) {
        char localCmd[32];
        memcpy(localCmd, blePendingCmd, sizeof(localCmd));
        localCmd[sizeof(localCmd) - 1] = '\0';
        bleCmdPending = false;
        applyCommandCstr(localCmd);
    }

    bool changed = false;
    for (int i = 0; i < NUM_RELAYS; i++) {
        if (pulseActive[i] && static_cast<int32_t>(now - pulseEndMs[i]) >= 0) {
            pulseActive[i] = false;
            relayStates[i] = false;
            changed = true;
        }
    }
    if (changed) {
        applyRelayOutputs();
    }

    if (pinTestActive && static_cast<int32_t>(now - pinTestEndMs) >= 0) {
        digitalWrite(pinTestPin, LOW);
        pinTestActive = false;
    }

    // ~100 Hz intermittent-fault / shake-test watcher (catches momentary dropouts > ~0.35V).
    static system_tick_t lastShakeMs = 0;
    if (shakeTestActive && (now - lastShakeMs) >= 10) {
        lastShakeMs = now;
        constexpr pin_t SENSE_PINS[6] = { A0, A1, A2, A3, A4, A5 };
        for (int i = 0; i < 6; i++) {
            int sample = analogRead(SENSE_PINS[i]);
            int diff = sample - lastSenseAdc[i];
            if (diff < 0) diff = -diff;
            if (diff > 430) {
                glitchCount++;
            }
            lastSenseAdc[i] = sample;
        }
    }

    if (bleReady && bleStateDirty) {
        bleStateDirty = false;
        uint8_t maskByte = static_cast<uint8_t>(relayMask);
        stateChar.setValue(&maskByte, 1);
    }

    static system_tick_t disconnectedSinceMs = 0;
    static system_tick_t lastModemResetMs = 0;
    if (cellularEnabled) {
        if (Particle.connected()) {
            disconnectedSinceMs = 0;
        } else {
            if (disconnectedSinceMs == 0) {
                disconnectedSinceMs = now;
            }
            if ((now - disconnectedSinceMs) >= 120000 &&
                (lastModemResetMs == 0 || (now - lastModemResetMs) >= 180000)) {
                Serial.println("ROBO modem recovery: cycling Cellular.off() -> Cellular.on()");
                lastModemResetMs = now;
                disconnectedSinceMs = now;
                Particle.disconnect();
                Cellular.off();
                delay(3000);
                Cellular.on();
                Cellular.connect();
                Particle.connect();
            }
        }
    }

    static system_tick_t lastBeatMs = 0;
    if (now - lastBeatMs >= 2000) {
        lastBeatMs = now;
        batteryPct = System.batteryCharge();
        batteryV = fuel.getVCell();
        batteryState = formatBatteryState(System.batteryState());
        powerSource = formatPowerSource(System.powerSource());
        sampleAnalogVoltages();
        if (Cellular.ready()) {
            CellularSignal sig = Cellular.RSSI();
            cellStrength = sig.getStrength();
            cellQuality = sig.getQuality();
        } else {
            cellStrength = -1.0;
            cellQuality = -1.0;
        }
        updateTelemetryJson();

        if (!cellularEnabled && (batteryPct >= 10.0 || batteryV >= 3.72)) {
            cellularEnabled = true;
            disconnectedSinceMs = now;
            Serial.println("ROBO battery recovered -> enabling LTE");
            Cellular.on();
            Particle.connect();
        }

        Serial.printlnf("ROBO up=%d mask=%d i2c=%s cell=%d cloud=%d bat=%.1f%% %.2fV %s | %s",
            uptimeSec, relayMask, i2cDevices.c_str(),
            Cellular.ready() ? 1 : 0, Particle.connected() ? 1 : 0,
            batteryPct, batteryV, batteryState.c_str(), analogV.c_str());
    }
}
