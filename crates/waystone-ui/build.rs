fn main() {
    println!("cargo:rerun-if-changed=../waystone-app/ui/app.slint");
    println!("cargo:rerun-if-changed=../waystone-app/ui/i18n.slint");
    println!("cargo:rerun-if-changed=../waystone-app/ui/models.slint");
    println!("cargo:rerun-if-changed=../waystone-app/ui/theme.slint");
    println!("cargo:rerun-if-changed=../waystone-app/ui/components/controls.slint");
    println!("cargo:rerun-if-changed=../waystone-app/ui/drawers/approval_modal.slint");
    println!("cargo:rerun-if-changed=../waystone-app/ui/drawers/plugin_config.slint");
    println!("cargo:rerun-if-changed=../waystone-app/ui/drawers/plugin_tools.slint");
    println!("cargo:rerun-if-changed=../../assets/icon.png");

    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("../waystone-app/ui/app.slint", config)
        .expect("Failed to compile Slint UI");
}
