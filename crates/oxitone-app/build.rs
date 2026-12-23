//! Compiles the Slint window into the program.

fn main() {
    // Fluent follows the desktop's light or dark colour scheme.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/main.slint", config).expect("compiling the Slint UI");
}
