fn main() {
    slint_build::compile_with_config("../ui/phase3.slint", embedded())
        .expect("compile Phase 3 Slint scene");
    // Only the web page draws the badge: the firmware embeds neither its scene nor its font.
    if std::env::var_os("CARGO_FEATURE_BADGE").is_some() {
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
        slint_build::compile_with_output_path(
            "../ui/badge.slint",
            out.join("badge.rs"),
            embedded(),
        )
        .expect("compile the badge Slint scene");
        // Unlike `compile_with_config`, this does not tell Cargo which files it read.
        for file in [
            "badge.slint",
            "stack_tokens.slint",
            "stack-ui/Figtree-Variable.ttf",
        ] {
            println!("cargo:rerun-if-changed=../ui/{file}");
        }
    }
}

fn embedded() -> slint_build::CompilerConfiguration {
    slint_build::CompilerConfiguration::new()
        .embed_resources(slint_build::EmbedResourcesKind::EmbedForSoftwareRenderer)
}
