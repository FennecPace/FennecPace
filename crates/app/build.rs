//! Compiles the Slint UI. Entry file and edition come from `slint-project.json`.

fn main() -> Result<(), slint_build::CompileError> {
    slint_build::compile("slint-project.json")
}
