//! Donne à l'exécutable Windows son icône et son nom.

fn main() {
    println!("cargo::rerun-if-changed=assets/kernos.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    winresource::WindowsResource::new()
        .set_icon("assets/kernos.ico")
        .set("ProductName", "Kernos")
        .set("FileDescription", "Kernos")
        .compile()
        .expect("ressources Windows");
}
