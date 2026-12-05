fn main() {
    let debug_info = std::env::var("PROFILE").as_deref() == Ok("debug")
        || std::env::var_os("SLINT_EMIT_DEBUG_INFO").is_some();
    let config = slint_build::CompilerConfiguration::new()
        .with_edition((1, 19))
        .with_debug_info(debug_info);
    slint_build::compile_with_config("ui/mobile_app.slint", config)
        .expect("compile konnext-mobile Slint UI");
}
