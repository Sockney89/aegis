fn main() {
    println!("cargo:rerun-if-env-changed=AEGIS_CPP_STUB_LIB");
    if let Ok(stub) = std::env::var("AEGIS_CPP_STUB_LIB") {
        println!("cargo:warning=AEGIS_CPP_STUB_LIB={}", stub);
        println!("cargo:rustc-link-arg={}", stub);
    }
}