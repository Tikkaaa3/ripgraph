fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Only classifier probes need the Windows TCP listener table.
        // Keep IP Helper out of the startup path of all other CLI commands.
        println!("cargo:rustc-link-arg-bin=ripgraph=/DELAYLOAD:iphlpapi.dll");
        println!("cargo:rustc-link-arg-bin=ripgraph=delayimp.lib");
    }
}
