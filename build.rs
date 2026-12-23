//! Icône de l'exécutable, vue par l'Explorateur et la recherche Windows.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    winresource::WindowsResource::new()
        .set_icon("assets/icon.ico")
        .compile()
        .expect("icône de l'exécutable");
}
