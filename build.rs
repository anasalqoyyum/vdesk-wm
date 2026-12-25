fn main() {
    println!("cargo:rerun-if-changed=wm.manifest");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:wm.manifest");
}
