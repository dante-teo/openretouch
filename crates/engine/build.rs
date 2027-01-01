fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let dir = "src/external/portrait/mini";
    let prefix =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/mini-v4/install");
    assert!(
        prefix.join("lib/libopencv_photo.a").exists(),
        "Run bash spikes/build-refine.sh once before building on macOS"
    );
    println!("cargo:rerun-if-changed={dir}");
    cc::Build::new()
        .cpp(true)
        .std("c++20")
        .flag("-fobjc-arc")
        .include(prefix.join("include/opencv4"))
        .opt_level(3)
        .file(format!("{dir}/native.mm"))
        .compile("mini_v5");
    for path in ["lib", "lib/opencv4/3rdparty"] {
        println!(
            "cargo:rustc-link-search=native={}",
            prefix.join(path).display()
        );
    }
    for lib in [
        "opencv_photo",
        "opencv_imgcodecs",
        "opencv_imgproc",
        "opencv_core",
        "libjpeg-turbo",
        "libpng",
        "zlib",
    ] {
        println!(
            "cargo:rerun-if-changed={}",
            prefix
                .join(if lib.starts_with("opencv") {
                    "lib"
                } else {
                    "lib/opencv4/3rdparty"
                })
                .join(format!("lib{lib}.a"))
                .display()
        );
        println!("cargo:rustc-link-lib=static={lib}");
    }
    for framework in ["AppKit", "Vision", "Accelerate", "CoreVideo"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
