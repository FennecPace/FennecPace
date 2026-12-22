//! Adapters, scanning and connecting, on top of btleplug.
//!
//! This layer only translates between btleplug and the plain types of this crate. It cannot be
//! tested without a Bluetooth adapter and a peripheral, so it holds no logic worth testing.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use btleplug::api::{Central as _, Manager as _, Peripheral as _, ScanFilter};
use btleplug::platform::{self, Peripheral, PeripheralId};

use crate::error::{BleError, mtu_refused};
use crate::gatt::{GattCharacteristic, GattService, GattTable, Properties};
use crate::trace;
use crate::transport::BleTransport;

/// How long [`Adapter::connect`] waits for the link.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// How long [`Adapter::connect`] scans for a device the adapter does not list and cannot name
/// from memory.
pub const FIND_TIMEOUT: Duration = Duration::from_secs(10);

/// How long [`Adapter::connect`] waits for service discovery.
pub const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(20);

/// The platform ids of the devices seen since the program started, by [`Advertisement::id`].
///
/// btleplug drops a device from the adapter's list on every disconnect (Android, Windows), and
/// the Linux service forgets an unpaired one a while after it. Without this memory a link that
/// ended could not be made again before the next scan.
static SEEN: Mutex<Option<HashMap<String, PeripheralId>>> = Mutex::new(None);

fn remember(peripheral: &Peripheral) {
    let id = peripheral.id();
    SEEN.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_default()
        .insert(id.to_string(), id);
}

fn remembered(device: &str) -> Option<PeripheralId> {
    SEEN.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()?
        .get(device)
        .cloned()
}

/// A local Bluetooth adapter.
#[derive(Debug, Clone)]
pub struct Adapter {
    inner: platform::Adapter,
    index: usize,
}

/// What one advertising device looked like during a scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advertisement {
    /// Index of the adapter that saw it, as in [`adapters`].
    pub adapter_index: usize,
    /// Platform peripheral id: the D-Bus device path on Linux, the address on Windows. Pass it to
    /// [`Adapter::connect`].
    pub id: String,
    /// Bluetooth device address as reported by the platform.
    pub address: String,
    /// Advertised local name, if any.
    pub name: Option<String>,
    /// Last received signal strength in dBm, if the platform has one.
    pub rssi: Option<i16>,
    /// Advertised transmit power level in dBm, if any.
    pub tx_power: Option<i16>,
    /// Advertised service UUIDs, sorted.
    pub services: Vec<u128>,
    /// Manufacturer specific data by company identifier, sorted.
    pub manufacturer_data: Vec<(u16, Vec<u8>)>,
    /// Service data by service UUID, sorted.
    pub service_data: Vec<(u128, Vec<u8>)>,
}

impl Advertisement {
    /// Whether the device advertises this service.
    #[must_use]
    pub fn advertises(&self, service: u128) -> bool {
        self.services.contains(&service)
    }
}

/// A connected peripheral: its transport and its GATT table.
#[derive(Debug)]
pub struct Connection {
    /// The link, implementing `fennecpace_ftms::transport::Transport`.
    pub transport: BleTransport,
    /// Services found by discovery.
    pub gatt: GattTable,
    /// ATT MTU the platform reports for the link. Platforms that do not track it report 23.
    pub mtu: u16,
    /// Set when the device refused the larger MTU that btleplug asks for after connecting on
    /// Android: the platform's text. The link then works with the default MTU of 23 bytes,
    /// which [`Self::mtu`] reports.
    pub mtu_refused: Option<String>,
}

/// Every Bluetooth adapter of the system, indexed in platform order.
///
/// # Errors
///
/// [`BleError::Unavailable`] if the platform Bluetooth service cannot be reached,
/// [`BleError::NoAdapter`] if it reports no adapter, [`BleError::Platform`] on Android before
/// [`crate::android::init`] succeeded or while the Bluetooth permission is missing.
pub async fn adapters() -> Result<Vec<Adapter>, BleError> {
    // btleplug panics on Android when its Java side was not started.
    #[cfg(target_os = "android")]
    crate::android::check_ready()?;
    let manager = platform::Manager::new()
        .await
        .map_err(BleError::Unavailable)?;
    let list = manager.adapters().await.map_err(BleError::Unavailable)?;
    if list.is_empty() {
        return Err(BleError::NoAdapter);
    }
    Ok(list
        .into_iter()
        .enumerate()
        .map(|(index, inner)| Adapter { inner, index })
        .collect())
}

impl Adapter {
    /// Position in the list returned by [`adapters`].
    #[must_use]
    pub const fn index(&self) -> usize {
        self.index
    }

    /// Platform-specific description of the adapter, for logs only.
    ///
    /// # Errors
    ///
    /// [`BleError::Backend`] if the platform cannot describe it.
    pub async fn info(&self) -> Result<String, BleError> {
        self.inner
            .adapter_info()
            .await
            .map_err(BleError::backend("adapter info"))
    }

    /// Scans without a filter for `duration` and returns every device seen, in platform order.
    ///
    /// No filter, so that devices advertising only RSC or Heart Rate show up too.
    ///
    /// # Errors
    ///
    /// [`BleError::Backend`] if the scan cannot be started or the results cannot be listed.
    pub async fn scan(&self, duration: Duration) -> Result<Vec<Advertisement>, BleError> {
        self.scan_unless(duration, std::future::pending()).await
    }

    /// [`Self::scan`] that ends early when `cancel` completes: the scan is stopped, which
    /// dropping the future alone does not do on every platform, and [`BleError::Cancelled`]
    /// returned.
    ///
    /// # Errors
    ///
    /// As [`Self::scan`], and [`BleError::Cancelled`].
    pub async fn scan_unless<C>(
        &self,
        duration: Duration,
        cancel: C,
    ) -> Result<Vec<Advertisement>, BleError>
    where
        C: Future<Output = ()>,
    {
        self.inner
            .start_scan(ScanFilter::default())
            .await
            .map_err(BleError::backend("start scan"))?;
        let cancelled = tokio::time::timeout(duration, cancel).await.is_ok();
        self.stop_scan().await;
        if cancelled {
            return Err(BleError::Cancelled);
        }
        let peripherals = self
            .inner
            .peripherals()
            .await
            .map_err(BleError::backend("list peripherals"))?;
        let mut seen = Vec::with_capacity(peripherals.len());
        for peripheral in peripherals {
            remember(&peripheral);
            seen.push(self.advertisement(&peripheral).await);
        }
        Ok(seen)
    }

    /// Looks for one device: scans without a filter until the adapter lists `device` (an
    /// [`Advertisement::id`] or an address, as for [`Self::connect`]) or `within` has passed.
    /// `None`: not seen. Afterwards [`Self::connect`] can connect it.
    ///
    /// For a device saved in an earlier session, which a connect needs the adapter to know. On
    /// Linux the system may already list a device it knows from before; that counts as seen,
    /// and if it is switched off the connect fails instead.
    ///
    /// # Errors
    ///
    /// [`BleError::Backend`] if the scan cannot be started or the devices cannot be listed.
    pub async fn find(
        &self,
        device: &str,
        within: Duration,
    ) -> Result<Option<Advertisement>, BleError> {
        self.find_unless(device, within, std::future::pending())
            .await
    }

    /// [`Self::find`] that ends early when `cancel` completes: the scan is stopped and
    /// [`BleError::Cancelled`] returned.
    ///
    /// # Errors
    ///
    /// As [`Self::find`], and [`BleError::Cancelled`].
    pub async fn find_unless<C>(
        &self,
        device: &str,
        within: Duration,
        cancel: C,
    ) -> Result<Option<Advertisement>, BleError>
    where
        C: Future<Output = ()>,
    {
        /// How often the adapter's list is looked at during the scan.
        const POLL: Duration = Duration::from_millis(250);
        let mut cancel = std::pin::pin!(cancel);
        self.inner
            .start_scan(ScanFilter::default())
            .await
            .map_err(BleError::backend("start scan"))?;
        let deadline = tokio::time::Instant::now() + within;
        let look = async {
            loop {
                match self.listed(device).await {
                    Ok(Some(peripheral)) => break Ok(Some(peripheral)),
                    Ok(None) if tokio::time::Instant::now() >= deadline => break Ok(None),
                    Ok(None) => tokio::time::sleep(POLL).await,
                    Err(error) => break Err(error),
                }
            }
        };
        let seen = tokio::select! {
            biased;
            () = &mut cancel => Err(BleError::Cancelled),
            seen = look => seen,
        };
        self.stop_scan().await;
        match seen? {
            Some(peripheral) => Ok(Some(self.advertisement(&peripheral).await)),
            None => Ok(None),
        }
    }

    /// Stops the scan. A failed stop leaves the adapter scanning, which costs power but no
    /// correctness: what was found stands, so it only goes into the trace.
    async fn stop_scan(&self) {
        if let Err(error) = self.inner.stop_scan().await {
            trace::note(format!("stopping the scan failed: {error}"));
        }
    }

    /// The peripheral the adapter lists for `device`, if any.
    async fn listed(&self, device: &str) -> Result<Option<Peripheral>, BleError> {
        let peripherals = self
            .inner
            .peripherals()
            .await
            .map_err(BleError::backend("list peripherals"))?;
        let found = peripherals.into_iter().find(|p| matches(p, device));
        if let Some(peripheral) = &found {
            remember(peripheral);
        }
        Ok(found)
    }

    /// The peripheral to connect for `device`: the listed one, else one made from the id an
    /// earlier scan of this process saw (not on Linux), else the one a scan finds within
    /// [`FIND_TIMEOUT`].
    async fn reach<C>(&self, device: &str, label: &str, cancel: C) -> Result<Peripheral, BleError>
    where
        C: Future<Output = ()>,
    {
        if let Some(peripheral) = self.listed(device).await? {
            return Ok(peripheral);
        }
        if let Some(id) = remembered(device)
            && let Ok(peripheral) = self.inner.add_peripheral(&id).await
        {
            trace::note(format!(
                "{label}: the adapter no longer lists the device; taken from memory"
            ));
            return Ok(peripheral);
        }
        trace::note(format!(
            "{label}: the adapter does not list the device; scanning for it"
        ));
        self.find_unless(device, FIND_TIMEOUT, cancel).await?;
        self.listed(device)
            .await?
            .ok_or_else(|| BleError::DeviceNotFound(device.to_owned()))
    }

    async fn advertisement(&self, peripheral: &Peripheral) -> Advertisement {
        // A device whose properties cannot be read is still listed, with what is known.
        let props = peripheral.properties().await.ok().flatten();
        let mut adv = Advertisement {
            adapter_index: self.index,
            id: peripheral.id().to_string(),
            address: peripheral.address().to_string(),
            name: None,
            rssi: None,
            tx_power: None,
            services: Vec::new(),
            manufacturer_data: Vec::new(),
            service_data: Vec::new(),
        };
        if let Some(p) = props {
            adv.name = p.local_name.or(p.advertisement_name);
            adv.rssi = p.rssi;
            adv.tx_power = p.tx_power_level;
            let services: BTreeSet<u128> = p.services.iter().map(|u| u.as_u128()).collect();
            adv.services = services.into_iter().collect();
            adv.manufacturer_data = p.manufacturer_data.into_iter().collect();
            adv.manufacturer_data.sort();
            adv.service_data = p
                .service_data
                .into_iter()
                .map(|(u, v)| (u.as_u128(), v))
                .collect();
            adv.service_data.sort();
        }
        adv
    }

    /// Connects to a device, discovers its services and returns the link. A device the adapter
    /// does not list (any more) is looked for first, see [`FIND_TIMEOUT`].
    ///
    /// `device` is an [`Advertisement::id`] or an address; addresses compare case-insensitively.
    ///
    /// # Errors
    ///
    /// [`BleError::DeviceNotFound`] if the device is not listed and was not found,
    /// [`BleError::TimedOut`] if connecting or discovery takes longer than [`CONNECT_TIMEOUT`] or
    /// [`DISCOVERY_TIMEOUT`], [`BleError::Backend`] for other failures.
    pub async fn connect(&self, device: &str) -> Result<Connection, BleError> {
        self.connect_unless(device, std::future::pending()).await
    }

    /// [`Self::connect`] that the caller can abandon: when `cancel` completes before the link
    /// is set up, the platform is asked to drop the attempt or the half-made link
    /// ([`Peripheral::disconnect`]: on Linux the system Bluetooth service's disconnect, which
    /// also ends a connect in progress; on Android the GATT disconnect, documented to cancel a
    /// connection attempt in progress; on Windows the device object is released) and
    /// [`BleError::Cancelled`] is
    /// returned. Dropping the future alone would leave the platform's attempt running.
    ///
    /// # Errors
    ///
    /// As [`Self::connect`], and [`BleError::Cancelled`].
    pub async fn connect_unless<C>(&self, device: &str, cancel: C) -> Result<Connection, BleError>
    where
        C: Future<Output = ()>,
    {
        let mut cancel = std::pin::pin!(cancel);
        let label = link_label();
        let peripheral = match self.reach(device, &label, cancel.as_mut()).await {
            Ok(peripheral) => peripheral,
            Err(error) => {
                // The error's own text names the device's id, which stays out of the trace.
                let why = match &error {
                    BleError::DeviceNotFound(_) => "device not found by the adapter".to_owned(),
                    other => other.to_string(),
                };
                trace::note(format!("{label}: connect: {why}"));
                return Err(error);
            }
        };
        let name = peripheral
            .properties()
            .await
            .ok()
            .flatten()
            .and_then(|p| p.local_name.or(p.advertisement_name));
        let was_connected = peripheral.is_connected().await;
        trace::note(format!(
            "{label}: connect to {:?}; platform says connected before: {}",
            name.as_deref().unwrap_or("(no name)"),
            answer(&was_connected)
        ));
        // Subscribe to adapter events before connecting so no disconnect event is missed.
        let events = self
            .inner
            .events()
            .await
            .map_err(BleError::backend("adapter events"))?;
        let started = std::time::Instant::now();
        let linked = tokio::select! {
            biased;
            () = &mut cancel => None,
            linked = connect_link(&peripheral) => Some(linked),
        };
        let Some(linked) = linked else {
            trace::note(format!(
                "{label}: connect cancelled after {} ms",
                ms(started)
            ));
            abandon(&peripheral).await;
            return Err(BleError::Cancelled);
        };
        let mtu_refused = match linked {
            Ok(mtu_refused) => {
                trace::note(format!(
                    "{label}: connected after {} ms{}",
                    ms(started),
                    mtu_refused
                        .as_deref()
                        .map(|why| format!("; larger MTU refused: {why}"))
                        .unwrap_or_default()
                ));
                mtu_refused
            }
            Err(error) => {
                trace::note(format!(
                    "{label}: connect failed after {} ms: {error}",
                    ms(started)
                ));
                return Err(error);
            }
        };
        let started = std::time::Instant::now();
        let discovered = tokio::select! {
            biased;
            () = &mut cancel => Err(BleError::Cancelled),
            discovered = timed(
                "service discovery",
                DISCOVERY_TIMEOUT,
                peripheral.discover_services(),
            ) => discovered,
        };
        if let Err(error) = discovered {
            trace::note(format!(
                "{label}: service discovery failed after {} ms: {error}; platform says connected: {}",
                ms(started),
                answer(&peripheral.is_connected().await)
            ));
            // Best effort: do not leave a half-set-up link open.
            abandon(&peripheral).await;
            return Err(error);
        }
        let gatt = gatt_table(&peripheral);
        let mtu = peripheral.mtu();
        trace::note(format!(
            "{label}: services discovered after {} ms: {} service(s), {} characteristic(s), MTU {mtu}; services: {}",
            ms(started),
            gatt.services.len(),
            gatt.characteristics().count(),
            gatt.services
                .iter()
                .map(|s| trace::short(s.uuid))
                .collect::<Vec<_>>()
                .join(" ")
        ));
        let transport = match BleTransport::new(peripheral.clone(), events, label).await {
            Ok(transport) => transport,
            Err(error) => {
                abandon(&peripheral).await;
                return Err(error);
            }
        };
        Ok(Connection {
            transport,
            gatt,
            mtu,
            mtu_refused,
        })
    }
}

/// A name for the next link in the trace: links are numbered for the life of the process.
fn link_label() -> String {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    format!(
        "link {}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

fn ms(since: std::time::Instant) -> u128 {
    since.elapsed().as_millis()
}

/// The platform's answer to "is it connected?" for a trace line.
pub(crate) fn answer(connected: &Result<bool, btleplug::Error>) -> String {
    match connected {
        Ok(true) => "yes".to_owned(),
        Ok(false) => "no".to_owned(),
        Err(error) => format!("no answer ({error})"),
    }
}

/// Whether `peripheral` is `device`: its id, or its address in any letter case.
fn matches(peripheral: &Peripheral, device: &str) -> bool {
    peripheral.id().to_string() == device
        || peripheral
            .address()
            .to_string()
            .eq_ignore_ascii_case(device)
}

/// Connects the link. The carried copy of btleplug (`vendor/btleplug/FENNECPACE.md`) no longer
/// asks for a larger MTU, so the refusal below should not come up. It stays handled because
/// nothing would tell if a later copy asked again: the connect would then fail on devices that
/// refuse.
///
/// On Android the published btleplug asks for a larger MTU right after connecting and
/// fails the whole connect when the device refuses it, although the link is up. That refusal is
/// not fatal here: when the link is still connected, it goes on with the default MTU, and the
/// platform's text is returned. Every other failure is.
///
/// Sound because btleplug's Java side ends the refused MTU request like any failed command (it
/// wakes the future with the error and runs the next queued command) and leaves the link
/// connected; the default MTU is all Heart Rate and FTMS need.
async fn connect_link(peripheral: &Peripheral) -> Result<Option<String>, BleError> {
    let result = match tokio::time::timeout(CONNECT_TIMEOUT, peripheral.connect()).await {
        Ok(result) => result,
        Err(_elapsed) => {
            // The platform's attempt outlives the dropped future: end it.
            abandon(peripheral).await;
            return Err(BleError::TimedOut {
                what: "connect",
                after: CONNECT_TIMEOUT,
            });
        }
    };
    match result {
        Ok(()) => Ok(None),
        Err(error) if mtu_refused(&error) && peripheral.is_connected().await.unwrap_or(false) => {
            Ok(Some(error.to_string()))
        }
        Err(error) => Err(BleError::backend("connect")(error)),
    }
}

/// Asks the platform to end a connect in progress or a half-made link. Best effort: a failure
/// (typically "not connected") changes nothing.
async fn abandon(peripheral: &Peripheral) {
    let _ignored = peripheral.disconnect().await;
}

async fn timed<F>(what: &'static str, after: Duration, future: F) -> Result<(), BleError>
where
    F: Future<Output = btleplug::Result<()>>,
{
    match tokio::time::timeout(after, future).await {
        Ok(result) => result.map_err(BleError::backend(what)),
        Err(_elapsed) => Err(BleError::TimedOut { what, after }),
    }
}

fn gatt_table(peripheral: &Peripheral) -> GattTable {
    GattTable {
        services: peripheral
            .services()
            .into_iter()
            .map(|service| GattService {
                uuid: service.uuid.as_u128(),
                primary: service.primary,
                characteristics: service
                    .characteristics
                    .into_iter()
                    .map(|c| GattCharacteristic {
                        uuid: c.uuid.as_u128(),
                        properties: Properties::from_bits(c.properties.bits()),
                        descriptors: c
                            .descriptors
                            .into_iter()
                            .map(|d| d.uuid.as_u128())
                            .collect(),
                    })
                    .collect(),
            })
            .collect(),
    }
}
