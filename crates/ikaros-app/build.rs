use std::{env, path::PathBuf, process::Command};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_windows_icon();
    }
    let config = slint_build::CompilerConfiguration::new().with_style("cupertino".into());
    slint_build::compile_with_config("ui/appwindow.slint", config).expect("Slint 界面编译失败");
}

fn embed_windows_icon() {
    println!("cargo:rerun-if-changed=../../assets/AppIcon.rc");
    println!("cargo:rerun-if-changed=../../assets/AppIcon.ico");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let (mut compiler, resource) =
        if cfg!(windows) && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            let resource = out_dir.join("AppIcon.res");
            let mut compiler = find_msvc_tools::find(&env::var("TARGET").unwrap(), "rc.exe")
                .unwrap_or_else(|| Command::new("rc.exe"));
            compiler
                .args(["/nologo", "/fo"])
                .arg(&resource)
                .arg("AppIcon.rc");
            (compiler, resource)
        } else if cfg!(windows) {
            let resource = out_dir.join("AppIcon.o");
            let mut compiler = Command::new("windres");
            compiler
                .args(["AppIcon.rc", "-O", "coff", "-o"])
                .arg(&resource);
            (compiler, resource)
        } else {
            // macOS 和 Linux 发布构建复用 cargo-zigbuild 已安装的 Zig。
            let resource = out_dir.join("AppIcon.o");
            let mut compiler = Command::new("zig");
            compiler
                .args(["rc", "/:target"])
                .arg(env::var("CARGO_CFG_TARGET_ARCH").unwrap())
                .args(["--", "AppIcon.rc"])
                .arg(&resource);
            (compiler, resource)
        };
    let status = compiler
        .current_dir("../../assets")
        .status()
        .unwrap_or_else(|error| panic!("无法启动 Windows 资源编译器 {compiler:?}: {error}"));
    assert!(status.success(), "Windows 图标编译失败: {status}");
    println!("cargo:rustc-link-arg-bin=ikaros={}", resource.display());
}
