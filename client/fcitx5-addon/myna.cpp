// The fcitx5 half of Myna's fcitx5 text input backend: types what the daemon
// sends into the focused input context, and tells it about focus. The daemon's
// half, and the protocol, are in myna-platform-linux/src/inject/fcitx5/.

#include <algorithm>
#include <cerrno>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <functional>
#include <memory>
#include <string>
#include <string_view>
#include <vector>

#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

#include <dbus_public.h>
#include <fcitx-utils/dbus/bus.h>
#include <fcitx-utils/dbus/servicewatcher.h>
#include <fcitx-utils/event.h>
#include <fcitx-utils/log.h>
#include <fcitx-utils/utf8.h>
#include <fcitx/addonfactory.h>
#include <fcitx/addoninstance.h>
#include <fcitx/addonmanager.h>
#include <fcitx/event.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputpanel.h>
#include <fcitx/instance.h>
#include <fcitx/surroundingtext.h>

namespace {

using namespace fcitx;

constexpr char DAEMON_NAME[] = "com.canonical.Myna.Dictation";
constexpr char SOCKET_NAME[] = "myna-fcitx5.sock";
constexpr uint32_t PROTOCOL = 1;
constexpr size_t MAX_FRAME = 1 << 20;
// How often a daemon that does not listen yet, or hung up, is tried again
// before it has asked for anything: one that refuses this addon always will.
constexpr int CONNECT_TRIES = 60;
constexpr uint64_t CONNECT_INTERVAL_USEC = 250000;

enum class Wrote : char { Yes = 0, Stale = 1, Secure = 2 };

void put32(std::string &out, uint32_t value) {
    for (int shift = 0; shift < 32; shift += 8) {
        out.push_back(static_cast<char>(value >> shift));
    }
}

uint32_t get32(std::string_view in) {
    uint32_t value = 0;
    for (int i = 0; i < 4; i++) {
        value |= static_cast<uint32_t>(static_cast<uint8_t>(in[i])) << (8 * i);
    }
    return value;
}

class Myna final : public AddonInstance {
public:
    explicit Myna(Instance *instance)
        : instance_(instance),
          bus_(instance->addonManager().addon("dbus", true)->call<IDBusModule::bus>()),
          watcher_(*bus_) {
        daemon_ = watcher_.watchService(
            DAEMON_NAME, [this](const std::string &, const std::string &,
                                const std::string &owner) {
                closing_.reset();
                retry_.reset();
                disconnect();
                if (!owner.empty()) {
                    tries_ = CONNECT_TRIES;
                    connect();
                }
            });
        on(EventType::InputContextFocusIn, &Myna::focusIn);
        on(EventType::InputContextFocusOut, &Myna::focusOut);
        on(EventType::InputContextDestroyed, &Myna::focusOut);
        on(EventType::InputContextCapabilityChanged, &Myna::fieldChanged);
        on(EventType::InputContextSurroundingTextUpdated, &Myna::fieldChanged);
    }

    ~Myna() override {
        disconnect();
    }

private:
    void on(EventType type, void (Myna::*handler)(InputContext *)) {
        handlers_.push_back(instance_->watchEvent(
            type, EventWatcherPhase::PostInputMethod, [this, handler](Event &event) {
                (this->*handler)(static_cast<InputContextEvent &>(event).inputContext());
            }));
    }

    // The daemon's runtime directory: the snap's own, or the session's for a
    // daemon run from the tree.
    void connect() {
        const char *run = std::getenv("XDG_RUNTIME_DIR");
        if (run == nullptr) {
            return;
        }
        for (const char *dir : {"/snap.myna/", "/"}) {
            auto path = std::string(run) + dir + SOCKET_NAME;
            sockaddr_un address{};
            address.sun_family = AF_UNIX;
            if (path.size() >= sizeof address.sun_path) {
                continue;
            }
            std::memcpy(address.sun_path, path.c_str(), path.size() + 1);
            int fd = ::socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC | SOCK_NONBLOCK, 0);
            if (fd < 0) {
                return;
            }
            if (::connect(fd, reinterpret_cast<sockaddr *>(&address), sizeof address) == 0) {
                fd_ = fd;
                break;
            }
            ::close(fd);
        }
        if (fd_ < 0) {
            connectLater();
            return;
        }
        io_ = instance_->eventLoop().addIOEvent(
            fd_, IOEventFlag::In, [this](EventSourceIO *, int, IOEventFlags) {
                receive();
                return true;
            });
        std::string hello;
        put32(hello, PROTOCOL);
        send('H', hello);
    }

    void connectLater() {
        if (--tries_ <= 0) {
            FCITX_WARN() << "Myna is running but takes no fcitx5 connection";
            return;
        }
        retry_ = instance_->eventLoop().addTimeEvent(
            CLOCK_MONOTONIC, now(CLOCK_MONOTONIC) + CONNECT_INTERVAL_USEC, 0,
            [this](EventSourceTime *, uint64_t) {
                closing_ = defer([this]() { connect(); });
                return true;
            });
    }

    // Runs `work` from the event loop, so an event source can be replaced by
    // what its own callback started.
    std::unique_ptr<EventSource> defer(std::function<void()> work) {
        return instance_->eventLoop().addDeferEvent([work](EventSource *) {
            work();
            return true;
        });
    }

    void disconnect() {
        release();
        io_.reset();
        if (fd_ >= 0) {
            ::close(fd_);
            fd_ = -1;
        }
        in_.clear();
    }

    void send(char tag, std::string_view payload) {
        if (fd_ < 0) {
            return;
        }
        std::string frame;
        put32(frame, static_cast<uint32_t>(payload.size() + 1));
        frame.push_back(tag);
        frame.append(payload);
        // A daemon that stopped reading is as good as gone. Closed from the
        // event loop, as a caller may still be using the connection.
        if (::send(fd_, frame.data(), frame.size(), MSG_NOSIGNAL) !=
            static_cast<ssize_t>(frame.size())) {
            ::shutdown(fd_, SHUT_RDWR);
        }
    }

    void hangUp() {
        io_->setEnabled(false);
        closing_ = defer([this]() {
            disconnect();
            connectLater();
        });
    }

    void receive() {
        char buffer[4096];
        auto n = ::recv(fd_, buffer, sizeof buffer, 0);
        if (n < 0 && (errno == EAGAIN || errno == EINTR)) {
            return;
        }
        if (n <= 0) {
            hangUp();
            return;
        }
        in_.append(buffer, n);
        while (in_.size() >= 4) {
            auto length = get32(in_);
            if (length == 0 || length > MAX_FRAME) {
                hangUp();
                return;
            }
            if (in_.size() < 4 + length) {
                return;
            }
            auto frame = in_.substr(4, length);
            in_.erase(0, 4 + length);
            handle(frame[0], std::string_view(frame).substr(1));
        }
    }

    void handle(char tag, std::string_view payload) {
        tries_ = CONNECT_TRIES;
        switch (tag) {
        case 'A':
            acquire();
            send('D', {});
            break;
        case 'C':
        case 'P': {
            if (payload.size() < 4) {
                return;
            }
            auto epoch = get32(payload);
            std::string text(payload.substr(4));
            send('K', std::string(1, static_cast<char>(write(tag, epoch, text))));
            break;
        }
        case 'R':
            release();
            send('D', {});
            break;
        default:
            break;
        }
    }

    // Says what is focused now: whatever the daemon reads before the answer is
    // the state it acquires.
    void acquire() {
        release();
        acquired_ = true;
        if (auto *ic = instance_->lastFocusedInputContext()) {
            focusIn(ic);
        } else {
            send('N', {});
        }
    }

    void release() {
        showPreedit({});
        acquired_ = false;
        target_.unwatch();
    }

    void focusIn(InputContext *ic) {
        if (!acquired_ || ic == nullptr) {
            return;
        }
        target_ = ic->watch();
        std::string payload;
        put32(payload, ++epoch_);
        payload.append(flags(ic));
        for (auto byte : ic->uuid()) {
            payload.push_back(static_cast<char>(byte));
        }
        payload.append(ic->program());
        send('I', payload);
        fieldChanged(ic);
    }

    void focusOut(InputContext *ic) {
        if (!acquired_ || ic == nullptr || target_.get() != ic) {
            return;
        }
        shown_.clear();
        target_.unwatch();
        std::string payload;
        put32(payload, ++epoch_);
        send('O', payload);
    }

    void fieldChanged(InputContext *ic) {
        if (!acquired_ || ic == nullptr || target_.get() != ic) {
            return;
        }
        send('F', flags(ic) + beforeCursor(ic));
    }

    static std::string flags(InputContext *ic) {
        auto has = ic->capabilityFlags();
        return {static_cast<char>(secure(ic)),
                static_cast<char>(has.test(CapabilityFlag::Terminal)),
                static_cast<char>(has.test(CapabilityFlag::Multiline))};
    }

    static bool secure(InputContext *ic) {
        return ic->capabilityFlags().test(CapabilityFlag::Password);
    }

    // Only the one character Myna's spacing needs, never the field's text.
    static std::string beforeCursor(InputContext *ic) {
        const auto &surrounding = ic->surroundingText();
        if (secure(ic) || !ic->capabilityFlags().test(CapabilityFlag::SurroundingText) ||
            !surrounding.isValid()) {
            return {};
        }
        const auto &text = surrounding.text();
        auto at = std::min(surrounding.cursor(), surrounding.anchor());
        if (at == 0 || utf8::lengthValidated(text) == utf8::INVALID_LENGTH ||
            at > utf8::length(text)) {
            return {};
        }
        auto begin = utf8::nextNChar(text.begin(), at - 1);
        return std::string(begin, utf8::nextChar(begin));
    }

    Wrote write(char tag, uint32_t epoch, const std::string &text) {
        auto *ic = target_.get();
        if (ic == nullptr || !ic->hasFocus() || epoch != epoch_) {
            return Wrote::Stale;
        }
        if (secure(ic)) {
            showPreedit({});
            return Wrote::Secure;
        }
        if (tag == 'P') {
            showPreedit(text);
        } else {
            ic->commitString(text);
        }
        return Wrote::Yes;
    }

    // The preedit is one region shared with the user's input method: whatever
    // that is composing stays, and Myna clears only what it showed.
    void showPreedit(const std::string &text) {
        auto *ic = target_.get();
        if (ic == nullptr) {
            shown_.clear();
            return;
        }
        auto current = ic->inputPanel().clientPreedit().toString();
        if (current != shown_ || (text.empty() && shown_.empty())) {
            shown_.clear();
            if (!current.empty() || text.empty()) {
                return;
            }
        }
        if (!ic->capabilityFlags().test(CapabilityFlag::Preedit)) {
            return;
        }
        Text preedit;
        if (!text.empty()) {
            // DontCommit: focus leaving discards it, never types it.
            preedit.append(text, {TextFormatFlag::Underline, TextFormatFlag::DontCommit});
            preedit.setCursor(static_cast<int>(text.size()));
        }
        ic->inputPanel().setClientPreedit(preedit);
        ic->updatePreedit();
        shown_ = text;
    }

    Instance *instance_;
    dbus::Bus *bus_;
    dbus::ServiceWatcher watcher_;
    std::unique_ptr<dbus::ServiceWatcherEntry> daemon_;
    std::vector<std::unique_ptr<HandlerTableEntry<EventHandler>>> handlers_;
    int fd_ = -1;
    int tries_ = 0;
    std::unique_ptr<EventSourceIO> io_;
    std::unique_ptr<EventSourceTime> retry_;
    std::unique_ptr<EventSource> closing_;
    std::string in_;
    // Focus is reported, and text taken, only between an acquire and its
    // release.
    bool acquired_ = false;
    TrackableObjectReference<InputContext> target_;
    // Counts focus changes. A write names the last one the daemon read, so
    // text sent before it knew that focus moved is refused.
    uint32_t epoch_ = 0;
    std::string shown_;
};

class MynaFactory final : public AddonFactory {
    AddonInstance *create(AddonManager *manager) override {
        return new Myna(manager->instance());
    }
};

} // namespace

#ifdef FCITX_ADDON_FACTORY_V2
FCITX_ADDON_FACTORY_V2(myna, MynaFactory)
#else
FCITX_ADDON_FACTORY(MynaFactory)
#endif
