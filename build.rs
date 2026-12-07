// 嵌入 exe 资源：图标（app.rc）+ 版本信息（构建期生成）。
//
// 两个坑都踩过：
// 1. 原来直接 `Command::new("rc.exe")`，靠 PATH 里有没有 —— 在没打开 VS 开发者
//    命令提示符的机器上必然失败，而失败只打一条 warning 就跳过，于是发布出去的
//    exe 没图标、属性页一片空白。现在自己去 Windows SDK 目录里找。
// 2. 版本信息原来根本没有。资源管理器里看不到版本、产品名，SmartScreen 和
//    「应用和功能」也没法好好显示。现在从 CARGO_PKG_VERSION 生成 VERSIONINFO。

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

const COMPANY: &str = "CAMUNVS";
const PRODUCT: &str = "RustQQ";

fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=build.rs");

    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    // Cargo 的 package.version 只认三段 semver；出包脚本用 RUSTQQ_VERSION
    // 单独注入完整版本，exe 属性页和安装器保持一致。
    // 旧 OPENQQ_VERSION 仍兼容，免得旧出包脚本突然不认版本。
    let version = std::env::var("RUSTQQ_VERSION")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| std::env::var("OPENQQ_VERSION").ok().filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into()));
    println!("cargo:rerun-if-env-changed=RUSTQQ_VERSION");
    println!("cargo:rerun-if-env-changed=OPENQQ_VERSION");
    println!("cargo:rerun-if-env-changed=LLVM_RC");
    // 运行期也显示完整版本（Cargo.toml 只能写三段 semver）。
    println!("cargo:rustc-env=RUSTQQ_VERSION_STR={version}");

    let rc_exe = find_rc();
    if rc_exe.is_none() {
        println!(
            "cargo:warning=找不到 rc.exe 或 llvm-rc.exe（Windows SDK / LLVM），\
             exe 将没有图标和版本信息。装 Windows SDK，或在 VS 开发者命令提示符里构建。"
        );
    }

    if let Some(rc) = rc_exe.as_ref() {
        // 图标：直接编 app.rc
        let icon_res = out.join("app.res");
        if compile(rc, Path::new("app.rc"), &icon_res) {
            println!("cargo:rustc-link-arg-bins={}", icon_res.display());
        } else {
            println!("cargo:warning=rc.exe 编译 app.rc 失败，exe 没有图标");
        }

        // 版本信息：写一份 .rc 再编
        let ver_rc = out.join("version.rc");
        let mut body = String::from("#pragma code_page(65001)\n");
        let _ = write!(body, "{}", versioninfo(&version));
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(body.as_bytes());
        std::fs::write(&ver_rc, bytes).unwrap();
        let ver_res = out.join("version.res");
        if compile(rc, &ver_rc, &ver_res) {
            println!("cargo:rustc-link-arg-bins={}", ver_res.display());
        } else {
            println!("cargo:warning=rc.exe 编译版本信息失败");
        }
    }

    // 把注入器资源拷到产物旁的 native/：发布时拷走 target/release 整个目录即可运行。
    // 路径在运行期解析（见 src/util.rs 的 native_paths），不烧编译期源码路径。
    // 0.4 起 native 是自有实现（native/bin/*.exe|*.dll + native/hook/*.js），
    // 上游快照目录不再参与构建；没构建过 native 就跳过——
    // 「没有 native 也能编译、能启动并给出提示」正是 M1 的验收条件。
    // 找产物目录别数层级：cargo 版本间 build/ 下层级布局会变，
    // 认「放着 rustqq.exe（旧构建可能是 openqq-rs.exe）或名字等于 PROFILE 的那个祖先目录」才稳。
    let src = Path::new("native");
    let profile = std::env::var("PROFILE").unwrap_or_default();
    let target_dir = out
        .ancestors()
        .find(|a| {
            a.join("rustqq.exe").exists()
                || a.join("openqq-rs.exe").exists()
                || a.file_name().and_then(|n| n.to_str()) == Some(profile.as_str())
        });
    if let Some(profile_dir) = target_dir {
        let dst = profile_dir.join("native");
        // 先清空，再按需拷：上一次构建（0.3 时代）可能还留着上游的
        // openqq-launch.exe / session.cjs，不清理就会被当成"本次产物"打进安装包
        // ——0.4 明确不许随包带上游二进制。没有 native/ 时也清，宁可删干净。
        let _ = std::fs::remove_dir_all(&dst);
        if src.is_dir() {
            let _ = std::fs::create_dir_all(dst.join("bin"));
            let _ = std::fs::create_dir_all(dst.join("hook"));
            // hook 侧是 CommonJS 模块树：hook.js 还会 require 同目录的 events / actions 等，
            // 只拷 hook.js 的话注入端直接 MODULE_NOT_FOUND，原生侧只看得到
            // "N-API returned 9"（pending exception），表现就是挂接一直等到 30 秒超时。
            copy_dir_files(&src.join("hook"), &dst.join("hook"), &["js", "cjs", "json"]);
            copy_dir_files(&src.join("bin"), &dst.join("bin"), &["exe", "dll"]);
        } else {
            println!(
                "cargo:warning=native/ 还没有构建，本次不拷注入器资源\
                 （0.4 M1 允许：程序照常起，挂接 QQ 时会提示缺 native）"
            );
        }

        // 0.4 自有 launcher 尚未落地：把仓库里的上游注入链作为过渡 runtime 一起拷到
        // 产物 native/ 下。native_paths 会优先找自有 qqbridge-launch.exe，找不到时
        // 回退到这里的 openqq-launch.exe + openqq-bootstrap.dll + session.cjs。
        // 这样开发机和安装包都不再依赖源码树里的 third_party 路径。
        let upstream = Path::new("third_party").join("openqq-native");
        if upstream.is_dir() {
            let _ = std::fs::create_dir_all(dst.join("bin"));
            let _ = std::fs::copy(upstream.join("bin").join("openqq-launch.exe"), dst.join("bin").join("openqq-launch.exe"));
            let _ = std::fs::copy(upstream.join("bin").join("openqq-bootstrap.dll"), dst.join("bin").join("openqq-bootstrap.dll"));
            for name in ["actions.cjs", "admin.cjs", "common.cjs", "cq.cjs", "elements.cjs", "events.cjs", "session.cjs", "system.cjs"] {
                let _ = std::fs::copy(upstream.join(name), dst.join(name));
            }
            println!("cargo:rerun-if-changed={}", upstream.display());
        }
        // 内置协议端运行时：随包携带 NapCat / SnowLuma 的压缩包，运行期解压到
        // LocalAppData；开发构建也拷到 target/<profile>/runtime，exe 旁直接可用。
        let rt_src = Path::new("packaging").join("runtime");
        let rt_dst = profile_dir.join("runtime");
        let _ = std::fs::remove_dir_all(&rt_dst);
        let _ = std::fs::create_dir_all(&rt_dst);
        for name in ["napcat-v4.18.41.zip", "snowluma-v2.4.2.zip", "RUNTIME-NOTICE.md"] {
            let p = rt_src.join(name);
            if p.is_file() {
                let _ = std::fs::copy(&p, rt_dst.join(name));
            } else if name.ends_with(".zip") {
                println!(
                    "cargo:warning=缺少 packaging/runtime/{name}；外置模式内置协议端不可用。\
                     先运行 packaging/runtime/fetch-runtimes.ps1"
                );
            }
        }
        if rt_src.exists() {
            println!("cargo:rerun-if-changed={}", rt_src.display());
        }
    } else {
        println!("cargo:warning=找不到产物目录，native/ 未拷贝");
    }
    if src.exists() {
        println!("cargo:rerun-if-changed=native");
    }
}

/// 按扩展名把一个目录里的文件拷到目标目录（不递归，不建父目录）。
fn copy_dir_files(from: &Path, to: &Path, exts: &[&str]) {
    let Ok(rd) = std::fs::read_dir(from) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        let ok = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| exts.contains(&e))
            .unwrap_or(false);
        if !ok || !p.is_file() {
            continue;
        }
        if let Some(name) = p.file_name() {
            let _ = std::fs::copy(&p, to.join(name));
        }
    }
}

fn compile(rc: &Path, input: &Path, output: &Path) -> bool {
    Command::new(rc)
        .args(["/nologo", "/c", "65001", "/fo"])
        .arg(output)
        .arg(input)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// VERSIONINFO：资源管理器「属性 → 详细信息」里显示的那些字段
fn versioninfo(version: &str) -> String {
    let parts: Vec<u16> = version
        .split(['.', '-', '+'])
        .filter_map(|p| p.parse::<u16>().ok())
        .collect();
    let v4 = format!(
        "{},{},{},{}",
        parts.first().copied().unwrap_or(0),
        parts.get(1).copied().unwrap_or(0),
        parts.get(2).copied().unwrap_or(0),
        parts.get(3).copied().unwrap_or(0)
    );
    format!(
        r#"1 VERSIONINFO
FILEVERSION {v4}
PRODUCTVERSION {v4}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "080404B0"
        BEGIN
            VALUE "CompanyName", "{COMPANY}"
            VALUE "FileDescription", "{PRODUCT}"
            VALUE "FileVersion", "{version}"
            VALUE "InternalName", "rustqq"
            VALUE "LegalCopyright", "AGPL-3.0-or-later. QQ NT injection layer (c) feijx3/OpenQQ contributors."
            VALUE "OriginalFilename", "rustqq.exe"
            VALUE "ProductName", "{PRODUCT}"
            VALUE "ProductVersion", "{version}"
            VALUE "Comments", "RustQQ：独立维护的 QQ 桌面客户端；注入层为上游快照衍生"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x804, 1200
    END
END
"#
    )
}

/// 找资源编译器：优先 Windows SDK 的 rc.exe；没装 SDK 时退回 LLVM 的 llvm-rc.exe。
/// llvm-rc 和 rc 的参数兼容（/nologo /c 65001 /fo），本项目两个 .rc 都很小，
/// 没有 rc 特有的 include 语法。这样只装 LLVM + xwin 的构建机也能打出带图标的包。
fn find_rc() -> Option<PathBuf> {
    find_sdk_rc().or_else(find_llvm_rc)
}

/// 在 Windows SDK 的各个版本目录里找 x64 的 rc.exe。
/// 只认名字是版本号的子目录 —— `bin` 下面还有 `x64` / `x86` 这种目录，
/// 按字符串排序会把它们排到最前面，挑出个不存在的路径。
fn find_sdk_rc() -> Option<PathBuf> {
    let mut best: Option<(Vec<u32>, PathBuf)> = None;
    for key in ["ProgramFiles(x86)", "ProgramFiles"] {
        let Ok(pf) = std::env::var(key) else { continue };
        let root = Path::new(&pf).join(r"Windows Kits\10\bin");
        let Ok(rd) = std::fs::read_dir(&root) else { continue };
        for entry in rd.flatten() {
            let ver: Vec<u32> = entry
                .file_name()
                .to_string_lossy()
                .split('.')
                .filter_map(|p| p.parse::<u32>().ok())
                .collect();
            if ver.len() < 2 {
                continue; // 不是版本号目录
            }
            let candidate = entry.path().join("x64").join("rc.exe");
            if !candidate.is_file() {
                continue;
            }
            if best.as_ref().is_none_or(|(b, _)| &ver > b) {
                best = Some((ver, candidate));
            }
        }
    }
    best.map(|(_, p)| p)
}

/// LLVM 的 llvm-rc.exe：先看显式环境变量，再扫 PATH，最后看默认安装目录。
fn find_llvm_rc() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("LLVM_RC") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let p = dir.join("llvm-rc.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    for key in ["ProgramFiles", "ProgramFiles(x86)"] {
        let Ok(pf) = std::env::var(key) else { continue };
        let p = Path::new(&pf).join(r"LLVM\bin\llvm-rc.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    None
}
