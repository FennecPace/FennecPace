//! Compiles the Slint UI. Entry file and edition come from `slint-project.json`. For Windows it
//! also puts the icon into the program file, where Explorer and the task bar read it.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Debug builds (tests) carry the element names and ids the UI tests look elements up by.
    let debug = std::env::var("PROFILE").is_ok_and(|p| p == "debug");
    slint_build::compile_with_config(
        "slint-project.json",
        slint_build::CompilerConfiguration::new().with_debug_info(debug),
    )?;
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        let icon = "../../packaging/icons/fennecpace.ico";
        println!("cargo:rerun-if-changed={icon}");
        match winresource::WindowsResource::new().set_icon(icon).compile() {
            // A check from another system may have no resource compiler; say so and go on.
            Err(e) if !cfg!(windows) => {
                println!("cargo:warning=the program file gets no icon: {e}");
            }
            result => result?,
        }
    }
    Ok(())
}
