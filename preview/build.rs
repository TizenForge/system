fn main() {
    let config = slint_build::CompilerConfiguration::new().with_library_paths(tizenforge_ui::library_paths());
    slint_build::compile_with_config("../crates/tizenforge-system-settings/ui/app.slint", config).unwrap();
}
