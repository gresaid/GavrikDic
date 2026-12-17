use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=assets/GavrikDic.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let script = out.join("icon.rc");
    std::fs::write(&script, "1 ICON \"assets/GavrikDic.ico\"\n").unwrap();
    let resource = if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let rc = find_msvc_tools::find(&env::var("TARGET").unwrap(), "cl.exe")
            .and_then(|cmd| {
                let (_, path) = cmd
                    .get_envs()
                    .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))?;
                env::split_paths(path?)
                    .map(|p| p.join("rc.exe"))
                    .find(|p| p.is_file())
            })
            .unwrap_or_else(|| "rc.exe".into());
        let res = out.join("icon.res");
        assert!(
            Command::new(rc)
                .args(["/nologo", "/fo"])
                .arg(&res)
                .arg(script)
                .status()
                .expect("Windows SDK rc.exe")
                .success()
        );
        res
    } else {
        let obj = out.join("icon.o");
        assert!(
            Command::new("windres")
                .arg(script)
                .arg(&obj)
                .status()
                .expect("windres")
                .success()
        );
        obj
    };
    println!("cargo:rustc-link-arg-bin=gavrikdic={}", resource.display());
}
