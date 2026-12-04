// qqbridge 的 N-API bootstrap（DLL）。
//
// 职责只有一件：在宿主（QQ 的 Electron 主进程）里拿到 `napi_env`，据此把 hook.js 拉起来。
// 拿 env 的时机、跑脚本的方式，就是 0.4 排第一的风险点，所以先在靶场里验。
//
// 刻意**不链接 node.lib、不包含 node_api.h**：napi_* 全部按符号名从宿主模块动态解析。
// 理由有两个：
//   1. 同一份 DLL 要能进任意宿主（靶场是 electron.exe，将来是 QQ.exe），链接期绑死导入库
//      就把构建机和宿主版本绑在一起了；
//   2. 构建机不需要 Node 头文件 / 导入库，`native/` 目录能独立构建。
// 代价是所有 N-API 调用都得自己声明签名——只声明这里真正用到的这几个，签名照 node_api.h。

#include <windows.h>
#include <cstdint>
#include <cstdio>
#include <string>

namespace {

// ---- N-API 最小声明（签名与 node_api.h 一致）----
struct napi_env__;
struct napi_value__;
struct napi_callback_info__;
using napi_env = napi_env__*;
using napi_value = napi_value__*;
using napi_callback_info = napi_callback_info__*;
using napi_callback = napi_value (*)(napi_env, napi_callback_info);

constexpr size_t kAutoLength = static_cast<size_t>(-1);

using FnCreateStringUtf8 = int (*)(napi_env, const char*, size_t, napi_value*);
using FnRunScript = int (*)(napi_env, napi_value, napi_value*);
using FnGetGlobal = int (*)(napi_env, napi_value*);
using FnSetNamedProperty = int (*)(napi_env, napi_value, const char*, napi_value);
using FnCreateFunction = int (*)(napi_env, const char*, size_t, napi_callback, void*, napi_value*);
using FnGetCbInfo = int (*)(napi_env, napi_callback_info, size_t*, napi_value*, napi_value*, void**);
using FnCoerceToString = int (*)(napi_env, napi_value, napi_value*);
using FnGetValueStringUtf8 = int (*)(napi_env, napi_value, char*, size_t, size_t*);

struct Api {
    FnCreateStringUtf8 create_string_utf8 = nullptr;
    FnRunScript run_script = nullptr;
    FnGetGlobal get_global = nullptr;
    FnSetNamedProperty set_named_property = nullptr;
    FnCreateFunction create_function = nullptr;
    FnGetCbInfo get_cb_info = nullptr;
    FnCoerceToString coerce_to_string = nullptr;
    FnGetValueStringUtf8 get_value_string_utf8 = nullptr;

    bool complete() const {
        return create_string_utf8 && run_script && get_global && set_named_property &&
               create_function && get_cb_info && coerce_to_string && get_value_string_utf8;
    }
};

Api g_api;
napi_env g_env = nullptr;
bool g_started = false;
std::wstring g_log_path;

// 从任意已加载模块里按名字找符号。宿主（electron.exe / node.exe）通常直接导出整套 napi_*；
// 找不到时再扫一遍已加载模块——Electron 有些版本把 Node 编进 node.dll。
bool EnumProcessModulesFallback(HMODULE* mods, DWORD bytes, DWORD* needed) {
    using Fn = BOOL(WINAPI*)(HANDLE, HMODULE*, DWORD, LPDWORD);
    static Fn fn = [] {
        HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
        if (!k32) k32 = LoadLibraryW(L"kernel32.dll");
        if (!k32) return static_cast<Fn>(nullptr);
        return reinterpret_cast<Fn>(GetProcAddress(k32, "K32EnumProcessModules"));
    }();
    return fn && fn(GetCurrentProcess(), mods, bytes, needed);
}

FARPROC FindSym(const char* name) {
    HMODULE host = GetModuleHandleW(nullptr);
    if (host) {
        if (FARPROC p = GetProcAddress(host, name)) return p;
    }
    HMODULE mods[256];
    DWORD needed = 0;
    if (EnumProcessModulesFallback(mods, sizeof(mods), &needed)) {
        const auto count = needed / sizeof(HMODULE);
        for (DWORD i = 0; i < count; ++i) {
            if (mods[i] == host) continue;
            if (FARPROC p = GetProcAddress(mods[i], name)) return p;
        }
    }
    return nullptr;
}

// 自身 DLL 的目录（bin/），hook.js 在它旁边的 ../hook/hook.js。
std::wstring SelfDir() {
    HMODULE self = nullptr;
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                                GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                            reinterpret_cast<LPCWSTR>(&SelfDir), &self)) {
        return {};
    }
    wchar_t buf[MAX_PATH * 2]{};
    constexpr DWORD kBuf = static_cast<DWORD>(MAX_PATH * 2);
    const DWORD n = GetModuleFileNameW(self, buf, kBuf);
    if (n == 0 || n >= kBuf) return {};
    std::wstring path(buf, n);
    const auto slash = path.find_last_of(L"\\/");
    return slash == std::wstring::npos ? std::wstring{} : path.substr(0, slash);
}

std::string Narrow(const std::wstring& w) {
    if (w.empty()) return {};
    const int n = WideCharToMultiByte(CP_UTF8, 0, w.c_str(), static_cast<int>(w.size()),
                                      nullptr, 0, nullptr, nullptr);
    std::string out(static_cast<size_t>(n), '\0');
    WideCharToMultiByte(CP_UTF8, 0, w.c_str(), static_cast<int>(w.size()), out.data(), n,
                        nullptr, nullptr);
    return out;
}

// stage 日志：看得见"断在哪一层"是 M2 的验收条件之一。
// 走 stderr（控制台能看到）+ 可选日志文件（靶场里 main.js 给路径，好断言）。
void Stage(const char* stage, const std::string& detail) {
    const std::string line = "[qqbridge][stage=" + std::string(stage) + "] " + detail + "\n";
    fputs(line.c_str(), stderr);
    OutputDebugStringA(line.c_str());
    if (!g_log_path.empty()) {
        const HANDLE f = CreateFileW(g_log_path.c_str(), FILE_APPEND_DATA, FILE_SHARE_READ,
                                     nullptr, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
        if (f != INVALID_HANDLE_VALUE) {
            DWORD written = 0;
            WriteFile(f, line.data(), static_cast<DWORD>(line.size()), &written, nullptr);
            CloseHandle(f);
        }
    }
}

// 暴露给 JS 的原生函数：hook.js 用它反向证明「env 捕获后可回调」。
napi_value StageCallback(napi_env env, napi_callback_info info) {
    size_t argc = 2;
    napi_value argv[2]{};
    if (g_api.get_cb_info(env, info, &argc, argv, nullptr, nullptr) != 0 || argc == 0) {
        return nullptr;
    }
    char stage[64]{};
    size_t len = 0;
    if (g_api.coerce_to_string(env, argv[0], &argv[0]) == 0) {
        g_api.get_value_string_utf8(env, argv[0], stage, sizeof(stage), &len);
    }
    std::string detail;
    if (argc > 1) {
        char buf[512]{};
        size_t n = 0;
        if (g_api.coerce_to_string(env, argv[1], &argv[1]) == 0 &&
            g_api.get_value_string_utf8(env, argv[1], buf, sizeof(buf), &n) == 0) {
            detail.assign(buf, n);
        }
    }
    Stage(stage[0] ? stage : "js", detail);
    return nullptr;
}

bool LoadApi() {
    g_api.create_string_utf8 =
        reinterpret_cast<FnCreateStringUtf8>(FindSym("napi_create_string_utf8"));
    g_api.run_script = reinterpret_cast<FnRunScript>(FindSym("napi_run_script"));
    g_api.get_global = reinterpret_cast<FnGetGlobal>(FindSym("napi_get_global"));
    g_api.set_named_property =
        reinterpret_cast<FnSetNamedProperty>(FindSym("napi_set_named_property"));
    g_api.create_function = reinterpret_cast<FnCreateFunction>(FindSym("napi_create_function"));
    g_api.get_cb_info = reinterpret_cast<FnGetCbInfo>(FindSym("napi_get_cb_info"));
    g_api.coerce_to_string =
        reinterpret_cast<FnCoerceToString>(FindSym("napi_coerce_to_string"));
    g_api.get_value_string_utf8 =
        reinterpret_cast<FnGetValueStringUtf8>(FindSym("napi_get_value_string_utf8"));
    return g_api.complete();
}

// 引导脚本：拿 CommonJS 入口 → 加载 hook.js → 把 native 句柄交给它。
// 不写死路径：hook.js 位置由这里算出来（DLL 旁 ../hook），可用 QQBRIDGE_HOOK 覆盖。
std::string BootstrapScript(const std::string& hook_path) {
    return
        "(function(){\n"
        "  try {\n"
        "    var native = globalThis.__qqbridge_exports;\n"
        "    var hook = process.env.QQBRIDGE_HOOK || " + std::string("'") + hook_path + "'" + ";\n"
        "    var req;\n"
        "    if (typeof require === 'function') req = require;\n"
        "    else if (process.getBuiltinModule) {\n"
        "      req = process.getBuiltinModule('module').createRequire(process.execPath);\n"
        "    } else if (process.mainModule) {\n"
        "      req = process.mainModule.require.bind(process.mainModule);\n"
        "    } else throw new Error('宿主没有 CommonJS 入口');\n"
        "    return req(hook).start(native);\n"
        "  } catch (e) {\n"
        "    return 'ERR ' + (e && (e.stack || e.message || String(e)));\n"
        "  }\n"
        "})()";
}

}  // namespace

// Node 加载 N-API addon 时调这个入口。QQ 的 wrapper.node 那条链路最终也走注册函数，
// 只是被注入时由 bootstrap 主动触发——靶场先用最直白的方式证明「注册函数能拿到 env」。
extern "C" __declspec(dllexport) napi_value napi_register_module_v1(napi_env env,
                                                                   napi_value exports) {
    if (g_started) return exports;
    g_started = true;
    g_env = env;

    wchar_t log[MAX_PATH * 2]{};
    constexpr DWORD kLogBuf = static_cast<DWORD>(MAX_PATH * 2);
    const DWORD log_len = GetEnvironmentVariableW(L"QQBRIDGE_LOG", log, kLogBuf);
    if (log_len > 0 && log_len < kLogBuf) {
        g_log_path.assign(log, log_len);
    }

    if (!env) {
        Stage("env", "napi_register_module_v1 拿到的 env 为空");
        return exports;
    }
    Stage("env", "拿到 napi_env=" + std::to_string(reinterpret_cast<uintptr_t>(env)));

    if (!LoadApi()) {
        Stage("env", "napi_* 符号解析失败（宿主没导出这套 API？）");
        return exports;
    }
    Stage("api", "napi_* 已就绪");

    // 把 native 句柄挂到 globalThis 上，再在导出对象上挂 stage()：
    // hook.js 调 stage() 就证明「C++ 捕获的 env → JS → 回到 C++」这条链是通的。
    napi_value global = nullptr;
    if (g_api.get_global(env, &global) != 0 || !global) {
        Stage("env", "napi_get_global 失败");
        return exports;
    }
    if (g_api.set_named_property(env, global, "__qqbridge_exports", exports) != 0) {
        Stage("env", "挂 __qqbridge_exports 失败");
        return exports;
    }
    napi_value fn = nullptr;
    if (g_api.create_function(env, "stage", kAutoLength, StageCallback, nullptr, &fn) == 0 && fn) {
        g_api.set_named_property(env, exports, "stage", fn);
    } else {
        Stage("env", "创建 stage() 原生函数失败");
    }

    std::wstring hook = SelfDir();
    if (!hook.empty()) hook += L"\\..\\hook\\hook.js";
    const std::string hook_utf8 = Narrow(hook);
    Stage("hook", "hook.js=" + hook_utf8);

    napi_value script = nullptr;
    if (g_api.create_string_utf8(env, BootstrapScript(hook_utf8).c_str(), kAutoLength, &script) != 0) {
        Stage("script", "构造引导脚本失败");
        return exports;
    }
    napi_value result = nullptr;
    if (g_api.run_script(env, script, &result) != 0) {
        Stage("script", "napi_run_script 失败（脚本抛出或上下文不可用）");
        return exports;
    }

    // 脚本的返回值就是 hook.start() 的结果：字符串里带 ERR 说明 hook 侧没起来。
    if (result) {
        napi_value text = nullptr;
        if (g_api.coerce_to_string(env, result, &text) == 0 && text) {
            char buf[1024]{};
            size_t n = 0;
            if (g_api.get_value_string_utf8(env, text, buf, sizeof(buf), &n) == 0) {
                const std::string out(buf, n);
                Stage(out.rfind("ERR", 0) == 0 ? "hook_failed" : "hook_started", out);
            }
        }
    }
    return exports;
}

// 注入时 DLL 会被 LoadLibrary 进来。DllMain 里只写调试输出：loader lock 里开文件、
// 起线程、跑 JS 都可能死锁，真正的活在注册函数和 hook.js 里干。
BOOL APIENTRY DllMain(HMODULE, DWORD reason, LPVOID) {
    if (reason == DLL_PROCESS_ATTACH) {
        OutputDebugStringA("[qqbridge][stage=load] qqbridge-hook.dll 已加载\n");
    }
    return TRUE;
}
