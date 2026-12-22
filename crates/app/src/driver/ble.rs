//! Real Bluetooth through `fennecpace-ble`: scan, find and connect. Thin on purpose: it cannot be
//! tested on a host without an adapter. "No adapter" and "Bluetooth off" become a visible scan
//! message in the model, never a crash.

use std::time::Duration;

use fennecpace_ble::{Adapter, Advertisement, BleError, BleTransport, DeviceKind};
use fennecpace_scan::abort::Abort;

use crate::model::saved::NOT_FOUND;
use crate::model::{Found, FoundKind, ScanFailure};

/// How long one scan listens.
pub const SCAN_TIME: Duration = Duration::from_secs(5);

/// How long a connect looks for a saved device that no scan of this session found, per
/// adapter. Longer than a scan: a sensor may need a moment on the skin to wake up.
pub const FIND_TIME: Duration = Duration::from_secs(10);

/// A device a connect looked for and saw.
pub struct Located {
    /// Every adapter, as for a scan.
    pub adapters: Vec<Adapter>,
    /// The adapter that saw it.
    pub adapter: Adapter,
    /// What the model gets: live data for its card.
    pub found: Found,
    /// What the check report records.
    pub advertisement: Advertisement,
}

/// A finished scan: the adapters (kept for connecting) and the treadmills and heart-rate
/// sensors found, each with its advertisement (kept for the report of a check).
pub type ScanDone = Result<(Vec<Adapter>, Vec<(Found, Advertisement)>), ScanFailure>;

fn failure(error: &BleError) -> ScanFailure {
    match error {
        BleError::NoAdapter => ScanFailure::NoAdapter,
        other => ScanFailure::Unavailable(other.to_string()),
    }
}

/// Scans every adapter for devices that advertise the Fitness Machine Service (treadmills) or
/// only the Heart Rate Service (heart-rate sensors). `None`: `cancel` was raised, and the scan
/// is stopped.
pub async fn scan(cancel: &Abort) -> Option<ScanDone> {
    match scan_all(cancel).await {
        _ if cancel.is_set() => None,
        done => Some(done),
    }
}

async fn scan_all(cancel: &Abort) -> ScanDone {
    let adapters = fennecpace_ble::adapters().await.map_err(|e| failure(&e))?;
    let mut found = Vec::new();
    let mut last_error = None;
    for adapter in &adapters {
        let mut abort = cancel.clone();
        match adapter
            .scan_unless(SCAN_TIME, async move { abort.wait().await })
            .await
        {
            Err(BleError::Cancelled) => break,
            Ok(list) => found.extend(list.into_iter().filter_map(|ad| {
                let kind = match ad.kind()? {
                    DeviceKind::FitnessMachine => FoundKind::Treadmill,
                    DeviceKind::HeartRateSensor => FoundKind::HeartRateSensor,
                };
                Some((
                    Found {
                        id: ad.id.clone(),
                        kind,
                        name: ad.name.clone(),
                        rssi: ad.rssi,
                    },
                    Advertisement {
                        adapter_index: adapter.index(),
                        ..ad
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

/// Looks for the device `id` on every adapter in turn, scanning each for at most
/// [`FIND_TIME`]. `kind` is what it was saved as; what it advertises now wins. Fails with
/// [`NOT_FOUND`] when no adapter sees it, or with the reason Bluetooth cannot be used.
/// Raising `cancel` stops the search (the scan is stopped too).
pub async fn find(id: &str, kind: FoundKind, cancel: &Abort) -> Result<Located, String> {
    let adapters = fennecpace_ble::adapters().await.map_err(|e| e.plain())?;
    let mut last_error = None;
    for adapter in &adapters {
        let mut abort = cancel.clone();
        match adapter
            .find_unless(id, FIND_TIME, async move { abort.wait().await })
            .await
        {
            Err(BleError::Cancelled) => return Err(BleError::Cancelled.plain()),
            Ok(Some(ad)) => {
                let kind = match ad.kind() {
                    Some(DeviceKind::FitnessMachine) => FoundKind::Treadmill,
                    Some(DeviceKind::HeartRateSensor) => FoundKind::HeartRateSensor,
                    None => kind,
                };
                return Ok(Located {
                    found: Found {
                        // The id it was asked for, which the model and the saved entry know.
                        id: id.to_owned(),
                        kind,
                        name: ad.name.clone(),
                        rssi: ad.rssi,
                    },
                    adapter: adapter.clone(),
                    advertisement: Advertisement {
                        adapter_index: adapter.index(),
                        ..ad
                    },
                    adapters: adapters.clone(),
                });
            }
            Ok(None) => {}
            Err(e) => last_error = Some(e),
        }
    }
    // Typical when Bluetooth is switched off: the adapter exists but cannot scan.
    Err(last_error.map_or_else(|| NOT_FOUND.to_owned(), |e| e.plain()))
}

/// Connects a device seen by `adapter`: a treadmill or a heart-rate sensor. Each call is its
/// own link; a sensor connect never waits for the treadmill's. A failure comes back in plain
/// words for the user. Raising `cancel` abandons the attempt: the platform is asked to drop it
/// (see [`Adapter::connect_unless`]).
pub async fn connect(adapter: Adapter, id: String, cancel: &Abort) -> Result<BleTransport, String> {
    let mut abort = cancel.clone();
    let connection = adapter
        .connect_unless(&id, async move { abort.wait().await })
        .await
        .map_err(|e| e.plain())?;
    if let Some(reason) = &connection.mtu_refused {
        eprintln!(
            "fennecpace: {id} refused a larger MTU ({reason}); using the default of {} bytes",
            connection.mtu
        );
    }
    Ok(connection.transport)
}
