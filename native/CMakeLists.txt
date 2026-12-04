cmake_minimum_required(VERSION 3.20)
project(qqbridge_native LANGUAGES CXX)

# 自有注入层。0.4 的布局见 HANDOVER-0.4.md §3：
#   bin/        构建产物（不入库）
#   launcher/   找 QQ、校验版本、注入 DLL、收尸   ← M2 后半段
#   bootstrap/  N-API 环境捕获、加载 hook.js      ← 本文件先只编这个
#   hook/       session hook、事件与动作（JS）
#
# 只用 MSVC，静态运行库：DLL 要进 QQ 进程，不能指望目标机器装了 VC 运行库。
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")

set(QQBRIDGE_BIN "${CMAKE_CURRENT_SOURCE_DIR}/bin")

add_library(qqbridge_hook SHARED bootstrap/bootstrap.cpp)
set_target_properties(qqbridge_hook PROPERTIES
    OUTPUT_NAME "qqbridge-hook"
    PREFIX ""
    SUFFIX ".dll"
    # 多配置生成器要把每个配置都钉到同一个目录：build.rs 和打包脚本只认 bin/
    RUNTIME_OUTPUT_DIRECTORY "${QQBRIDGE_BIN}"
    RUNTIME_OUTPUT_DIRECTORY_DEBUG "${QQBRIDGE_BIN}"
    RUNTIME_OUTPUT_DIRECTORY_RELEASE "${QQBRIDGE_BIN}"
    RUNTIME_OUTPUT_DIRECTORY_RELWITHDEBINFO "${QQBRIDGE_BIN}"
    RUNTIME_OUTPUT_DIRECTORY_MINSIZEREL "${QQBRIDGE_BIN}")
target_compile_definitions(qqbridge_hook PRIVATE WIN32_LEAN_AND_MEAN NOMINMAX UNICODE _UNICODE)
# 源码是 UTF-8（无 BOM），MSVC 默认按系统代码页读，中文字符串会报 C2001。
target_compile_options(qqbridge_hook PRIVATE /utf-8)

# 导出表要干净：只留 napi_register_module_v1。DLL 注入别人进程，多余导出没好处。
target_link_options(qqbridge_hook PRIVATE "/DEF:${CMAKE_CURRENT_SOURCE_DIR}/bootstrap/hook.def")

# qqbridge-launch（注入器）在 M2 后半段加，那部分要碰 QQ，先在靶场把 env 捕获验完。
