// C ABI over the real MessageTransfer.cpp with a fake Bluetooth controller.
// Everything the stock badge does on the radio becomes an event for Rust.

#include "cdc_msg/src/MessageTransfer.cpp"

#include <deque>
#include <string>
#include <vector>

extern "C" void feedback_report(feedback_service_t, feedback_op_t, feedback_result_t) {}
extern "C" void feedback_report_detail(feedback_service_t, feedback_op_t, feedback_result_t,
                                       const char*) {}
extern "C" void log_write(log_level_t, const char*, const char*, ...) {}

namespace cdc::core {
EventBus& EventBus::instance() {
    static EventBus bus;
    return bus;
}
bool EventBus::publish(EventType, uint32_t) { return true; }
}  // namespace cdc::core

using cdc::hal::BleUuid;
using cdc::hal::GattServiceDef;
using cdc::hal::IBluetoothController;
using cdc::msg::MessageTransfer;

namespace {

enum Kind : uint8_t {
    kNotify, kWrite, kConnect, kCancelConnect, kDiscover, kSecure, kDisconnect, kCommit, kForget,
};

struct Event {
    uint8_t kind;
    uint16_t conn;
    uint16_t attr;
    std::vector<uint8_t> data;
};

struct Link {
    bool active, central, known, encrypted;
    uint16_t mtu;
};

constexpr uint16_t kCtrl = 0x10, kStatus = 0x12, kData = 0x14;

std::deque<Event> g_events;
std::vector<uint8_t> g_delivered;
bool g_deliverOk = true;
uint8_t g_peer[6];
bool g_peerKnown = false;

class Ble : public IBluetoothController {
public:
    Link links[8] = {};
    cdc::hal::GattWriteCallback ctrl, data;
    ConnectionCallback onConnect;
    DisconnectionCallback onDisconnect;
    ServiceDiscoveryCallback onDiscovered;
    NotificationCallback onNotify;
    EncChangeCallback onEnc;

    void push(Kind k, uint16_t conn, uint16_t attr = 0, const uint8_t* d = nullptr, size_t n = 0) {
        g_events.push_back({k, conn, attr, std::vector<uint8_t>(d, d + n)});
    }
    bool live(uint16_t c) const { return c < 8 && links[c].active; }

    bool init() override { return true; }
    bool start() override { return true; }
    void stop() override {}
    cdc::core::ServiceState getState() const override { return cdc::core::ServiceState::STARTED; }
    const char* getName() const override { return "ble"; }
    bool enable() override { return true; }
    void disable() override {}
    bool isEnabled() const override { return true; }
    bool getMacAddress(uint8_t* mac) const override { std::memset(mac, 0x77, 6); return true; }
    void setDeviceName(const char*) override {}
    const char* getDeviceName() const override { return "Stock"; }
    bool isConnected() const override { return false; }
    void disconnect() override {}
    int8_t getRssi() const override { return 0; }
    bool addAdvertisingUuid(const BleUuid&) override { return true; }

    bool registerGattService(const GattServiceDef& svc, bool) override {
        for (uint8_t i = 0; i < svc.numCharacteristics; ++i) {
            const auto& c = svc.characteristics[i];
            if (c.uuid == BleUuid::from128(cdc::msg::kMsgControlUuid)) ctrl = c.onWrite;
            if (c.uuid == BleUuid::from128(cdc::msg::kMsgDataUuid)) data = c.onWrite;
            if (c.valueHandle) *c.valueHandle = kStatus;
        }
        return true;
    }
    bool sendNotification(uint16_t c, uint16_t attr, const uint8_t* d, uint16_t n) override {
        push(kNotify, c, attr, d, n);
        return true;
    }
    uint16_t getMtu(uint16_t c) const override { return live(c) ? links[c].mtu : 20; }
    bool connect(const uint8_t*, uint8_t, uint32_t, bool) override { push(kConnect, 0xFFFF); return true; }
    void cancelConnect() override { push(kCancelConnect, 0xFFFF); }
    bool discoverServiceByUuid(uint16_t c, const BleUuid&) override { push(kDiscover, c); return true; }
    bool enableNotifications(uint16_t, uint16_t) override { return true; }
    bool writeCharacteristic(uint16_t c, uint16_t attr, const uint8_t* d, uint16_t n, bool) override {
        push(kWrite, c, attr, d, n);
        return true;
    }
    void disconnectHandle(uint16_t c) override { push(kDisconnect, c); }
    bool initiateSecurity(uint16_t c) override { push(kSecure, c); return true; }
    bool setBadgePairing(uint16_t c) override { return live(c); }

    static void name(char* out, size_t n) { if (out && n) std::snprintf(out, n, "Known"); }
    bool isKnownBadgeLink(uint16_t c, char* out, size_t n) const override {
        if (!live(c) || !links[c].known || !links[c].encrypted) return false;
        name(out, n);
        return true;
    }
    bool isKnownBadge(const uint8_t*, uint8_t, char* out, size_t n) const override {
        if (g_peerKnown) name(out, n);
        return g_peerKnown;
    }
    bool commitKnownBadge(const uint8_t*, uint8_t, const char*, int64_t) override {
        push(kCommit, 0);
        return true;
    }
    void forgetKnownBadge(const uint8_t*, uint8_t) override { push(kForget, 0); }
    uint8_t getScanResults(cdc::hal::BleScanResult*, uint8_t) override { return 0; }
    bool isCentralLinkTo(uint16_t c, const uint8_t*, uint8_t) const override {
        return live(c) && links[c].central;
    }
    bool getPeerIdAddr(uint16_t c, uint8_t addr[6], uint8_t* type) const override {
        if (!live(c)) return false;
        std::memcpy(addr, g_peer, 6);
        *type = 0;
        return true;
    }

    ListenerToken addConnectionCallback(ConnectionCallback cb) override { onConnect = cb; return 1; }
    ListenerToken addDisconnectionCallback(DisconnectionCallback cb) override { onDisconnect = cb; return 1; }
    ListenerToken addServiceDiscoveryCallback(ServiceDiscoveryCallback cb) override { onDiscovered = cb; return 1; }
    ListenerToken addNotificationCallback(NotificationCallback cb) override { onNotify = cb; return 1; }
    ListenerToken addEncryptionChangeCallback(EncChangeCallback cb) override { onEnc = cb; return 1; }
};

Ble g_ble;

}  // namespace

cdc::hal::IBluetoothController* cdc::hal::getBluetoothControllerInstance() { return &g_ble; }
cdc::hal::IRtc* cdc::hal::getRtcInstance() { return nullptr; }

extern "C" {

void stock_init() {
    auto& m = MessageTransfer::instance();
    m.init();
    m.start();
    m.registerHandler("text/vcard", "card",
        [](const uint8_t* d, uint32_t n, const char*, const char*) {
            g_delivered.assign(d, d + n);
            return g_deliverOk;
        },
        [](uint32_t n) { return n <= 768; });
}

/// Ends every transfer and makes the peer a stranger.
void stock_reset(const uint8_t peer[6], bool known, bool deliverOk) {
    for (uint16_t c = 0; c < 8; ++c) {
        if (!g_ble.links[c].active) continue;
        g_ble.links[c].active = false;
        g_ble.onDisconnect(c, 0x13);
    }
    MessageTransfer::instance().cancelSend();
    MessageTransfer::instance().tick(0);
    g_events.clear();
    g_delivered.clear();
    std::memcpy(g_peer, peer, 6);
    g_peerKnown = known;
    g_deliverOk = deliverOk;
}

void stock_tick(uint64_t nowMs) {
    g_nowUs = static_cast<int64_t>(nowMs) * 1000;
    MessageTransfer::instance().tick(0);
}

void stock_connected(uint16_t c, bool central, uint16_t mtu) {
    g_ble.links[c] = {true, central, g_peerKnown, false, mtu};
    g_ble.onConnect(c);
}

void stock_disconnected(uint16_t c) {
    if (!g_ble.live(c)) return;
    g_ble.links[c].active = false;
    g_ble.onDisconnect(c, 0x13);
}

void stock_discovered(uint16_t c) {
    static cdc::hal::IBluetoothController::DiscoveredService svc{};
    svc.uuid = BleUuid::from128(cdc::msg::kMsgServiceUuid);
    svc.numCharacteristics = 3;
    svc.characteristics[0].uuid = BleUuid::from128(cdc::msg::kMsgControlUuid);
    svc.characteristics[0].valueHandle = kCtrl;
    svc.characteristics[1].uuid = BleUuid::from128(cdc::msg::kMsgStatusUuid);
    svc.characteristics[1].valueHandle = kStatus;
    svc.characteristics[2].uuid = BleUuid::from128(cdc::msg::kMsgDataUuid);
    svc.characteristics[2].valueHandle = kData;
    g_ble.onDiscovered(c, &svc, true);
}

void stock_encrypted(uint16_t c, bool ok) {
    g_ble.links[c].encrypted = ok;
    g_ble.onEnc(c, ok ? 0 : 1);
}

void stock_written(uint16_t c, bool data, const uint8_t* d, uint16_t n) {
    (data ? g_ble.data : g_ble.ctrl)(c, 0, d, n);
}

void stock_notified(uint16_t c, const uint8_t* d, uint16_t n) { g_ble.onNotify(c, kStatus, d, n); }

bool stock_send(const uint8_t* d, uint32_t n) {
    return MessageTransfer::instance().sendTo(g_peer, 0, "text/vcard", d, n);
}

bool stock_consent_pending() { return MessageTransfer::instance().hasPendingConsent(); }
bool stock_respond(bool accept) { return MessageTransfer::instance().respondConsent(accept); }
void stock_cancel() { MessageTransfer::instance().cancelSend(); }

/// 0 idle, 1 pending, 2 done, 3 + reason when failed.
uint8_t stock_send_outcome() {
    const auto o = MessageTransfer::instance().sendOutcome();
    using S = MessageTransfer::SendOutcome::State;
    if (o.state == S::Failed) return 3 + static_cast<uint8_t>(o.reason);
    return static_cast<uint8_t>(o.state);
}

size_t stock_delivered(uint8_t* out, size_t cap) {
    const size_t n = std::min(cap, g_delivered.size());
    std::memcpy(out, g_delivered.data(), n);
    return n;
}

/// Takes the oldest event. \return false if there is none.
bool stock_event(uint8_t* kind, uint16_t* conn, bool* data, uint8_t* out, uint16_t* len) {
    if (g_events.empty()) return false;
    const Event e = std::move(g_events.front());
    g_events.pop_front();
    *kind = e.kind;
    *conn = e.conn;
    *data = e.attr == kData;
    *len = static_cast<uint16_t>(e.data.size());
    std::memcpy(out, e.data.data(), e.data.size());
    return true;
}

}  // extern "C"
