fn main() {
    println!("cargo:rerun-if-env-changed=AEGIS_CPP_STUB_LIB");
    if cfg!(windows) {
        if let Ok(stub) = std::env::var("AEGIS_CPP_STUB_LIB") {
            println!("cargo:warning=AEGIS_CPP_STUB_LIB={}", stub);
            let p = std::path::Path::new(&stub);
            if let Some(dir) = p.parent() {
                println!("cargo:warning=link-search={}", dir.display());
                println!("cargo:rustc-link-search=native={}", dir.display());
            }
            println!("cargo:warning=link-lib=static:aegis_cpp_stub");
            println!("cargo:rustc-link-lib=static=aegis_cpp_stub");
        }
    }
}