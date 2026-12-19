fn main() {
    println!("cargo:rerun-if-changed=migrations");
    println!("cargo:rerun-if-changed=assets/locale");
    slint_build::compile("slint-project.json").expect("failed to compile Slint UI");
}
