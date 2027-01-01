fn main() {
    // On Windows, the runner may ship an older MSVC whose static C++ runtime
    // (libcpmt) lacks symbols that LLVM 22 references. If the dynamic C++
    // runtime import lib (msvcp140.lib) is available, link it to resolve them.
    if cfg!(windows) {
        if let Ok(lib) = std::env::var("LIB") {
            for dir in lib.split(';') {
                let cand = std::path::Path::new(dir).join("msvcp140.lib");
                if cand.exists() {
                    println!("cargo:warning=linking msvcp140.lib from {}", dir);
                    println!("cargo:rustc-link-search=native={}", dir);
                    println!("cargo:rustc-link-lib=msvcp140");
                    break;
                }
            }
        }
    }
}