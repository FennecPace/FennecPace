//! Sync of a user's data between devices through a server of their own.
//!
//! - [`protocol`]: what app and server say to each other.
//! - [`merge`]: what one device does with the server's changes and what it sends. The server
//!   only stores records and never merges; every device merges by the same rules.
//! - [`link`]: the text in the QR code that adds a device.
//! - [`password`]: what the password of an account needs.
//!
//! Nothing here does I/O or asks for the time.

pub mod link;
pub mod merge;
pub mod password;
pub mod protocol;
