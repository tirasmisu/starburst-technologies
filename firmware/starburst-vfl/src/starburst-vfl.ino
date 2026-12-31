#include "Particle.h"
#include <ctype.h>
#include <stdlib.h>
#include <string.h>

STARTUP(System.enableFeature(FEATURE_RESET_INFO));

SYSTEM_MODE(SEMI_AUTOMATIC);
SYSTEM_THREAD(ENABLED);

SerialLogHandler logHandler;

// Relay output pins: L1 (Left) = D0, L2 (Middle) = D1, L3 (Right) = D2
constexpr pin_t RELAY_PINS[3] = { D0, D1, D2 };
// Built-in blue LED on Boron mirrors "any relay active" for visual verification.
constexpr pin_t STATUS_LED_PIN = D7;
// Set to true for active-LOW relay modules.
constexpr bool RELAY_ACTIVE_LOW = false;

constexpr uint32_t MIN_PULSE_MS = 100;
constexpr uint32_t MAX_PULSE_MS = 300000;

// BLE GATT UUIDs matching crates/starburst-core/src/protocol.rs
const BleUuid serviceUuid("6e400001-7b4d-4d5a-9c5f-2d3f4a5b6c70");
const BleUuid commandCharUuid("6e400002-7b4d-4d5a-9c5f-2d3f4a5b6c70");
const BleUuid stateCharUuid("6e400003-7b4d-4d5a-9c5f-2d3f4a5b6c70");
const BleUuid deviceInfoCharUuid("6e400004-7b4d-4d5a-9c5f-2d3f4a5b6c70");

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

BleCharacteristic deviceInfoChar(
    "info",
    BleCharacteristicProperty::READ,
    deviceInfoCharUuid,
    serviceUuid
);

// Single-account EEPROM ownership lock (magic "SBO1").
struct OwnerLock {
    uint32_t magic;
    char owner[49];
};
constexpr int OWNER_LOCK_EEPROM_ADDR = 0;
constexpr uint32_t OWNER_LOCK_MAGIC = 0x53424F31;
OwnerLock ownerLock = { 0, "" };
volatile bool bleInfoDirty = false;

volatile bool relayStates[3] = { false, false, false };
volatile bool pulseActive[3] = { false, false, false };
volatile system_tick_t pulseEndMs[3] = { 0, 0, 0 };

bool bleReady = false;
volatile bool bleStateDirty = false;
volatile bool bleNeedsAdvertise = false;

volatile bool bleCmdPending = false;
char blePendingCmd[32] = { 0 };

FuelGauge fuel;
double batteryPct = -1.0;
double batteryV = 0.0;
String batteryState = "unknown";
String powerSource = "unknown";

// Future hardware speaker / piezo buzzer pin. Set to a real GPIO (e.g. D5) once wired.
#define BUZZER_PIN PIN_INVALID

double cellStrength = -1.0;
double cellQuality = -1.0;
bool sweepActive = false;
uint32_t sweepIntervalMs = 3000;
int sweepStep = 0;
system_tick_t lastSweepMs = 0;
String telemetryJson = "{}";
bool cellularEnabled = false;
int relayMask = 0;
int uptimeSec = 0;
unsigned long d0Glitches = 0;
String resetReason = "unknown";
String fwVersion = "0.13.1-starburst-vfl";

void loadOwnerLock() {
    EEPROM.get(OWNER_LOCK_EEPROM_ADDR, ownerLock);
    if (ownerLock.magic != OWNER_LOCK_MAGIC) {
        ownerLock.magic = 0;
        ownerLock.owner[0] = '\0';
    } else {
        ownerLock.owner[sizeof(ownerLock.owner) - 1] = '\0';
    }
}

void saveOwnerLock(const char* ownerId) {
    ownerLock.magic = OWNER_LOCK_MAGIC;
    if (ownerId && ownerId[0] != '\0') {
        strncpy(ownerLock.owner, ownerId, sizeof(ownerLock.owner) - 1);
        ownerLock.owner[sizeof(ownerLock.owner) - 1] = '\0';
    } else {
        ownerLock.magic = 0;
        ownerLock.owner[0] = '\0';
    }
    EEPROM.put(OWNER_LOCK_EEPROM_ADDR, ownerLock);
    bleInfoDirty = true;
}

void updateDeviceInfoChar() {
    char buf[180];
    snprintf(buf, sizeof(buf),
        "{\"id\":\"%s\",\"kind\":\"fiber_vfl\",\"fw\":\"%s\",\"owner\":\"%s\"}",
        System.deviceID().c_str(), fwVersion.c_str(), ownerLock.owner);
    deviceInfoChar.setValue(buf);
}

void updateTelemetryJson() {
    char buf[260];
    snprintf(buf, sizeof(buf),
        "{\"m\":%d,\"up\":%d,\"rr\":\"%s\",\"bp\":%.1f,\"bv\":%.2f,\"bs\":\"%s\",\"ps\":\"%s\",\"rs\":%.0f,\"rq\":%.0f,\"own\":\"%s\"}",
        relayMask, uptimeSec, resetReason.c_str(),
        batteryPct, batteryV, batteryState.c_str(), powerSource.c_str(),
        cellStrength, cellQuality, ownerLock.owner);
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
    Serial.println("VFL PING (speaker not wired yet)");
    return 1;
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

void applyRelayOutputs() {
    int mask = 0;
    for (int i = 0; i < 3; i++) {
        bool on = relayStates[i];
        int level = (on ^ RELAY_ACTIVE_LOW) ? HIGH : LOW;
        digitalWrite(RELAY_PINS[i], level);
        if (on) {
            mask |= (1 << i);
        }
    }

    relayMask = mask;
    digitalWrite(STATUS_LED_PIN, mask != 0 ? HIGH : LOW);
    bleStateDirty = true;
    updateTelemetryJson();
}

// Pure stack-based parser: zero heap allocations, zero blocking locks.
int applyCommandCstr(const char* raw) {
    if (!raw) {
        return -1;
    }

    // Copy, trim leading whitespace, and lowercase into a fixed stack buffer.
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

    if (strncmp(buf, "claim:", 6) == 0) {
        const char* reqOwner = raw + 6; // Preserve case of account IDs
        if (reqOwner[0] == '\0') {
            return -1;
        }
        if (ownerLock.owner[0] != '\0' && strcmp(ownerLock.owner, reqOwner) != 0) {
            return -4; // Locked to a different account
        }
        saveOwnerLock(reqOwner);
        updateTelemetryJson();
        return 1;
    }

    if (strncmp(buf, "unclaim:", 8) == 0) {
        const char* reqOwner = raw + 8;
        if (strcmp(buf, "unclaim:force") == 0 ||
            ownerLock.owner[0] == '\0' ||
            strcmp(ownerLock.owner, reqOwner) == 0) {
            saveOwnerLock("");
            updateTelemetryJson();
            return 0;
        }
        return -4;
    }

    if (strcmp(buf, "ping") == 0 || strcmp(buf, "ping:beep") == 0) {
        return handlePing("");
    }

    if (strcmp(buf, "all:off") == 0) {
        sweepActive = false;
        for (int i = 0; i < 3; i++) {
            pulseActive[i] = false;
            relayStates[i] = false;
        }
        applyRelayOutputs();
        return relayMask;
    }

    if (strncmp(buf, "sweep:", 6) == 0) {
        const char* param = buf + 6;
        if (strcmp(param, "off") == 0) {
            sweepActive = false;
            return relayMask;
        }
        long ms = (strcmp(param, "on") == 0) ? 3000 : atol(param);
        if (ms < 500 || ms > 30000) {
            return -3;
        }
        sweepIntervalMs = static_cast<uint32_t>(ms);
        sweepStep = 0;
        lastSweepMs = millis();
        sweepActive = true;
        for (int i = 0; i < 3; i++) {
            pulseActive[i] = false;
            relayStates[i] = (i == 0);
        }
        applyRelayOutputs();
        return relayMask;
    }

    sweepActive = false;

    if (len < 4 || buf[1] != ':') {
        return -1;
    }
    if (buf[0] < '1' || buf[0] > '3') {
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

void onBleCommandReceived(const uint8_t* data, size_t len, const BlePeerDevice& peer, void* context) {
    if (!data || len == 0 || bleCmdPending) {
        return;
    }
    size_t copyLen = len < (sizeof(blePendingCmd) - 1) ? len : (sizeof(blePendingCmd) - 1);
    memcpy(blePendingCmd, data, copyLen);
    blePendingCmd[copyLen] = '\0';
    bleCmdPending = true;
}

void startBleAdvertising() {
    BleAdvertisingData advData;
    BleAdvertisingData scanRespData;
    // Split 128-bit UUID (advData: 21B) and Local Name (scanRespData: 15B) so neither exceeds the 31-byte BLE limit.
    advData.appendServiceUUID(serviceUuid);
    scanRespData.appendLocalName("StarBurst-VFL");
    BLE.setAdvertisingInterval(160); // 100 ms for fast BLE auto-reconnect
    BLE.setAdvertisingTimeout(0);    // Never time out
    BLE.advertise(&advData, &scanRespData);
}

void onBleConnected(const BlePeerDevice& peer, void* context) {
    (void)peer;
    (void)context;
    bleStateDirty = true;
}

void onBleDisconnected(const BlePeerDevice& peer, void* context) {
    (void)peer;
    (void)context;
    bleNeedsAdvertise = true;
}

void setup() {
    Serial.begin(115200);
    resetReason = formatResetReason(System.resetReason());
    loadOwnerLock();

    for (int i = 0; i < 3; i++) {
        pinMode(RELAY_PINS[i], OUTPUT);
    }
    pinMode(STATUS_LED_PIN, OUTPUT);
    applyRelayOutputs(); // Safe boot: all relays OFF

    Particle.function("relay", handleRelayCommand);
    Particle.function("ping", handlePing);
    Particle.variable("relay_mask", relayMask);
    Particle.variable("fw_version", fwVersion);
    Particle.variable("uptime_sec", uptimeSec);
    Particle.variable("reset_reason", resetReason);
    Particle.variable("battery_pct", batteryPct);
    Particle.variable("battery_v", batteryV);
    Particle.variable("battery_state", batteryState);
    Particle.variable("power_source", powerSource);
    Particle.variable("telemetry", telemetryJson);

    BLE.on();
    BLE.setDeviceName("StarBurst-VFL");
    BLE.onConnected(onBleConnected, nullptr);
    BLE.onDisconnected(onBleDisconnected, nullptr);
    BLE.addCharacteristic(commandChar);
    BLE.addCharacteristic(stateChar);
    BLE.addCharacteristic(deviceInfoChar);

    uint8_t initialMask = static_cast<uint8_t>(relayMask);
    stateChar.setValue(&initialMask, 1);
    updateDeviceInfoChar();

    startBleAdvertising();

    bleReady = true;
    bleStateDirty = false;
    bleNeedsAdvertise = false;

    batteryPct = System.batteryCharge();
    batteryV = fuel.getVCell();
    batteryState = formatBatteryState(System.batteryState());
    powerSource = formatPowerSource(System.powerSource());
    updateTelemetryJson();

    if (batteryPct >= 0.0 && batteryPct < 10.0 && batteryV > 0.5 && batteryV < 3.70) {
        cellularEnabled = false;
        Cellular.off();
        Serial.println("VFL low-battery charging hold (<10% / <3.70V): LTE paused until charged");
    } else {
        cellularEnabled = true;
        Cellular.on();
        Particle.connect();
    }

    Log.info("StarBurst Multi-VFL %s ready (reset_reason=%s, bat=%.1f%% %.2fV, lte_en=%d)",
        fwVersion.c_str(), resetReason.c_str(), batteryPct, batteryV, cellularEnabled ? 1 : 0);
}

void loop() {
    system_tick_t now = millis();
    uptimeSec = static_cast<int>(now / 1000);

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
                Serial.println("VFL modem recovery: cycling Cellular.off() -> Cellular.on()");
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

    if (relayStates[0] && !RELAY_ACTIVE_LOW) {
        if (digitalRead(D0) == LOW) {
            d0Glitches++;
        }
    }

    static char serBuf[32];
    static size_t serLen = 0;
    while (Serial.available() > 0) {
        char c = static_cast<char>(Serial.read());
        if (c == '\r' || c == '\n') {
            if (serLen > 0) {
                serBuf[serLen] = '\0';
                int res = applyCommandCstr(serBuf);
                Serial.printlnf("CMD_OK cmd=%s mask=%d", serBuf, res);
                serLen = 0;
            }
        } else if (serLen < sizeof(serBuf) - 1) {
            serBuf[serLen++] = c;
        }
    }

    static system_tick_t lastBeatMs = 0;
    if (now - lastBeatMs >= 2000) {
        lastBeatMs = now;
        batteryPct = System.batteryCharge();
        batteryV = fuel.getVCell();
        batteryState = formatBatteryState(System.batteryState());
        powerSource = formatPowerSource(System.powerSource());
        if (Cellular.ready()) {
            CellularSignal sig = Cellular.RSSI();
            cellStrength = sig.getStrength();
            cellQuality = sig.getQuality();
        } else {
            cellStrength = -1.0;
            cellQuality = -1.0;
        }
        updateTelemetryJson();

        if (!cellularEnabled && (batteryPct >= 10.0 || batteryV >= 3.72 || batteryPct < 0.0)) {
            cellularEnabled = true;
            disconnectedSinceMs = now;
            Serial.println("VFL battery recovered -> enabling LTE");
            Cellular.on();
            Particle.connect();
        }

        if (bleReady && !BLE.connected() && !BLE.advertising()) {
            startBleAdvertising();
        }

        Serial.printlnf("VFL up=%d rst=%s mask=%d wire=%d d0=%d glitch=%lu lte_en=%d cell=%d cloud=%d bat=%.1f%% %.2fV %s",
            uptimeSec, resetReason.c_str(), relayMask,
            Wire.isEnabled() ? 1 : 0, digitalRead(D0), d0Glitches,
            cellularEnabled ? 1 : 0, Cellular.ready() ? 1 : 0, Particle.connected() ? 1 : 0,
            batteryPct, batteryV, batteryState.c_str());
    }

    if (bleCmdPending) {
        char localCmd[32];
        memcpy(localCmd, blePendingCmd, sizeof(localCmd));
        localCmd[sizeof(localCmd) - 1] = '\0';
        bleCmdPending = false;
        applyCommandCstr(localCmd);
    }

    bool changed = false;
    if (sweepActive && (now - lastSweepMs) >= sweepIntervalMs) {
        lastSweepMs = now;
        sweepStep = (sweepStep + 1) % 3;
        for (int i = 0; i < 3; i++) {
            pulseActive[i] = false;
            relayStates[i] = (i == sweepStep);
        }
        changed = true;
    }

    for (int i = 0; i < 3; i++) {
        if (pulseActive[i] && static_cast<int32_t>(now - pulseEndMs[i]) >= 0) {
            pulseActive[i] = false;
            relayStates[i] = false;
            changed = true;
        }
    }
    if (changed) {
        applyRelayOutputs();
    }

    if (bleReady && bleNeedsAdvertise) {
        bleNeedsAdvertise = false;
        startBleAdvertising();
    }

    if (bleReady && bleInfoDirty) {
        bleInfoDirty = false;
        updateDeviceInfoChar();
    }

    if (bleReady && bleStateDirty) {
        bleStateDirty = false;
        uint8_t maskByte = static_cast<uint8_t>(relayMask);
        stateChar.setValue(&maskByte, 1);
    }
}
