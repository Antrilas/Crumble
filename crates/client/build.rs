fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/main.slint", config).expect("Oberfläche fehlerhaft");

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
