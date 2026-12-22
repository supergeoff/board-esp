fn main() {
    slint_build::compile_with_config(
        "../ui/phase3.slint",
        slint_build::CompilerConfiguration::new()
            .embed_resources(slint_build::EmbedResourcesKind::EmbedForSoftwareRenderer),
    )
    .expect("compile Phase 3 Slint scene");
}
