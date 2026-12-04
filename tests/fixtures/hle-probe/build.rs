fn main() {
    println!("cargo:rustc-link-arg-cdylib=/DELAYLOAD:nova-probe-delayed.dll");
    println!("cargo:rustc-link-lib=delayimp");
}
