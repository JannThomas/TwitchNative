fn main() {
    println!("cargo:rerun-if-env-changed=TWITCH_CLIENT_ID");
    // The desktop simulator links Homebrew's SDL2.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-search=native=/opt/homebrew/lib");
        println!("cargo:rustc-link-search=native=/usr/local/lib");
    }
}
