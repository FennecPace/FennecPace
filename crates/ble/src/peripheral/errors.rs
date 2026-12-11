//! Errors both ways between the pod and BlueZ, as plain data: a D-Bus error name from a call
//! the pod made becomes a state for the status line, and an answer the pod gives a watch
//! becomes the D-Bus error BlueZ turns into an ATT error.
//!
//! Only error *names* are used, never their messages: a BlueZ message can hold a device path,
//! and so a Bluetooth address.

use super::PeripheralState;

/// Status: no adapter.
pub const NO_ADAPTER: &str = "this computer has no Bluetooth adapter";
/// Status: the adapter is powered off.
pub const BLUETOOTH_OFF: &str = "Bluetooth is off";
/// Status: `bluetoothd` does not own its bus name.
pub const NO_BLUETOOTHD: &str = "the Bluetooth service (bluetoothd) is not running";
/// Status: no system bus.
pub const NO_SYSTEM_BUS: &str = "the system bus cannot be reached";
/// Status: the adapter has no LE advertising manager (no LE, or `ControllerMode = bredr`).
pub const CANNOT_ADVERTISE: &str = "this computer's Bluetooth cannot advertise";
/// Status: BlueZ refused the advertisement.
pub const ADVERTISING_REFUSED: &str = "Bluetooth refused the advertisement";
/// Status: no free advertising instance.
pub const NO_ADVERTISING_SLOT: &str = "Bluetooth has no free advertising slot";
/// Status: the bus policy refused a call.
pub const ACCESS_DENIED: &str = "the system refused access to Bluetooth";
/// Status: BlueZ did not answer in time.
pub const NO_ANSWER: &str = "Bluetooth did not answer";
/// Status (Windows): the adapter has no peripheral role
/// (`BluetoothAdapter.IsPeripheralRoleSupported` false).
pub const CANNOT_ACT_AS_SENSOR: &str = "this computer's Bluetooth cannot act as a sensor";
/// Status (Windows): Bluetooth access is switched off for apps (`BluetoothError.DisabledByUser`,
/// `ConsentRequired`).
pub const ACCESS_OFF: &str = "Bluetooth access is turned off in the privacy settings";
/// Status (Windows): another program holds the resource (`BluetoothError.ResourceInUse`).
pub const IN_USE: &str = "Bluetooth is in use by another program";
/// Status (Windows): a policy blocks the service (`BluetoothError.DisabledByPolicy`).
pub const BLOCKED: &str = "Windows blocks this Bluetooth service";

/// The call that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Connecting to the system bus (Linux).
    Connect,
    /// Finding the adapter: BlueZ's objects (`GetManagedObjects`), or on Windows
    /// `BluetoothAdapter.GetDefaultAsync` and its radio.
    Objects,
    /// Watching BlueZ's signals (`AddMatch`) or the radio's state (Windows).
    Watch,
    /// `org.bluez.GattManager1.RegisterApplication`, or on Windows creating the service and
    /// its characteristics (`GattServiceProvider.CreateAsync`, `CreateCharacteristicAsync`).
    Application,
    /// `org.bluez.LEAdvertisingManager1.RegisterAdvertisement`, or on Windows
    /// `GattServiceProvider.StartAdvertising`.
    Advertisement,
}

impl Step {
    /// The step in a note.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Connect => "connecting to the system bus",
            Self::Objects => "listing Bluetooth adapters",
            Self::Watch => "watching Bluetooth",
            Self::Application => "registering the application",
            Self::Advertisement => "registering the advertisement",
        }
    }
}

/// Longest error name kept.
const MAX_NAME: usize = 80;

/// A D-Bus error name fit for a note: only the characters a valid error name has (letters,
/// digits, `.`, `_`), at most 80 of them; "unknown" when nothing is left.
#[must_use]
pub fn clean_name(name: &str) -> String {
    let kept: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '_')
        .take(MAX_NAME)
        .collect();
    if kept.is_empty() {
        "unknown".to_owned()
    } else {
        kept
    }
}

/// The state for the error `name` of `step`. Only the name decides; see the module docs.
#[must_use]
pub fn state_for(step: Step, name: &str) -> PeripheralState {
    use PeripheralState::{Failed, Unavailable};
    let short = name.rsplit('.').next().unwrap_or_default();
    match (step, name, short) {
        // `bluetoothd` gone or never started (and not activatable).
        (_, "org.freedesktop.DBus.Error.ServiceUnknown", _)
        | (_, "org.freedesktop.DBus.Error.NameHasNoOwner", _) => {
            Unavailable(NO_BLUETOOTHD.to_owned())
        }
        (Step::Connect, _, _) => Unavailable(NO_SYSTEM_BUS.to_owned()),
        (_, "org.freedesktop.DBus.Error.AccessDenied", _) => Failed(ACCESS_DENIED.to_owned()),
        (_, "org.freedesktop.DBus.Error.NoReply" | "org.freedesktop.DBus.Error.Timeout", _) => {
            Failed(NO_ANSWER.to_owned())
        }
        (_, "org.bluez.Error.NotReady", _) => Unavailable(BLUETOOTH_OFF.to_owned()),
        // The adapter object went away between listing and registering, or never had the
        // manager interface.
        (
            Step::Advertisement,
            "org.freedesktop.DBus.Error.UnknownMethod"
            | "org.freedesktop.DBus.Error.UnknownInterface"
            | "org.freedesktop.DBus.Error.UnknownObject",
            _,
        ) => Unavailable(CANNOT_ADVERTISE.to_owned()),
        (
            _,
            "org.freedesktop.DBus.Error.UnknownMethod"
            | "org.freedesktop.DBus.Error.UnknownInterface"
            | "org.freedesktop.DBus.Error.UnknownObject",
            _,
        ) => Unavailable(NO_ADAPTER.to_owned()),
        // doc/org.bluez.LEAdvertisingManager.rst lists InvalidArguments, AlreadyExists,
        // InvalidLength and NotPermitted; src/advertising.c answers NotPermitted with "Maximum
        // advertisements reached" and Failed when the controller refuses the data.
        (Step::Advertisement, "org.bluez.Error.NotPermitted", _) => {
            Unavailable(NO_ADVERTISING_SLOT.to_owned())
        }
        (Step::Advertisement, "org.bluez.Error.Failed" | "org.bluez.Error.InvalidLength", _) => {
            Unavailable(ADVERTISING_REFUSED.to_owned())
        }
        (step, _, _) => Failed(format!("{} failed ({})", step.label(), clean_name(short))),
    }
}

/// The state for a WinRT `BluetoothError` code (`Windows.Devices.Bluetooth.BluetoothError`:
/// 1 RadioNotAvailable, 2 ResourceInUse, 3 DeviceNotConnected, 4 OtherError, 5
/// DisabledByPolicy, 6 NotSupported, 7 DisabledByUser, 8 ConsentRequired, 9 transport not
/// supported) of `step`.
#[must_use]
pub fn state_for_bluetooth_error(step: Step, code: i32) -> PeripheralState {
    use PeripheralState::{Failed, Unavailable};
    match code {
        1 => Unavailable(BLUETOOTH_OFF.to_owned()),
        2 => Unavailable(IN_USE.to_owned()),
        5 => Failed(BLOCKED.to_owned()),
        6 | 9 => Unavailable(CANNOT_ACT_AS_SENSOR.to_owned()),
        7 | 8 => Unavailable(ACCESS_OFF.to_owned()),
        // Advertising aborted without a reason.
        0 if step == Step::Advertisement => Unavailable(ADVERTISING_REFUSED.to_owned()),
        other => Failed(format!("{} failed (Bluetooth error {other})", step.label())),
    }
}

/// The state for a failed WinRT call of `step`, by its HRESULT.
#[must_use]
pub fn state_for_hresult(step: Step, hresult: i32) -> PeripheralState {
    /// `E_ACCESSDENIED`.
    const ACCESS: u32 = 0x8007_0005;
    /// `HRESULT_FROM_WIN32(ERROR_DEVICE_NOT_AVAILABLE)`: no radio, or the radio is off.
    const NO_DEVICE: u32 = 0x8007_10DF;
    match hresult.cast_unsigned() {
        ACCESS => PeripheralState::Failed(ACCESS_DENIED.to_owned()),
        NO_DEVICE => PeripheralState::Unavailable(BLUETOOTH_OFF.to_owned()),
        other => PeripheralState::Failed(format!("{} failed (0x{other:08X})", step.label())),
    }
}

/// An error the pod answers a watch's request with, as BlueZ maps it to ATT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttError {
    /// `org.bluez.Error.NotPermitted`: BlueZ answers Read Not Permitted or Write Not
    /// Permitted, whichever the request was.
    NotPermitted,
    /// `org.bluez.Error.NotSupported`: Request Not Supported (0x06).
    NotSupported,
    /// `org.bluez.Error.InvalidValueLength`: Invalid Attribute Value Length (0x0D).
    InvalidValueLength,
    /// `org.bluez.Error.InvalidOffset`: Invalid Offset (0x07).
    InvalidOffset,
    /// An application error code, 0x80 to 0x9F: `org.bluez.Error.Failed` with the code as its
    /// message.
    Application(u8),
}

impl AttError {
    /// The D-Bus error name and message. `src/gatt-database.c`, `dbus_error_to_att_ecode()`:
    /// for `org.bluez.Error.Failed` the message is read as a number and used as the ATT error
    /// when it lies in 0x80 to 0x9F (doc/org.bluez.GattCharacteristic.rst, WriteValue:
    /// "org.bluez.Error.Failed  Possible values: string 0x80 - 0x9f"). The other names are
    /// mapped by name.
    #[must_use]
    pub fn dbus(self) -> (&'static str, String) {
        match self {
            Self::NotPermitted => ("org.bluez.Error.NotPermitted", "not permitted".to_owned()),
            Self::NotSupported => ("org.bluez.Error.NotSupported", "not supported".to_owned()),
            Self::InvalidValueLength => (
                "org.bluez.Error.InvalidValueLength",
                "invalid value length".to_owned(),
            ),
            Self::InvalidOffset => ("org.bluez.Error.InvalidOffset", "invalid offset".to_owned()),
            Self::Application(code) => ("org.bluez.Error.Failed", format!("0x{code:02x}")),
        }
    }

    /// The ATT error code (Core Specification, Vol 3, Part F, §3.4.1.1), for platforms that
    /// take the code itself (Windows: `RespondWithProtocolError`). `write`: the request was a
    /// write (Write Not Permitted 0x03 instead of Read Not Permitted 0x02).
    #[must_use]
    pub const fn code(self, write: bool) -> u8 {
        match self {
            Self::NotPermitted if write => 0x03,
            Self::NotPermitted => 0x02,
            Self::NotSupported => 0x06,
            Self::InvalidOffset => 0x07,
            Self::InvalidValueLength => 0x0D,
            Self::Application(code) => code,
        }
    }

    /// The answer in a note.
    #[must_use]
    pub fn label(self) -> String {
        match self {
            Self::NotPermitted => "not permitted".to_owned(),
            Self::NotSupported => "not supported".to_owned(),
            Self::InvalidValueLength => "invalid length".to_owned(),
            Self::InvalidOffset => "invalid offset".to_owned(),
            Self::Application(code) => format!("error 0x{code:02X}"),
        }
    }
}
