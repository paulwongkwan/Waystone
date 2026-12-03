fn main() {
    println!("cargo:rerun-if-changed=ui/app.slint");
    println!("cargo:rerun-if-changed=../../assets/waystone.ico");
    println!("cargo:rerun-if-changed=../../assets/icon.png");

    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/app.slint", config)
        .expect("Failed to compile Slint UI");

    #[cfg(target_os = "windows")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/waystone.ico");
        res.set("ProductName", "Waystone");
        res.set("FileDescription", "Waystone — Skill & MCP Gateway");
        res.compile().expect("Failed to compile Windows icon resource");
    }
}
