fn main() {
    // dark scroll bars whatever the Windows theme
    let cfg = slint_build::CompilerConfiguration::new().with_bundled_translations("lang").with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/app.slint", cfg).expect("slint");
    // Icon and version info inside Kelp.exe (Explorer, taskbar, shortcuts).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut r = winresource::WindowsResource::new();
        r.set_icon("kelp.ico").set("ProductName", "Kelp").set("FileDescription", "Kelp");
        r.compile().expect("windows resources");
    }
    println!("cargo:rerun-if-changed=kelp.ico");
}
