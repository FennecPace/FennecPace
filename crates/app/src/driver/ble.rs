//! Real Bluetooth through `fennecpace-ble`: scan and connect. Thin on purpose: it cannot be
//! tested on a host without an adapter. "No adapter" and "Bluetooth off" become a visible scan
//! message in the model, never a crash.

use std::time::Duration;

use fennecpace_ble::{Adapter, BleError, BleTransport, DeviceKind};

use crate::model::{Found, FoundKind, ScanFailure};

/// How long one scan listens.
pub const SCAN_TIME: Duration = Duration::from_secs(5);

/// A finished scan: the adapters (kept for connecting) and the treadmills and heart-rate
/// sensors found.
pub type ScanDone = Result<(Vec<Adapter>, Vec<(usize, Found)>), ScanFailure>;

fn failure(error: &BleError) -> ScanFailure {
    match error {
        BleError::NoAdapter => ScanFailure::NoAdapter,
        other => ScanFailure::Unavailable(other.to_string()),
    }
}

/// Scans every adapter for devices that advertise the Fitness Machine Service (treadmills) or
/// only the Heart Rate Service (heart-rate sensors).
pub async fn scan() -> ScanDone {
    let adapters = fennecpace_ble::adapters().await.map_err(|e| failure(&e))?;
    let mut found = Vec::new();
    let mut last_error = None;
    for adapter in &adapters {
        match adapter.scan(SCAN_TIME).await {
            Ok(list) => found.extend(list.into_iter().filter_map(|ad| {
                let kind = match ad.kind()? {
                    DeviceKind::FitnessMachine => FoundKind::Treadmill,
                    DeviceKind::HeartRateSensor => FoundKind::HeartRateSensor,
                };
                Some((
                    adapter.index(),
                    Found {
                        id: ad.id,
                        kind,
                        name: ad.name,
                        rssi: ad.rssi,
                    },
                ))
            })),
            Err(e) => last_error = Some(e),
        }
    }
    if found.is_empty()
        && let Some(e) = last_error
    {
        // Typical when Bluetooth is switched off: the adapter exists but cannot scan.
        return Err(failure(&e));
    }
    Ok((adapters, found))
}

/// Connects a device seen by `adapter`: a treadmill or a heart-rate sensor. Each call is its
/// own link; a sensor connect never waits for the treadmill's.
pub async fn connect(adapter: Adapter, id: String) -> Result<BleTransport, String> {
    adapter
        .connect(&id)
        .await
        .map(|connection| connection.transport)
        .map_err(|e| e.to_string())
}
