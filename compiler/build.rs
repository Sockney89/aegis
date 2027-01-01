fn main() {
    eprintln!("BUILD_RS: TARGET={:?} AEGIS_CPP_STUB_LIB={:?}", std::env::var("TARGET"), std::env::var("AEGIS_CPP_STUB_LIB"));
    println!("cargo:rerun-if-env-changed=AEGIS_CPP_STUB_LIB");
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("windows") {
        if let Ok(stub) = std::env::var("AEGIS_CPP_STUB_LIB") {
            let p = std::path::Path::new(&stub);
            if let Some(dir) = p.parent() {
                println!("cargo:rustc-link-search=native={}", dir.display());
            }
            println!("cargo:rustc-link-lib=static=aegis_cpp_stub");
        }
    }
}