fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/main.slint", config).expect("Oberfläche fehlerhaft");

    // Der Schlüssel für Klipy steht nie im Quelltext. Beim Release kommt er aus den Secrets von
    // GitHub, hier aus einer Datei, die Git nicht kennt.
    const KEY_FILE: &str = "../../crumble_klipy.txt";
    println!("cargo:rerun-if-env-changed=KLIPY_KEY");
    if let Ok(key) = std::fs::read_to_string(KEY_FILE) {
        println!("cargo:rerun-if-changed={KEY_FILE}");
        println!("cargo:rustc-env=KLIPY_KEY={}", key.trim());
    }

    // Symbol und Name der EXE für Explorer und Task-Manager. `icon.ico` ist `icon.svg` in den
    // üblichen Größen.
    println!("cargo:rerun-if-changed=ui/icon.ico");
    winresource::WindowsResource::new()
        .set_icon("ui/icon.ico")
        .set("ProductName", "Crumble")
        .set("FileDescription", "Crumble")
        .compile()
        .expect("Symbol lässt sich nicht einbinden");
}
