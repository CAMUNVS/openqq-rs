//! 打包时做的事：
//!
//! 1. **找 rc.exe**：v0.1.0 直接 `Command::new("rc.exe")`，在没打开 VS DevShell 的
//!    机器上必然失败，而失败只打一条 warning 就被跳过 —— 于是发布出去的安装包
//!    既没有图标、也没有版本信息，右键属性全是空的。现在主动去 Windows SDK 目录里找。
//! 2. **生成带 VERSIONINFO 的资源脚本**：图标、公司名、产品名、版本、版权一起进 exe。
//! 3. **生成载荷表** `payload.rs`：把 dist/pkg 的每个文件变成 include_bytes!，
//!    再嵌一份卸载器 exe（编不出来就给空表，运行时回退成「复制自身」）。

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

const COMPANY: &str = "CAMUNVS";
const PRODUCT: &str = "RustQQ";

fn main() {
    let crate_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let version = std::env::var("RUSTQQ_VERSION")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| std::env::var("OPENQQ_VERSION").ok().filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into()));
    println!("cargo:rerun-if-env-changed=RUSTQQ_VERSION");
    println!("cargo:rerun-if-env-changed=OPENQQ_VERSION");
    println!("cargo:rerun-if-env-changed=LLVM_RC");

    let ico = crate_dir.join("../../assets/app.ico");
    let ico = ico.canonicalize().unwrap_or(ico);
    // llvm-rc 不认 Windows 的 \\?\ 扩展长度前缀；rc.exe 认，但这里统一去掉。
    let ico_display = ico.display().to_string();
    let ico_display = ico_display.strip_prefix(r"\\?\").unwrap_or(&ico_display);
    // rc 的字符串字面量里反斜杠要成对
    let ico_esc = ico_display.replace('\\', "\\\\");

    let rc_exe = find_rc();
    if rc_exe.is_none() {
        println!(
            "cargo:warning=找不到 rc.exe 或 llvm-rc.exe（Windows SDK / LLVM）。\
             安装器将没有图标与版本信息，请在打开 VS 开发者命令提示符的环境下构建，\
             或安装 Windows SDK / LLVM。"
        );
    }

    let jobs = [
        ("setup", "RustQQ 安装程序", "RustQQ-Setup.exe", "rustqq-setup"),
        ("uninstall", "RustQQ 卸载程序", "uninstall.exe", "rustqq-uninstaller"),
    ];
    for (stem, desc, orig, bin) in jobs {
        let rc_file = out.join(format!("{stem}.rc"));
        let body = rc_body(&ico_esc, desc, orig, &version);
        // 带 BOM 的 UTF-8 + code_page pragma：rc.exe 两套识别方式都覆盖到
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(body.as_bytes());
        std::fs::write(&rc_file, bytes).unwrap();

        let Some(rc) = rc_exe.as_ref() else { continue };
        let res = out.join(format!("{stem}.res"));
        let ok = Command::new(rc)
            .args(["/nologo", "/c", "65001", "/fo"])
            .arg(&res)
            .arg(&rc_file)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            // 只挂到对应的 bin 上：卸载器要显示「卸载程序」，不能跟安装器共用资源
            println!("cargo:rustc-link-arg-bin={bin}={}", res.display());
        } else {
            println!("cargo:warning=rc.exe 编译 {stem}.rc 失败");
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../assets/app.ico");

    // ---- 载荷表 ----
    let pkg = crate_dir.join("../../dist/pkg");
    let pkg = pkg.canonicalize().unwrap_or(pkg);
    if !pkg.is_dir() {
        panic!(
            "找不到载荷目录 {}。先在仓库根执行：\n    \
             powershell -File packaging\\build-release.ps1 -Version {version}",
            pkg.display()
        );
    }
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    collect(&pkg, &pkg, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));
    if files.is_empty() {
        panic!("载荷目录是空的：{}", pkg.display());
    }

    let mut code = String::from("// 由 build.rs 生成：载荷文件表（路径用 / 分隔）\n");
    code.push_str("pub static FILES: &[(&str, &[u8])] = &[\n");
    for (rel, abs) in &files {
        let _ = writeln!(code, "    ({:?}, include_bytes!(r#\"{}\"#)),", rel, abs.display());
    }
    code.push_str("];\n\n");

    // ---- 卸载器 ----
    // OUT_DIR 形如 target/<profile>/build/<pkg>-<hash>/out，往上找到名为 build 的
    // 那一级，它的父目录就是 <profile>。别用固定层数 —— 不同 cargo 版本的目录
    // 层级不一样，写死 nth(3) 会指到 build 目录里。
    let profile_dir = out
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == "build"))
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let uninstaller = profile_dir.join("rustqq-uninstaller.exe");

    if uninstaller.is_file() {
        let _ = writeln!(
            code,
            "/// 卸载器本体：独立小程序，不带载荷\npub static UNINSTALLER: &[u8] = include_bytes!(r#\"{}\"#);",
            uninstaller.display()
        );
        println!("cargo:rerun-if-changed={}", uninstaller.display());
    } else {
        code.push_str(
            "/// 没编出卸载器，运行时回退成复制安装器自身（功能一样，只是占空间）\n\
             pub static UNINSTALLER: &[u8] = &[];\n",
        );
        // 不存在时也要登记：先编卸载器、再编安装器的流程里，这行缺失会让
        // cargo 复用「没找到」的旧结果，卸载器白编，安装包回退成复制自身。
        println!("cargo:rerun-if-changed={}", uninstaller.display());
        println!(
            "cargo:warning=没找到 {}，卸载器将回退为复制安装器自身。\
             要生成精简卸载器，先执行 cargo build --release --bin rustqq-uninstaller",
            uninstaller.display()
        );
    }
    std::fs::write(out.join("payload.rs"), code).unwrap();
    println!("cargo:rerun-if-changed={}", pkg.display());
}

/// 生成 .rc 全文：图标 + VERSIONINFO（资源管理器「属性 → 详细信息」里的那些字段）
fn rc_body(ico: &str, description: &str, original: &str, version: &str) -> String {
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
        r#"#pragma code_page(65001)
1 ICON "{ico}"

1 VERSIONINFO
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
            VALUE "FileDescription", "{description}"
            VALUE "FileVersion", "{version}"
            VALUE "InternalName", "{original}"
            VALUE "LegalCopyright", "AGPL-3.0-or-later. QQ NT injection layer (c) feijx3/OpenQQ contributors."
            VALUE "OriginalFilename", "{original}"
            VALUE "ProductName", "{PRODUCT}"
            VALUE "ProductVersion", "{version}"
            VALUE "Comments", "非官方 Rust 重写，与上游无隶属关系"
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
/// 两者的命令行参数在本项目用到的范围内兼容。
fn find_rc() -> Option<PathBuf> {
    find_sdk_rc().or_else(find_llvm_rc)
}

/// 在 Windows SDK 的各个版本目录里找 x64 的 rc.exe
fn find_sdk_rc() -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for key in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Ok(pf) = std::env::var(key) {
            roots.push(Path::new(&pf).join(r"Windows Kits\10\bin"));
        }
    }
    let mut best: Option<(Vec<u32>, PathBuf)> = None;
    for root in roots {
        let Ok(rd) = std::fs::read_dir(&root) else { continue };
        for entry in rd.flatten() {
            let candidate = entry.path().join("x64").join("rc.exe");
            if !candidate.is_file() {
                continue;
            }
            // 目录名就是 SDK 版本号，取最大的那个
            let ver: Vec<u32> = entry
                .file_name()
                .to_string_lossy()
                .split('.')
                .filter_map(|p| p.parse::<u32>().ok())
                .collect();
            if best.as_ref().is_none_or(|(b, _)| &ver > b) {
                best = Some((ver, candidate));
            }
        }
    }
    best.map(|(_, p)| p)
}

/// LLVM 的 llvm-rc.exe：显式环境变量、PATH、默认安装目录依次查找。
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

/// 递归收集文件，rel 用 `/` 分隔（安装时按它建目录）
fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, out);
        } else if let Ok(rel) = path.strip_prefix(root) {
            out.push((rel.to_string_lossy().replace('\\', "/"), path));
        }
    }
}
