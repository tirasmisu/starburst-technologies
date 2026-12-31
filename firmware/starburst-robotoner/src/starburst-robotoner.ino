#include "Particle.h"
#include <ctype.h>
#include <stdlib.h>
#include <string.h>

STARTUP(System.enableFeature(FEATURE_RESET_INFO));

SYSTEM_MODE(SEMI_AUTOMATIC);
SYSTEM_THREAD(ENABLED);

SerialLogHandler logHandler;

// Verified Robotoner hardware per Dad's schematic & live polarity check: 4x Adafruit Latching Mini Relay FeatherWings
// (NEC/KEM EE2-3TNU) wired in 2 dual-coil latching pairs. ALWAYS pulse SET or UNSET HIGH for 100ms then LOW!
//   CH1 (idx 0) = Open / Not Open   (Left 2 boards):  SET (Open) = D7, UNSET (Not Open / Tone) = D6
//   CH2 (idx 1) = Short / No Short  (Right 2 boards): SET (Short) = D5, UNSET (No Short) = D4
// NOTE: Do NOT hold latching coils HIGH continuously (prevents heating & ~100-200mA drain).
// NOTE: Do NOT use D7 as a status LED — it is the Open Pair SET coil!
constexpr int NUM_BANKS = 2;
constexpr pin_t SET_PINS[NUM_BANKS] = { D7, D5 };
constexpr pin_t UNSET_PINS[NUM_BANKS] = { D6, D4 };
constexpr uint32_t LATCH_PULSE_MS = 100;

constexpr uint32_t MIN_PULSE_MS = 100;
constexpr uint32_t MAX_PULSE_MS = 300000;

// Shared StarBurst BLE GATT UUIDs matching crates/starburst-core/src/protocol.rs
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

volatile bool bankStates[NUM_BANKS] = { false, false };
bool lastLatchedStates[NUM_BANKS] = { false, false };
bool invertBank[NUM_BANKS] = { false, false };
bool latchQueued[NUM_BANKS] = { false, false };
bool latchTarget[NUM_BANKS] = { false, false };
int activeCoilBank = -1;
pin_t activeCoilPin = D5;
system_tick_t activeCoilEndMs = 0;
system_tick_t nextLatchAllowedMs = 0;
volatile bool pulseActive[NUM_BANKS] = { false, false };
volatile system_tick_t pulseEndMs[NUM_BANKS] = { 0, 0 };

bool bleReady = false;
volatile bool bleStateDirty = false;
volatile bool bleNeedsAdvertise = false;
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
uint8_t batteryStateCode = 0;
uint8_t powerSourceCode = 0;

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
String fwVersion = "0.15.0-starburst-robotoner";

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
        "{\"id\":\"%s\",\"kind\":\"copper_toner\",\"fw\":\"%s\",\"owner\":\"%s\"}",
        System.deviceID().c_str(), fwVersion.c_str(), ownerLock.owner);
    deviceInfoChar.setValue(buf);
}

// Long-range Copper Tone Generator (800/1000 Hz warble default, 577/720 Hz long-range warble, 577 Hz 5km locator, 1004 Hz ref, custom 60-4000 Hz)
// Uses a dedicated thread to drive complementary 180° out-of-phase (push-pull) square waves on D3 (Tone +) & A3 (Tone -).
// When tone is OFF, BOTH D3 and A3 are placed into High-Z (INPUT) so zero voltage/short leaks onto the pair.
enum ToneMode { TONE_OFF = 0, TONE_STEADY = 1, TONE_PULSED = 2, TONE_WARBLE = 3, TONE_WARBLE_577 = 4 };
enum TonePinMode { TONE_PIN_DIFF = 0, TONE_PIN_D3 = 1, TONE_PIN_A3 = 2 };

volatile ToneMode toneMode = TONE_OFF;
volatile TonePinMode tonePinMode = TONE_PIN_DIFF;
volatile uint32_t toneFreqHz = 800;
volatile uint32_t activeToneHz = 800;
volatile bool toneGateOn = false;
bool toneStepHigh = true;
system_tick_t lastToneStepMs = 0;
String toneLabel = "off";
Thread toneThread;

const char* tonePinName() {
    switch (tonePinMode) {
        case TONE_PIN_D3: return "d3";
        case TONE_PIN_A3: return "a3";
        default: return "diff";
    }
}

void setTonePinHighDrive(pin_t pin) {
    pinMode(pin, OUTPUT);
    hal_gpio_config_t conf = {
        .size = sizeof(hal_gpio_config_t),
        .version = HAL_GPIO_VERSION,
        .mode = OUTPUT,
        .set_value = false,
        .value = 0,
        .drive_strength = HAL_GPIO_DRIVE_HIGH
    };
    hal_gpio_configure(pin, &conf, nullptr);
}

void setTonePinsHighZ() {
    pinMode(D3, INPUT);
    pinMode(A3, INPUT);
}

void toneWorker(void* param) {
    (void)param;
    bool pinsActive = false;
    bool phase = false;
    while (true) {
        if (toneMode == TONE_OFF || !toneGateOn) {
            if (pinsActive) {
                setTonePinsHighZ();
                pinsActive = false;
            }
            delay(20);
            continue;
        }
        TonePinMode pm = tonePinMode;
        if (!pinsActive) {
            if (pm == TONE_PIN_DIFF) {
                setTonePinHighDrive(D3);
                setTonePinHighDrive(A3);
            } else if (pm == TONE_PIN_D3) {
                setTonePinHighDrive(D3);
                pinMode(A3, INPUT);
            } else {
                pinMode(D3, INPUT);
                setTonePinHighDrive(A3);
            }
            pinsActive = true;
        }
        uint32_t hz = activeToneHz;
        if (hz < 60) hz = 60;
        if (hz > 4000) hz = 4000;
        uint32_t halfPeriodUs = 500000UL / hz;

        phase = !phase;
        if (pm == TONE_PIN_DIFF) {
            // Complementary 180° out-of-phase push-pull drive (~6.6 Vpp across D3 ↔ A3)
            if (phase) {
                pinSetFast(D3);
                pinResetFast(A3);
            } else {
                pinResetFast(D3);
                pinSetFast(A3);
            }
        } else if (pm == TONE_PIN_D3) {
            if (phase) pinSetFast(D3); else pinResetFast(D3);
        } else {
            if (phase) pinSetFast(A3); else pinResetFast(A3);
        }
        delayMicroseconds(halfPeriodUs);
    }
}

void updateTelemetryJson() {
    char buf[400];
    snprintf(buf, sizeof(buf),
        "{\"m\":%d,\"up\":%d,\"rr\":\"%s\",\"bp\":%.1f,\"bv\":%.2f,\"bs\":\"%s\",\"ps\":\"%s\",\"rs\":%.0f,\"rq\":%.0f,\"gc\":%lu,\"i2c\":\"%s\",\"av\":\"%s\",\"tn\":\"%s\",\"tp\":\"%s\",\"own\":\"%s\"}",
        relayMask, uptimeSec, resetReason.c_str(),
        batteryPct, batteryV, batteryState.c_str(), powerSource.c_str(),
        cellStrength, cellQuality, glitchCount,
        i2cDevices.c_str(), analogV.c_str(),
        toneLabel.c_str(), tonePinName(), ownerLock.owner);
    telemetryJson = String(buf);
}

void applyRelayOutputs(bool forceLatch);

void stopTone(bool updateJson = true) {
    toneMode = TONE_OFF;
    toneGateOn = false;
    toneLabel = "off";
    setTonePinsHighZ();
    if (updateJson) {
        updateTelemetryJson();
    }
}

void startTone(ToneMode mode, uint32_t hz, const char* label) {
    shakeTestActive = false;
    // Per Dad's schematic + hardware review:
    // Ensure CH1 = Not Open (Tone throw, false) and CH2 = No Short (false) before driving tone.
    pulseActive[0] = false;
    pulseActive[1] = false;
    bankStates[0] = false;
    bankStates[1] = false;
    applyRelayOutputs(true);

    toneFreqHz = hz;
    activeToneHz = (mode == TONE_WARBLE) ? 800 : hz;
    toneStepHigh = true;
    lastToneStepMs = millis();
    toneLabel = String(label);
    toneMode = mode;
    toneGateOn = true;
    updateTelemetryJson();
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

uint8_t encodeBatteryStateCode(int state) {
    switch (state) {
        case BATTERY_STATE_CHARGING: return 1;
        case BATTERY_STATE_CHARGED: return 2;
        case BATTERY_STATE_DISCHARGING: return 3;
        case BATTERY_STATE_DISCONNECTED: return 4;
        case BATTERY_STATE_FAULT: return 5;
        default: return 0;
    }
}

uint8_t encodePowerSourceCode(int src) {
    switch (src) {
        case POWER_SOURCE_VIN: return 1;
        case POWER_SOURCE_USB_HOST: return 2;
        case POWER_SOURCE_USB_ADAPTER: return 3;
        case POWER_SOURCE_USB_OTG: return 4;
        case POWER_SOURCE_BATTERY: return 5;
        default: return 0;
    }
}

double estimateLiPoPctFromVoltage(double v) {
    if (v <= 3.30) return 0.0;
    if (v >= 4.20) return 100.0;
    struct Pt { double v; double p; };
    static constexpr Pt curve[] = {
        { 3.30,   0.0 },
        { 3.50,   6.0 },
        { 3.60,  14.0 },
        { 3.70,  28.0 },
        { 3.80,  50.0 },
        { 3.90,  68.0 },
        { 4.00,  80.0 },
        { 4.10,  92.0 },
        { 4.20, 100.0 },
    };
    constexpr size_t n = sizeof(curve) / sizeof(curve[0]);
    for (size_t i = 0; i + 1 < n; i++) {
        if (v >= curve[i].v && v <= curve[i + 1].v) {
            double t = (v - curve[i].v) / (curve[i + 1].v - curve[i].v);
            return curve[i].p + t * (curve[i + 1].p - curve[i].p);
        }
    }
    return -1.0;
}

void refreshBatteryTelemetry() {
    int rawState = System.batteryState();
    int rawSrc = System.powerSource();
    double rawV = fuel.getVCell();
    double sysPct = System.batteryCharge();

    double resolvedPct = -1.0;
    if (sysPct >= 0.0 && sysPct <= 105.0) {
        resolvedPct = sysPct;
    } else if (rawState != BATTERY_STATE_DISCONNECTED || rawSrc == POWER_SOURCE_BATTERY) {
        double fgSoc = fuel.getNormalizedSoC();
        if (fgSoc > 0.0 && fgSoc <= 105.0) {
            resolvedPct = fgSoc;
        } else if (rawV >= 3.00 && rawV <= 4.35) {
            resolvedPct = estimateLiPoPctFromVoltage(rawV);
        }
    }

    if (resolvedPct >= 0.0) {
        if (resolvedPct > 100.0) resolvedPct = 100.0;
        if (rawState == BATTERY_STATE_UNKNOWN && rawSrc == POWER_SOURCE_BATTERY) {
            rawState = BATTERY_STATE_DISCHARGING;
        }
    } else if (rawState == BATTERY_STATE_DISCONNECTED && rawSrc != POWER_SOURCE_BATTERY) {
        resolvedPct = -1.0;
    }

    batteryPct = resolvedPct;
    batteryV = (rawV > 0.1 && rawV < 6.0) ? rawV : 0.0;
    batteryStateCode = encodeBatteryStateCode(rawState);
    powerSourceCode = encodePowerSourceCode(rawSrc);
    batteryState = formatBatteryState(rawState);
    powerSource = formatPowerSource(rawSrc);
}

// 7-byte BLE state packet (byte 0 = relayMask for 100% backwards compatibility):
// [0]=relayMask, [1]=batPct(0-100|0xFF), [2..3]=batMv(LE), [4]=batStateCode, [5]=powerSourceCode, [6]=cellPct(0-100|0xFF)
void publishBleState() {
    uint8_t pkt[7];
    pkt[0] = static_cast<uint8_t>(relayMask);
    if (batteryPct >= 0.0 && batteryPct <= 100.0) {
        int rounded = static_cast<int>(batteryPct + 0.5);
        if (rounded < 0) rounded = 0;
        if (rounded > 100) rounded = 100;
        pkt[1] = static_cast<uint8_t>(rounded);
    } else {
        pkt[1] = 0xFF;
    }
    uint16_t mv = (batteryV > 0.1 && batteryV < 6.5)
        ? static_cast<uint16_t>(batteryV * 1000.0 + 0.5)
        : 0;
    pkt[2] = static_cast<uint8_t>(mv & 0xFF);
    pkt[3] = static_cast<uint8_t>((mv >> 8) & 0xFF);
    pkt[4] = batteryStateCode;
    pkt[5] = powerSourceCode;
    if (cellStrength >= 0.0 && cellStrength <= 100.0) {
        int sig = static_cast<int>(cellStrength + 0.5);
        if (sig < 0) sig = 0;
        if (sig > 100) sig = 100;
        pkt[6] = static_cast<uint8_t>(sig);
    } else {
        pkt[6] = 0xFF;
    }
    stateChar.setValue(pkt, sizeof(pkt));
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
    double a3v = (toneMode != TONE_OFF && (tonePinMode == TONE_PIN_A3 || tonePinMode == TONE_PIN_DIFF))
        ? 0.0
        : (analogRead(A3) * 3.3 / 4095.0);
    char buf[96];
    snprintf(buf, sizeof(buf),
        "A0=%.2f A1=%.2f A2=%.2f A3=%.2f A4=%.2f A5=%.2f",
        analogRead(A0) * 3.3 / 4095.0,
        analogRead(A1) * 3.3 / 4095.0,
        analogRead(A2) * 3.3 / 4095.0,
        a3v,
        analogRead(A4) * 3.3 / 4095.0,
        analogRead(A5) * 3.3 / 4095.0);
    analogV = String(buf);
}

void queueLatch(int idx, bool on) {
    latchQueued[idx] = true;
    latchTarget[idx] = on;
    lastLatchedStates[idx] = on;
}

void applyRelayOutputs(bool forceLatch = false) {
    int mask = 0;
    for (int i = 0; i < NUM_BANKS; i++) {
        bool on = bankStates[i];
        if (forceLatch || on != lastLatchedStates[i]) {
            queueLatch(i, on);
        }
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
        shakeTestActive = false;
        stopTone(false);
        for (int i = 0; i < NUM_BANKS; i++) {
            pulseActive[i] = false;
            bankStates[i] = false;
        }
        applyRelayOutputs(true);
        return relayMask;
    }

    if (strcmp(buf, "toner:on") == 0) {
        startTone(TONE_WARBLE, 800, "warble");
        return 800;
    }

    if (strcmp(buf, "toner:off") == 0) {
        stopTone(true);
        return 0;
    }

    if (strncmp(buf, "tone:", 5) == 0) {
        const char* tcmd = buf + 5;
        if (strcmp(tcmd, "off") == 0) {
            stopTone(true);
            return 0;
        } else if (strcmp(tcmd, "577") == 0) {
            startTone(TONE_STEADY, 577, "577");
            return 577;
        } else if (strcmp(tcmd, "577p") == 0) {
            startTone(TONE_PULSED, 577, "577p");
            return 577;
        } else if (strcmp(tcmd, "577w") == 0 || strcmp(tcmd, "warble577") == 0) {
            startTone(TONE_WARBLE_577, 577, "577w");
            return 577;
        } else if (strcmp(tcmd, "warble") == 0) {
            startTone(TONE_WARBLE, 800, "warble");
            return 800;
        } else if (strcmp(tcmd, "1004") == 0) {
            startTone(TONE_STEADY, 1004, "1004");
            return 1004;
        } else if (strcmp(tcmd, "pin:diff") == 0) {
            tonePinMode = TONE_PIN_DIFF;
            if (toneMode != TONE_OFF) {
                setTonePinHighDrive(D3);
                setTonePinHighDrive(A3);
            }
            updateTelemetryJson();
            return 1;
        } else if (strcmp(tcmd, "pin:d3") == 0) {
            tonePinMode = TONE_PIN_D3;
            if (toneMode != TONE_OFF) {
                setTonePinHighDrive(D3);
                pinMode(A3, INPUT);
            }
            updateTelemetryJson();
            return 3;
        } else if (strcmp(tcmd, "pin:a3") == 0) {
            tonePinMode = TONE_PIN_A3;
            if (toneMode != TONE_OFF) {
                pinMode(D3, INPUT);
                setTonePinHighDrive(A3);
            }
            updateTelemetryJson();
            return 13;
        } else if (strncmp(tcmd, "hz:", 3) == 0) {
            long hz = atol(tcmd + 3);
            if (hz < 60 || hz > 4000) {
                return -3;
            }
            char hzLabel[12];
            snprintf(hzLabel, sizeof(hzLabel), "%ld", hz);
            startTone(TONE_STEADY, static_cast<uint32_t>(hz), hzLabel);
            return static_cast<int>(hz);
        }
        return -1;
    }

    if (strcmp(buf, "invert:1") == 0) {
        invertBank[0] = !invertBank[0];
        queueLatch(0, bankStates[0]);
        updateTelemetryJson();
        return invertBank[0] ? 1 : 0;
    }

    if (strcmp(buf, "invert:2") == 0) {
        invertBank[1] = !invertBank[1];
        queueLatch(1, bankStates[1]);
        updateTelemetryJson();
        return invertBank[1] ? 1 : 0;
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

    if (strncmp(buf, "short:", 6) == 0) {
        const char* action = buf + 6;
        bool force = false;
        if (strcmp(action, "on") == 0) {
            if (toneMode != TONE_OFF) stopTone(false);
            pulseActive[1] = false;
            bankStates[1] = true;
            force = true;
        } else if (strcmp(action, "off") == 0) {
            pulseActive[1] = false;
            bankStates[1] = false;
            force = true;
        } else if (strncmp(action, "pulse:", 6) == 0) {
            long ms = atol(action + 6);
            if (ms < static_cast<long>(MIN_PULSE_MS) || ms > static_cast<long>(MAX_PULSE_MS)) {
                return -3;
            }
            if (toneMode != TONE_OFF) stopTone(false);
            bankStates[1] = true;
            pulseEndMs[1] = millis() + static_cast<system_tick_t>(ms);
            pulseActive[1] = true;
        } else {
            return -1;
        }
        applyRelayOutputs(force);
        return relayMask;
    }

    if (strncmp(buf, "both:", 5) == 0) {
        const char* action = buf + 5;
        bool force = false;
        if (strcmp(action, "on") == 0) {
            pulseActive[0] = false;
            pulseActive[1] = false;
            bankStates[0] = true;
            bankStates[1] = true;
            force = true;
        } else if (strcmp(action, "off") == 0) {
            pulseActive[0] = false;
            pulseActive[1] = false;
            bankStates[0] = false;
            bankStates[1] = false;
            force = true;
        } else if (strncmp(action, "pulse:", 6) == 0) {
            long ms = atol(action + 6);
            if (ms < static_cast<long>(MIN_PULSE_MS) || ms > static_cast<long>(MAX_PULSE_MS)) {
                return -3;
            }
            system_tick_t endMs = millis() + static_cast<system_tick_t>(ms);
            bankStates[0] = true;
            bankStates[1] = true;
            pulseEndMs[0] = endMs;
            pulseEndMs[1] = endMs;
            pulseActive[0] = true;
            pulseActive[1] = true;
        } else {
            return -1;
        }
        applyRelayOutputs(force);
        return relayMask;
    }

    if (len < 4 || buf[1] != ':') {
        return -1;
    }
    if (buf[0] < '1' || buf[0] > '2') {
        return -2;
    }

    int idx = buf[0] - '1';
    const char* action = buf + 2;
    bool force = false;

    if (strcmp(action, "on") == 0) {
        if (idx == 1 && toneMode != TONE_OFF) stopTone(false);
        pulseActive[idx] = false;
        bankStates[idx] = true;
        force = true;
    } else if (strcmp(action, "off") == 0) {
        pulseActive[idx] = false;
        bankStates[idx] = false;
        force = true;
    } else if (strcmp(action, "toggle") == 0) {
        pulseActive[idx] = false;
        bankStates[idx] = !bankStates[idx];
        if (idx == 1 && bankStates[1] && toneMode != TONE_OFF) stopTone(false);
        force = true;
    } else if (strncmp(action, "pulse:", 6) == 0) {
        long ms = atol(action + 6);
        if (ms < static_cast<long>(MIN_PULSE_MS) || ms > static_cast<long>(MAX_PULSE_MS)) {
            return -3;
        }
        if (idx == 1 && toneMode != TONE_OFF) stopTone(false);
        bankStates[idx] = true;
        pulseEndMs[idx] = millis() + static_cast<system_tick_t>(ms);
        pulseActive[idx] = true;
    } else {
        return -1;
    }

    applyRelayOutputs(force);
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
        activeCoilBank = -1;
        for (int i = 0; i < NUM_BANKS; i++) {
            latchQueued[i] = false;
            pulseActive[i] = false;
            bankStates[i] = false;
            lastLatchedStates[i] = false;
        }
        applyRelayOutputs(false);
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

void startBleAdvertising() {
    BleAdvertisingData advData;
    BleAdvertisingData scanRespData;
    // Split 128-bit UUID (advData: 21B) and Local Name (scanRespData: 21B) so neither exceeds the 31-byte BLE limit.
    advData.appendServiceUUID(serviceUuid);
    scanRespData.appendLocalName("StarBurst-Robotoner");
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

    // Scan I2C before initializing loop.
    i2cDevices = scanI2cBus();

    for (int i = 0; i < NUM_BANKS; i++) {
        pinMode(SET_PINS[i], OUTPUT);
        pinMode(UNSET_PINS[i], OUTPUT);
        digitalWrite(SET_PINS[i], LOW);
        digitalWrite(UNSET_PINS[i], LOW);
    }
    // Pulse both latching pairs to OFF (Not Open / No Short) on boot, then return coils to LOW.
    setTonePinsHighZ();
    applyRelayOutputs(true);
    sampleAnalogVoltages();
    toneThread = Thread("tone", toneWorker, nullptr, OS_THREAD_PRIORITY_DEFAULT, 1024);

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
    BLE.setDeviceName("StarBurst-Robotoner");
    BLE.onConnected(onBleConnected, nullptr);
    BLE.onDisconnected(onBleDisconnected, nullptr);
    BLE.addCharacteristic(commandChar);
    BLE.addCharacteristic(stateChar);
    BLE.addCharacteristic(deviceInfoChar);

    fuel.begin();
    refreshBatteryTelemetry();
    updateTelemetryJson();

    publishBleState();
    updateDeviceInfoChar();

    startBleAdvertising();

    bleReady = true;
    bleStateDirty = false;
    bleNeedsAdvertise = false;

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

    // Staggered sequential 100ms latching coil driver (one bank at a time to prevent 3.3V brownout).
    if (activeCoilBank != -1) {
        if (static_cast<int32_t>(now - activeCoilEndMs) >= 0) {
            digitalWrite(activeCoilPin, LOW);
            activeCoilBank = -1;
            nextLatchAllowedMs = now + 20;
        }
    } else if (static_cast<int32_t>(now - nextLatchAllowedMs) >= 0) {
        for (int i = 0; i < NUM_BANKS; i++) {
            if (latchQueued[i]) {
                latchQueued[i] = false;
                digitalWrite(SET_PINS[i], LOW);
                digitalWrite(UNSET_PINS[i], LOW);
                bool physicalSet = invertBank[i] ? !latchTarget[i] : latchTarget[i];
                activeCoilPin = physicalSet ? SET_PINS[i] : UNSET_PINS[i];
                digitalWrite(activeCoilPin, HIGH);
                activeCoilBank = i;
                activeCoilEndMs = now + LATCH_PULSE_MS;
                break;
            }
        }
    }

    bool changed = false;
    for (int i = 0; i < NUM_BANKS; i++) {
        if (pulseActive[i] && static_cast<int32_t>(now - pulseEndMs[i]) >= 0) {
            pulseActive[i] = false;
            bankStates[i] = false;
            changed = true;
        }
    }
    if (changed) {
        applyRelayOutputs(false);
    }

    if (pinTestActive && static_cast<int32_t>(now - pinTestEndMs) >= 0) {
        digitalWrite(pinTestPin, LOW);
        pinTestActive = false;
    }

    // Non-blocking cadence updater for pulsed 577 Hz and 800/1000 Hz warble tones.
    if (toneMode == TONE_PULSED && (now - lastToneStepMs) >= 250) {
        lastToneStepMs = now;
        toneStepHigh = !toneStepHigh;
        toneGateOn = toneStepHigh;
        activeToneHz = toneFreqHz;
    } else if (toneMode == TONE_WARBLE && (now - lastToneStepMs) >= 200) {
        lastToneStepMs = now;
        toneStepHigh = !toneStepHigh;
        activeToneHz = toneStepHigh ? 800 : 1000;
        toneGateOn = true;
    } else if (toneMode == TONE_WARBLE_577 && (now - lastToneStepMs) >= 200) {
        lastToneStepMs = now;
        toneStepHigh = !toneStepHigh;
        activeToneHz = toneStepHigh ? 577 : 720;
        toneGateOn = true;
    }

    // ~100 Hz intermittent-fault / shake-test watcher (paused while toning to avoid ADC noise in audio).
    static system_tick_t lastShakeMs = 0;
    if (toneMode == TONE_OFF && shakeTestActive && (now - lastShakeMs) >= 10) {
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
        publishBleState();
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
    static system_tick_t lastBleTelMs = 0;
    static int lastBlePct = -2;
    static uint8_t lastBleBatState = 255;
    static uint8_t lastBlePwrSrc = 255;
    static int lastBleCell = -2;
    if (now - lastBeatMs >= 2000) {
        lastBeatMs = now;
        // Pause ADC and I2C (FuelGauge) polling while toning so digital bus noise doesn't bleed into audio.
        if (toneMode == TONE_OFF) {
            refreshBatteryTelemetry();
            sampleAnalogVoltages();
        }
        if (Cellular.ready()) {
            CellularSignal sig = Cellular.RSSI();
            cellStrength = sig.getStrength();
            cellQuality = sig.getQuality();
        } else {
            cellStrength = -1.0;
            cellQuality = -1.0;
        }
        updateTelemetryJson();

        int curPct = (batteryPct >= 0.0) ? static_cast<int>(batteryPct + 0.5) : -1;
        int curCell = (cellStrength >= 0.0) ? static_cast<int>(cellStrength + 0.5) : -1;
        bool telChanged = (curPct != lastBlePct)
            || (batteryStateCode != lastBleBatState)
            || (powerSourceCode != lastBlePwrSrc)
            || (abs(curCell - lastBleCell) >= 5);
        if (bleReady && (telChanged || (BLE.connected() && (now - lastBleTelMs) >= 10000))) {
            lastBlePct = curPct;
            lastBleBatState = batteryStateCode;
            lastBlePwrSrc = powerSourceCode;
            lastBleCell = curCell;
            lastBleTelMs = now;
            bleStateDirty = true;
        }

        if (!cellularEnabled && (batteryPct >= 10.0 || batteryV >= 3.72 || batteryPct < 0.0)) {
            cellularEnabled = true;
            disconnectedSinceMs = now;
            Serial.println("ROBO battery recovered -> enabling LTE");
            Cellular.on();
            Particle.connect();
        }

        if (bleReady && !BLE.connected() && !BLE.advertising()) {
            startBleAdvertising();
        }

        Serial.printlnf("ROBO up=%d mask=%d i2c=%s cell=%d cloud=%d bat=%.1f%% %.2fV %s | %s",
            uptimeSec, relayMask, i2cDevices.c_str(),
            Cellular.ready() ? 1 : 0, Particle.connected() ? 1 : 0,
            batteryPct, batteryV, batteryState.c_str(), analogV.c_str());
    }
}
