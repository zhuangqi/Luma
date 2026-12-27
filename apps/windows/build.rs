use std::{env, path::PathBuf, process::Command};
fn main() {
    if env::var("CARGO_CFG_TARGET_OS").unwrap() != "windows" {
        return;
    }
    for f in ["Luma.rc", "Luma.ico", "Luma.manifest"] {
        println!("cargo:rerun-if-changed={f}");
    }
    println!("cargo:rerun-if-env-changed=LUMA_WINDRES");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let (res, status) = if env::var("CARGO_CFG_TARGET_ENV").unwrap() == "msvc" {
        let res = out.join("luma.res");
        let status = Command::new("rc.exe")
            .args(["/nologo", "/fo"])
            .arg(&res)
            .arg("Luma.rc")
            .status();
        println!("cargo:rustc-link-arg-bin=Luma=/MANIFEST:NO");
        (res, status)
    } else {
        let res = out.join("luma.o");
        let status = Command::new(env::var("LUMA_WINDRES").unwrap_or_else(|_| "windres".into()))
            .args(["-i", "Luma.rc", "-o"])
            .arg(&res)
            .status();
        (res, status)
    };
    assert!(status
        .expect("Run in VS Developer PowerShell or set LUMA_WINDRES")
        .success());
    println!("cargo:rustc-link-arg-bin=Luma={}", res.display());
}
