fn main() {
    embed_icon();
    for file in ["nvdecode.hpp", "nvencode.hpp", "ffnvcodec"] {
        println!("cargo:rerun-if-changed=../src/{file}");
    }
    println!("cargo:rerun-if-changed=../src/bridge.cpp");
    println!("cargo:rerun-if-changed=../src/session.hpp");
    println!("cargo:rerun-if-changed=../src/displays.hpp");
    println!("cargo:rerun-if-changed=../src/video.hpp");
    println!("cargo:rerun-if-changed=../src/platform.hpp");
    println!("cargo:rerun-if-changed=../src/seal.hpp");
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .file("../src/bridge.cpp")
        .include("../src")
        .include(std::env::var_os("OUT_DIR").unwrap())
        .flag("/std:c++20")
        .flag("/permissive-")
        .flag("/EHsc")
        .flag("/utf-8")
        .flag("/W3")
        .flag("/O2")
        .flag("/DUNICODE")
        .flag("/D_UNICODE")
        .flag("/DNOMINMAX")
        .flag("/DWIN32_LEAN_AND_MEAN")
        .static_crt(true);
    build.compile("mediacore");
    for lib in [
        "d3d11",
        "dxgi",
        "ole32",
        "mf",
        "mfuuid",
        "mfplat",
        "wmcodecdspuuid",
        "user32",
        "gdi32",
        "dwmapi",
        "comctl32",
        "shell32",
        "bcrypt",
        "imm32",
    ] {
        println!("cargo:rustc-link-lib={}", lib);
    }
}

fn embed_icon() {
    use std::{env, fs, path::PathBuf, process::Command};
    println!("cargo:rerun-if-changed=assets/adou.ico");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let script = out.join("adou.rc");
    let res = out.join("adou.res");
    fs::write(
        &script,
        "101 ICON \"assets/adou.ico\"\n102 RCDATA \"../src/ffnvcodec/NOTICE.txt\"\n",
    )
    .unwrap();
    let target = env::var("TARGET").unwrap();
    let compiler = cc::windows_registry::find(&target, "cl.exe");
    let sdk = compiler.as_ref().and_then(|cmd| {
        cmd.get_envs().find_map(|(key, value)| {
            if !key.eq_ignore_ascii_case("path") {
                return None;
            }
            env::split_paths(value?)
                .map(|dir| dir.join("rc.exe"))
                .find(|path| path.is_file())
        })
    });
    let rc = sdk.unwrap_or_else(|| PathBuf::from("rc.exe"));
    println!("cargo:rerun-if-changed=../src/color.hlsl");
    let fxc = rc.with_file_name("fxc.exe");
    for (entry, profile) in [
        ("vertex", "vs_5_0"),
        ("pq", "ps_5_0"),
        ("sdr", "ps_5_0"),
        ("yuv", "ps_5_0"),
        ("p010y", "ps_5_0"),
        ("p010uv", "ps_5_0"),
    ] {
        let status = Command::new(&fxc)
            .args([
                "/nologo",
                "/O3",
                "/Qstrip_debug",
                "/Qstrip_reflect",
                "/T",
                profile,
                "/E",
                entry,
                "/Vn",
                &format!("adou_{entry}"),
                "/Fh",
            ])
            .arg(out.join(format!("{entry}.h")))
            .arg("../src/color.hlsl")
            .status()
            .expect("Windows SDK fxc.exe required");
        assert!(status.success(), "Color shader failed");
    }
    let status = Command::new(rc)
        .args(["/nologo", "/fo"])
        .arg(&res)
        .arg(&script)
        .status()
        .expect("Windows SDK resource compiler (rc.exe) required");
    assert!(status.success(), "Failed to build application icon");
    println!("cargo:rustc-link-arg={}", res.display());
}
