//! 打包时做两件事：
//! 1. 用 rc.exe 把应用图标嵌进安装器（找不到 rc 就跳过，不影响构建）
//! 2. 扫描 ../dist/pkg，把每个文件生成为 include_bytes! 的静态表（安装器单文件、免解压依赖）

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() {
    let crate_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let pkg = crate_dir.join("../../dist/pkg");
    let pkg = pkg.canonicalize().unwrap_or(pkg.clone());

    // ---- 图标 ----
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let res = out_dir.join("setup.res");
    let ok = std::process::Command::new("rc.exe")
        .args(["/nologo", "/fo"])
        .arg(&res)
        .arg("setup.rc")
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        println!("cargo:rustc-link-arg-bins={}", res.display());
    } else {
        println!("cargo:warning=rc.exe 不可用，安装器将没有图标");
    }
    println!("cargo:rerun-if-changed=setup.rc");
    println!("cargo:rerun-if-changed=../../assets/app.ico");

    // ---- 载荷 ----
    if !pkg.is_dir() {
        panic!(
            "找不到载荷目录 {}。先在仓库根执行 packaging/build-release.ps1，\
             或在 PowerShell 里手动把 target\\release 的产物整理到 dist\\pkg。",
            pkg.display()
        );
    }
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    collect(&pkg, &pkg, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));
    if files.is_empty() {
        panic!("载荷目录是空的：{}", pkg.display());
    }

    let mut code = String::from("// 由 build.rs 生成：载荷文件表\n");
    code.push_str("pub static FILES: &[(&str, &[u8])] = &[\n");
    for (rel, abs) in &files {
        let _ = writeln!(
            code,
            "    ({:?}, include_bytes!(r#\"{}\"#)),",
            rel,
            abs.display()
        );
    }
    code.push_str("];\n");
    std::fs::write(out_dir.join("payload.rs"), code).unwrap();
    println!("cargo:rerun-if-changed={}", pkg.display());
}

/// 递归收集文件，rel 用 `/` 分隔（解包时按它建目录）
fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, out);
        } else if let Ok(rel) = path.strip_prefix(root) {
            let rel = rel.to_string_lossy().replace('\\', "/");
            out.push((rel, path));
        }
    }
}
