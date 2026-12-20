#[cfg(target_os = "windows")]
fn parse_pe_version(raw: &str) -> u64 {
    let clean = raw.trim().trim_start_matches(['v', 'V']);
    let base = clean.split('-').next().unwrap_or(clean);
    let mut parts = base.split('.').map(|p| p.parse::<u16>().unwrap_or(0));
    let major = parts.next().unwrap_or(0) as u64;
    let minor = parts.next().unwrap_or(0) as u64;
    let patch = parts.next().unwrap_or(0) as u64;
    let build = parts.next().unwrap_or(0) as u64;
    (major << 48) | (minor << 32) | (patch << 16) | build
}

fn main() {
    println!("cargo:rerun-if-changed=ui");
    println!("cargo:rerun-if-changed=ui/app.slint");
    println!("cargo:rerun-if-changed=../../assets/waystone.ico");
    println!("cargo:rerun-if-changed=../../assets/icon.png");
    println!("cargo:rerun-if-env-changed=WAYSTONE_RELEASE_VERSION");

    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/app.slint", config)
        .expect("Failed to compile Slint UI");

    #[cfg(target_os = "windows")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let ver_str = std::env::var("WAYSTONE_RELEASE_VERSION")
            .ok()
            .map(|s| s.trim().trim_start_matches(['v', 'V']).to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
        let ver_u64 = parse_pe_version(&ver_str);

        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/waystone.ico");
        res.set("ProductName", "Waystone");
        res.set("FileDescription", "Waystone — Skill & MCP Gateway");
        res.set("FileVersion", &ver_str);
        res.set("ProductVersion", &ver_str);
        res.set_version_info(winresource::VersionInfo::FILEVERSION, ver_u64);
        res.set_version_info(winresource::VersionInfo::PRODUCTVERSION, ver_u64);
        res.compile().expect("Failed to compile Windows icon resource");
    }
}
