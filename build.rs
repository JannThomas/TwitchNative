//! Linking: Homebrew's SDL2 for the desktop build; the webOS toolchain's
//! sysroot for the TV (`WEBOS_SDK`, by default ~/webos-ndk/arm-webos-linux-gnueabi_sdk-buildroot).

fn main() {
    println!("cargo:rerun-if-env-changed=TWITCH_CLIENT_ID");
    println!("cargo:rerun-if-env-changed=WEBOS_SDK");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if os == "macos" {
        println!("cargo:rustc-link-search=native=/opt/homebrew/lib");
        println!("cargo:rustc-link-search=native=/usr/local/lib");
    }
    if arch == "arm" {
        let sdk = std::env::var("WEBOS_SDK").unwrap_or_else(|_| {
            format!("{}/webos-ndk/arm-webos-linux-gnueabi_sdk-buildroot", std::env::var("HOME").unwrap_or_default())
        });
        let sysroot = format!("{sdk}/arm-webos-linux-gnueabi/sysroot");
        if !std::path::Path::new(&sysroot).exists() {
            panic!("The webOS toolchain isn't at {sdk}: set WEBOS_SDK (see README, Building).");
        }
        println!("cargo:rustc-link-arg=--sysroot={sysroot}");
        println!("cargo:rustc-link-arg=-Wl,-rpath-link,{sysroot}/usr/lib");
    }
}
