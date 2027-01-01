fn main() {
    println!("cargo:rerun-if-env-changed=AEGIS_CPP_STUB_LIB");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        if let Ok(stub) = std::env::var("AEGIS_CPP_STUB_LIB") {
            let p = std::path::Path::new(&stub);
            if let Some(dir) = p.parent() {
                println!("cargo:rustc-link-search=native={}", dir.display());
            }
            println!("cargo:rustc-link-lib=static=aegis_cpp_stub");
        }
    }
}