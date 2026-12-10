//! Starts the real binary the way a user does, with the default platform selection.
//!
//! The smoke test installs the testing backend itself, so it cannot notice start-up code that
//! needs a platform before one is selected.

use std::process::Command;

/// On a host without a display the app must fail because of the missing display, which proves it
/// got as far as selecting a platform. With a display it would open a window, so the test only
/// runs headless.
#[test]
fn binary_selects_a_platform_before_anything_needs_one() -> std::io::Result<()> {
    if std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some() {
        eprintln!("skipped: a display is available, the app would open a window");
        return Ok(());
    }
    let output = Command::new(env!("CARGO_BIN_EXE_fennecpace"))
        .env(
            "FENNECPACE_CONFIG_DIR",
            std::env::temp_dir().join("fennecpace-startup-test"),
        )
        .output()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("No default Slint platform"),
        "start-up used the platform before selecting one: {stderr}"
    );
    assert!(
        !output.status.success(),
        "expected a start-up failure without a display, got success"
    );
    Ok(())
}
