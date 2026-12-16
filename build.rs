fn main() {
    println!("cargo:rerun-if-changed=migrations");
    slint_build::compile("ui/main.slint").expect("failed to compile Slint UI");
}
