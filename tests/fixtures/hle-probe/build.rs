fn main() {
    println!("cargo:rustc-link-arg-cdylib=/DELAYLOAD:Nova-probe-delayed.dll");
    println!("cargo:rustc-link-lib=delayimp");
}
