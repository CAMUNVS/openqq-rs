// 嵌入 exe 图标：用 rc.exe 编译 app.rc 并把 .res 交给链接器。
// rc.exe 随 VS BuildTools 提供（构建走 VsDevCmd 环境）；找不到时跳过，不影响编译。
fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=assets/app.ico");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let res = out.join("app.res");
    let ok = std::process::Command::new("rc.exe")
        .args(["/nologo", "/fo"])
        .arg(&res)
        .arg("app.rc")
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        println!("cargo:rustc-link-arg-bins={}", res.display());
    } else {
        println!("cargo:warning=rc.exe 不可用，跳过 exe 图标嵌入（窗口图标不受影响）");
    }

    // 把注入器资源拷到产物旁的 native/：发布时拷走 target/debug 整个目录即可运行。
    // 路径在运行期解析（见 src/util.rs 的 native_paths），不烧编译期源码路径。
    // 找产物目录别数层级：cargo 版本间 build/ 下层级布局会变，
    // 认"放着 openqq-rs.exe 或名字等于 PROFILE 的那个祖先目录"才稳。
    let src = std::path::Path::new("third_party/openqq-native");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let profile = std::env::var("PROFILE").unwrap_or_default();
    let target_dir = out
        .ancestors()
        .find(|a| a.join("openqq-rs.exe").exists() || a.file_name().and_then(|n| n.to_str()) == Some(profile.as_str()));
    if let Some(profile_dir) = target_dir {
        let dst = profile_dir.join("native");
        let _ = std::fs::create_dir_all(dst.join("bin"));
        for f in ["session.cjs"] {
            let _ = std::fs::copy(src.join(f), dst.join(f));
        }
        for f in ["openqq-launch.exe", "openqq-bootstrap.dll"] {
            let _ = std::fs::copy(src.join("bin").join(f), dst.join("bin").join(f));
        }
    } else {
        println!("cargo:warning=找不到产物目录，native/ 未拷贝");
    }
    println!("cargo:rerun-if-changed=third_party/openqq-native/session.cjs");
    println!("cargo:rerun-if-changed=third_party/openqq-native/bin/openqq-launch.exe");
    println!("cargo:rerun-if-changed=third_party/openqq-native/bin/openqq-bootstrap.dll");
}
