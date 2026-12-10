//! Bluetooth Fitness Machine Service (FTMS): pure codec, GATT session and transport interface.
//!
//! Layering (bottom up):
//!
//! - [`uuid`]: assigned numbers for the services and characteristics FennecPace uses.
//! - [`codec`]: pure encoders and decoders for FTMS payloads. No I/O.
//! - [`transport`]: the interface that the real BLE transport (`fennecpace-ble`) and the
//!   fake treadmill (`fennecpace-sim`) both implement.
//! - [`session`]: the GATT sequence and the one-command-in-flight queue, on top of a transport.
//!
//! Everything protocol-specific here comes from the FTMS 1.0 specification, the GATT
//! Specification Supplement, Assigned Numbers and the Core Specification Supplement, cited per
//! item, not from any third-party app. Facts not checked against a source carry an `Unverified`
//! comment.

pub mod codec;
pub mod session;
pub mod transport;
pub mod uuid;
