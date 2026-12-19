// C interface to bambu_networking.dll, the network plugin of Bambu Studio.
//
// Adapted from bambuprint (UI-Hater/bambuprint), which does the same on Linux.
//
// The functions of the plugin take and return C++ objects, so only C++ built with the same
// library (MSVC) can call them. This file loads the plugin, looks up its functions and offers
// a small extern "C" interface to Rust. Every callback of the plugin only puts an event into
// a queue that Rust empties with bp_poll_event, so Rust never runs on a thread of the plugin.
// No C++ exception reaches Rust.
//
// Memory: since Visual Studio 2015 the static and the shared C runtime both allocate from the
// heap of the process, so strings made here may be freed by the plugin and the other way round.

#include "bambu_abi.hpp"

#define WIN32_LEAN_AND_MEAN
#include <windows.h>

#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <mutex>
#include <thread>

namespace {

HMODULE     g_module = nullptr;
std::string g_load_error;

char* dup(const std::string& s)
{
    char* p = static_cast<char*>(std::malloc(s.size() + 1));
    if (p) {
        std::memcpy(p, s.data(), s.size());
        p[s.size()] = '\0';
    }
    return p;
}

std::string str(const char* s) { return s ? std::string(s) : std::string(); }

std::wstring wide(const char* utf8)
{
    int n = MultiByteToWideChar(CP_UTF8, 0, utf8, -1, nullptr, 0);
    std::wstring out(n > 0 ? n : 0, L'\0');
    if (n > 0) MultiByteToWideChar(CP_UTF8, 0, utf8, -1, &out[0], n);
    return out;
}

template <typename T>
T sym(const char* name)
{
    if (!g_module) return nullptr;
    std::string full = std::string("bambu_network_") + name;
    return reinterpret_cast<T>(GetProcAddress(g_module, full.c_str()));
}

} // namespace

extern "C" {

// Kinds of events delivered through bp_poll_event.
enum {
    BP_EV_SERVER_CONNECTED  = 1,  // a = return code, b = reason code
    BP_EV_PRINTER_CONNECTED = 2,  // s1 = dev id, "tunnel/" in front for the cloud tunnel
    BP_EV_MESSAGE           = 3,  // s1 = dev id, s2 = json payload
    BP_EV_HTTP_ERROR        = 6,  // a = http code, s1 = body
    BP_EV_SUBSCRIBE_FAILURE = 7,  // s1 = topic
    BP_EV_PRINT_STATUS      = 9,  // a = stage, b = code, s1 = info
    BP_EV_PRINT_WAIT        = 10, // a = status, s1 = job info json
};

struct bp_event {
    int   kind;
    int   a;
    int   b;
    char* s1;
    char* s2;
};

struct bp_print_params {
    const char* dev_id;
    const char* task_name;
    const char* project_name;
    const char* preset_name;
    const char* filename;
    const char* config_filename;
    int         plate_index;
    const char* ams_mapping;
    const char* ams_mapping2;
    const char* ams_mapping_info;
    const char* nozzles_info;
    const char* connection_type;
    const char* print_type;
    const char* dev_name;
    const char* task_bed_type;
    bool        task_bed_leveling;
    bool        task_flow_cali;
    bool        task_vibration_cali;
    bool        task_layer_inspect;
    bool        task_record_timelapse;
    bool        task_use_ams;
    int         auto_bed_leveling;
    int         auto_flow_cali;
    int         auto_offset_cali;
};

} // extern "C"

struct QueuedEvent {
    int         kind;
    int         a, b;
    std::string s1, s2;
};

struct bp_agent {
    void*       agent = nullptr;
    std::string country_code;

    std::mutex              mu;
    std::condition_variable cv;
    std::deque<QueuedEvent> events;

    std::atomic<bool> cancel{false};

    // Stands in for the window thread of Bambu Studio: the plugin hands work to
    // queue_on_main and expects it to run later, in order, on one thread.
    std::mutex                        main_mu;
    std::condition_variable           main_cv;
    std::deque<std::function<void()>> main_queue;
    bool                              main_stop = false;
    std::thread                       main_thread;

    void push(int kind, int a, int b, std::string s1 = {}, std::string s2 = {})
    {
        {
            std::lock_guard<std::mutex> lk(mu);
            // a chatty printer can flood the queue if nobody reads it; keep the newest
            if (events.size() >= 20000) events.pop_front();
            events.push_back(QueuedEvent{kind, a, b, std::move(s1), std::move(s2)});
        }
        cv.notify_one();
    }

    void run_main_loop()
    {
        for (;;) {
            std::function<void()> fn;
            {
                std::unique_lock<std::mutex> lk(main_mu);
                main_cv.wait(lk, [&] { return main_stop || !main_queue.empty(); });
                if (main_queue.empty()) return;
                fn = std::move(main_queue.front());
                main_queue.pop_front();
            }
            try {
                if (fn) fn();
            } catch (...) {
            }
        }
    }
};

extern "C" {

// Loads the plugin from a UTF-8 path. Returns 0 on success; bp_load_error() explains a failure.
int bp_load(const char* path)
{
    if (g_module) return 0;
    // the plugin finds the DLLs it needs in its own folder
    g_module = LoadLibraryExW(wide(path).c_str(), nullptr, LOAD_WITH_ALTERED_SEARCH_PATH);
    if (!g_module) {
        g_load_error = "LoadLibrary failed, error " + std::to_string(GetLastError());
        return -1;
    }
    // The plugin prints notes to stdout through the shared C runtime (ucrtbase), whose
    // descriptor 1 was set up before the window could move it. stdout carries the replies
    // to the window, so its notes go to stderr instead.
    if (HMODULE ucrt = GetModuleHandleW(L"ucrtbase.dll")) {
        using dup2_fn = int (*)(int, int);
        if (auto dup2 = reinterpret_cast<dup2_fn>(GetProcAddress(ucrt, "_dup2"))) dup2(2, 1);
    }
    const char* required[] = {"get_version", "create_agent", "destroy_agent", "start", "start_print", "get_user_print_info"};
    for (const char* name : required) {
        if (!sym<void*>(name)) {
            g_load_error = std::string("the plugin has no function bambu_network_") + name;
            FreeLibrary(g_module);
            g_module = nullptr;
            return -1;
        }
    }
    return 0;
}

char* bp_load_error(void) { return dup(g_load_error); }

const char* bp_abi_version(void) { return BAMBU_PLUGIN_ABI_VERSION; }

void bp_free(void* p) { std::free(p); }

char* bp_plugin_version(void)
{
    auto f = sym<bambu_fn::get_version>("get_version");
    if (!f) return nullptr;
    try {
        return dup(f());
    } catch (...) {
        return nullptr;
    }
}

bp_agent* bp_agent_create(const char* log_dir)
{
    auto f = sym<bambu_fn::create_agent>("create_agent");
    if (!f) return nullptr;
    try {
        void* a = f(str(log_dir));
        if (!a) return nullptr;
        auto* h = new bp_agent();
        h->agent = a;
        h->main_thread = std::thread([h] { h->run_main_loop(); });
        return h;
    } catch (...) {
        return nullptr;
    }
}

#define CALL_INT(name, type, ...)                         \
    do {                                                  \
        auto f = sym<bambu_fn::type>(name);               \
        if (!f || !h) return -1000;                       \
        try {                                             \
            return f(h->agent, __VA_ARGS__);              \
        } catch (...) {                                   \
            return -1001;                                 \
        }                                                 \
    } while (0)

#define CALL_INT0(name, type)                             \
    do {                                                  \
        auto f = sym<bambu_fn::type>(name);               \
        if (!f || !h) return -1000;                       \
        try {                                             \
            return f(h->agent);                           \
        } catch (...) {                                   \
            return -1001;                                 \
        }                                                 \
    } while (0)

int bp_set_config_dir(bp_agent* h, const char* dir) { CALL_INT("set_config_dir", set_config_dir, str(dir)); }
int bp_init_log(bp_agent* h) { CALL_INT0("init_log", init_log); }
int bp_set_cert_file(bp_agent* h, const char* folder, const char* name) { CALL_INT("set_cert_file", set_cert_file, str(folder), str(name)); }
int bp_start(bp_agent* h) { CALL_INT0("start", start); }
int bp_connect_server(bp_agent* h) { CALL_INT0("connect_server", connect_server); }
// Fetches the certificate the plugin signs print jobs with ("update_cert" in the plugin,
// check_cert in Bambu Studio). A synchronous cloud call of up to ten seconds.
int bp_update_cert(bp_agent* h) { CALL_INT0("update_cert", update_cert); }

// Installs the certificate for one printer, as Bambu Studio does when a printer connects.
int bp_install_device_cert(bp_agent* h, const char* dev_id, int lan_only)
{
    auto f = sym<bambu_fn::install_device_cert>("install_device_cert");
    if (!f || !h) return -1000;
    try {
        f(h->agent, str(dev_id), lan_only != 0);
        return 0;
    } catch (...) {
        return -1001;
    }
}
int bp_set_user_selected_machine(bp_agent* h, const char* dev_id) { CALL_INT("set_user_selected_machine", set_user_selected_machine, str(dev_id)); }
int bp_send_message(bp_agent* h, const char* dev_id, const char* json, int qos, int flag) { CALL_INT("send_message", send_message, str(dev_id), str(json), qos, flag); }

int bp_set_country_code(bp_agent* h, const char* code)
{
    if (h) h->country_code = str(code);
    CALL_INT("set_country_code", set_country_code, str(code));
}

int bp_add_subscribe(bp_agent* h, const char* dev_id)
{
    std::vector<std::string> list{str(dev_id)};
    CALL_INT("add_subscribe", add_subscribe, list);
}

int bp_set_extra_http_header(bp_agent* h, const char* const* keys, const char* const* vals, size_t n)
{
    std::map<std::string, std::string> m;
    for (size_t i = 0; i < n; ++i) m[str(keys[i])] = str(vals[i]);
    CALL_INT("set_extra_http_header", set_extra_http_header, m);
}

void bp_enable_multi_machine(bp_agent* h, bool enable)
{
    auto f = sym<bambu_fn::enable_multi_machine>("enable_multi_machine");
    if (!f || !h) return;
    try {
        f(h->agent, enable);
    } catch (...) {
    }
}

bool bp_is_server_connected(bp_agent* h)
{
    auto f = sym<bambu_fn::is_server_connected>("is_server_connected");
    if (!f || !h) return false;
    try {
        return f(h->agent);
    } catch (...) {
        return false;
    }
}

bool bp_is_user_login(bp_agent* h)
{
    auto f = sym<bambu_fn::is_user_login>("is_user_login");
    if (!f || !h) return false;
    try {
        return f(h->agent);
    } catch (...) {
        return false;
    }
}

char* bp_get_user_name(bp_agent* h)
{
    // the plugin spells it this way
    auto f = sym<bambu_fn::get_user_string>("get_user_nickanme");
    if (!f || !h) return nullptr;
    try {
        return dup(f(h->agent));
    } catch (...) {
        return nullptr;
    }
}

int bp_get_user_print_info(bp_agent* h, unsigned* http_code, char** body)
{
    auto f = sym<bambu_fn::get_user_print_info>("get_user_print_info");
    if (!f || !h) return -1000;
    try {
        unsigned    code = 0;
        std::string b;
        int         ret = f(h->agent, &code, &b);
        if (http_code) *http_code = code;
        if (body) *body = dup(b);
        return ret;
    } catch (...) {
        return -1001;
    }
}

// Registers the callbacks. Each one only puts an event into the queue.
int bp_install_callbacks(bp_agent* h)
{
    if (!h) return -1000;
    try {
        if (auto f = sym<bambu_fn::set_queue_on_main_fn>("set_queue_on_main_fn"))
            f(h->agent, [h](std::function<void()> fn) {
                {
                    std::lock_guard<std::mutex> lk(h->main_mu);
                    if (h->main_stop) return;
                    h->main_queue.push_back(std::move(fn));
                }
                h->main_cv.notify_one();
            });
        if (auto f = sym<bambu_fn::set_get_country_code_fn>("set_get_country_code_fn"))
            f(h->agent, [h]() { return h->country_code; });
        if (auto f = sym<bambu_fn::set_on_server_connected_fn>("set_on_server_connected_fn"))
            f(h->agent, [h](int rc, int reason) { h->push(BP_EV_SERVER_CONNECTED, rc, reason); });
        if (auto f = sym<bambu_fn::set_on_printer_connected_fn>("set_on_printer_connected_fn"))
            f(h->agent, [h](std::string dev) { h->push(BP_EV_PRINTER_CONNECTED, 0, 0, std::move(dev)); });
        if (auto f = sym<bambu_fn::set_on_message_fn>("set_on_message_fn"))
            f(h->agent, [h](std::string dev, std::string msg) { h->push(BP_EV_MESSAGE, 0, 0, std::move(dev), std::move(msg)); });
        if (auto f = sym<bambu_fn::set_on_message_fn>("set_on_user_message_fn"))
            f(h->agent, [](std::string, std::string) {});
        if (auto f = sym<bambu_fn::set_on_local_connect_fn>("set_on_local_connect_fn"))
            f(h->agent, [](int, std::string, std::string) {});
        if (auto f = sym<bambu_fn::set_on_message_fn>("set_on_local_message_fn"))
            f(h->agent, [](std::string, std::string) {});
        if (auto f = sym<bambu_fn::set_on_http_error_fn>("set_on_http_error_fn"))
            f(h->agent, [h](unsigned code, std::string body) { h->push(BP_EV_HTTP_ERROR, (int) code, 0, std::move(body)); });
        if (auto f = sym<bambu_fn::set_on_subscribe_failure_fn>("set_on_subscribe_failure_fn"))
            f(h->agent, [h](std::string topic) { h->push(BP_EV_SUBSCRIBE_FAILURE, 0, 0, std::move(topic)); });
        if (auto f = sym<bambu_fn::set_on_user_login_fn>("set_on_user_login_fn"))
            f(h->agent, [](int, bool) {});
        if (auto f = sym<bambu_fn::set_server_callback>("set_server_callback"))
            f(h->agent, [](std::string, int) {});
        if (auto f = sym<bambu_fn::set_on_ssdp_msg_fn>("set_on_ssdp_msg_fn"))
            f(h->agent, [](std::string) {});
        return 0;
    } catch (...) {
        return -1001;
    }
}

// Waits up to timeout_ms for an event. Returns 1 and fills *out if one arrived, 0 otherwise.
// The texts in *out are freed with bp_event_free.
int bp_poll_event(bp_agent* h, int timeout_ms, bp_event* out)
{
    if (!h || !out) return 0;
    std::unique_lock<std::mutex> lk(h->mu);
    if (!h->cv.wait_for(lk, std::chrono::milliseconds(timeout_ms), [&] { return !h->events.empty(); })) return 0;
    QueuedEvent ev = std::move(h->events.front());
    h->events.pop_front();
    lk.unlock();
    out->kind = ev.kind;
    out->a    = ev.a;
    out->b    = ev.b;
    out->s1   = dup(ev.s1);
    out->s2   = dup(ev.s2);
    return 1;
}

void bp_event_free(bp_event* ev)
{
    if (!ev) return;
    std::free(ev->s1);
    std::free(ev->s2);
    ev->s1 = ev->s2 = nullptr;
}

void bp_request_cancel(bp_agent* h, bool cancel)
{
    if (h) h->cancel = cancel;
}

// Blocks until the print job is sent or has failed. Progress arrives as BP_EV_PRINT_STATUS and
// BP_EV_PRINT_WAIT events; bp_request_cancel stops it.
int bp_start_print(bp_agent* h, const bp_print_params* p)
{
    auto f = sym<bambu_fn::start_print>("start_print");
    if (!f || !h || !p) return -1000;
    try {
        BBL::PrintParams params{};
        params.dev_id                      = str(p->dev_id);
        params.task_name                   = str(p->task_name);
        params.project_name                = str(p->project_name);
        params.preset_name                 = str(p->preset_name);
        params.filename                    = str(p->filename);
        params.config_filename             = str(p->config_filename);
        params.plate_index                 = p->plate_index;
        params.ams_mapping                 = str(p->ams_mapping);
        params.ams_mapping2                = str(p->ams_mapping2);
        params.ams_mapping_info            = str(p->ams_mapping_info);
        params.nozzles_info                = str(p->nozzles_info);
        params.connection_type             = str(p->connection_type);
        params.print_type                  = str(p->print_type);
        params.dev_name                    = str(p->dev_name);
        params.task_bed_type               = str(p->task_bed_type);
        params.username                    = "bblp";
        params.use_ssl_for_ftp             = false;
        params.use_ssl_for_mqtt            = false;
        params.task_bed_leveling           = p->task_bed_leveling;
        params.task_flow_cali              = p->task_flow_cali;
        params.task_vibration_cali         = p->task_vibration_cali;
        params.task_layer_inspect          = p->task_layer_inspect;
        params.task_record_timelapse       = p->task_record_timelapse;
        params.task_timelapse_use_internal = false;
        params.task_use_ams                = p->task_use_ams;
        params.auto_bed_leveling           = p->auto_bed_leveling;
        params.auto_flow_cali              = p->auto_flow_cali;
        params.auto_offset_cali            = p->auto_offset_cali;
        params.extruder_cali_manual_mode   = -1;
        params.task_ext_change_assist      = false;
        params.try_emmc_print              = false;
        params.comments                    = "no_ip";

        h->cancel = false;
        auto update_fn = [h](int stage, int code, std::string info) { h->push(BP_EV_PRINT_STATUS, stage, code, std::move(info)); };
        auto cancel_fn = [h]() { return h->cancel.load(); };
        auto wait_fn   = [h](int status, std::string job_info) {
            h->push(BP_EV_PRINT_WAIT, status, 0, std::move(job_info));
            return true;
        };
        return f(h->agent, params, update_fn, cancel_fn, wait_fn);
    } catch (...) {
        return -1001;
    }
}

} // extern "C"
