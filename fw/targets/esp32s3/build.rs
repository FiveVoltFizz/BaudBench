fn main() {
    println!("cargo:rustc-link-arg-bins=-Tlinkall.x");
    println!("cargo:rerun-if-env-changed=BBENCH_WIFI_SSID");
    println!("cargo:rerun-if-env-changed=BBENCH_WIFI_PASSWORD");
}
