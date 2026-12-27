fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let dir = "src/external/portrait/refine";
    println!("cargo:rerun-if-changed={dir}");
    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .opt_level(3)
        .file(format!("{dir}/restore.cpp"))
        .compile("portrait_refine");
}
