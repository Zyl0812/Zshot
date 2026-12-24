//! Compiles the Win32/DirectX layer in `native/` and embeds the icon.

fn main() {
    println!("cargo::rerun-if-changed=native");
    cc::Build::new()
        .cpp(true)
        .std("c++20")
        .include("native")
        .files([
            "native/capture_dx.cpp",
            "native/net_winhttp.cpp",
            "native/ort_bridge.cpp",
            "native/platform_win32.cpp",
            "native/render_dcomp.cpp",
        ])
        .define("WIN32_LEAN_AND_MEAN", None)
        .define("NOMINMAX", None)
        .define("UNICODE", None)
        .define("_UNICODE", None)
        .flag("/utf-8")
        .flag("/arch:AVX2")
        // Function-level COMDATs, so the linker can drop what Rust never calls.
        .flag("/Gy")
        .opt_level_str("s")
        .compile("zshot_native");
    for lib in [
        "advapi32",
        "d2d1",
        "d3d11",
        "dcomp",
        "dwmapi",
        "dwrite",
        "dxgi",
        "gdi32",
        "imm32",
        "ole32",
        "oleaut32",
        "psapi",
        "runtimeobject",
        "shell32",
        "user32",
        "uuid",
        "winhttp",
    ] {
        println!("cargo::rustc-link-lib={lib}");
    }

    let ico = "../../assets/logo/logo.ico";
    println!("cargo::rerun-if-changed={ico}");
    winres::WindowsResource::new()
        .set_icon(ico)
        .compile()
        .expect("embed logo.ico");
}
