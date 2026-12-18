fn main() {
    println!("cargo:rerun-if-changed=migrations");
    println!("cargo:rerun-if-changed=assets/locale");
    slint_build::compile("ui/main.slint").expect("failed to compile Slint UI");
}
