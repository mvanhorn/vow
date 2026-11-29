use std::{env, path::PathBuf};

fn main() {
    if env::var_os("CARGO_FEATURE_LLVM").is_some()
        && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        // The official Windows distribution ships the C API as LLVM-C.dll.
        // Its static library metadata refers to dependencies on LLVM's build host.
        println!("cargo:rerun-if-env-changed=LLVM_SYS_231_PREFIX");
        if let Some(prefix) = env::var_os("LLVM_SYS_231_PREFIX") {
            let lib = PathBuf::from(prefix).join("lib");
            println!("cargo:rustc-link-search=native={}", lib.display());
        }
        println!("cargo:rustc-link-lib=dylib=LLVM-C");
    }
}
