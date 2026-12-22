//! The privacy policy shown in Settings, About, "Privacy". It is part of the program, so it
//! can be read offline and always fits the installed version. The website carries the same
//! text for the app store: change both together.

use slint::ComponentHandle;

use crate::ui;

/// The policy: paragraphs, underlined headings and "- " lists, as
/// [`crate::licences::reflow`] reads them.
pub const POLICY: &str = include_str!("privacy.txt");

/// Shows the policy in `window`, its paragraphs wrapped at the window's width.
pub fn show(window: &ui::AppWindow) {
    window
        .global::<ui::Settings>()
        .set_privacy(crate::licences::reflow(POLICY).into());
}
