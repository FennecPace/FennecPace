package io.fennecpace.app

import android.annotation.SuppressLint
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattDescriptor
import android.bluetooth.BluetoothGattServer
import android.bluetooth.BluetoothGattServerCallback
import android.bluetooth.BluetoothGattService
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.bluetooth.BluetoothStatusCodes
import android.bluetooth.le.AdvertiseCallback
import android.bluetooth.le.AdvertiseData
import android.bluetooth.le.AdvertiseSettings
import android.bluetooth.le.BluetoothLeAdvertiser
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.ParcelUuid
import android.os.SystemClock
import android.util.Log
import androidx.core.content.ContextCompat
import java.util.UUID

/**
 * "Send speed to a watch": the phone acts as a Bluetooth foot pod. A GATT server with the
 * Running Speed and Cadence service (0x1814) and Device Information (0x180A), and a connectable
 * advertisement of 0x1814, so that a watch can add the phone as a foot pod sensor.
 *
 * The native library decides when the pod runs and what it sends (an RSC Measurement once a
 * second, built in `crates/app/src/model/foot_pod.rs`); this object does the Bluetooth part
 * and reports its state back through [nativeFootPodState]. Diagnostics for the session log
 * (connections, requests, advertising, notifications) go through [nativeFootPodNote]: data out
 * only, never a device's name or address (a device is "device 1", "device 2", given per start),
 * and they change nothing here. A hint for the user goes through [nativeFootPodHint]: a device
 * that was already paired with this phone when it connected stays linked without a single
 * request (see [checkHint]). It lives in the process, not in the
 * activity, and uses the application context: a paused or stopped activity (screen off) does
 * not stop it. During a run [RunService] keeps the process alive.
 *
 * Data out only. A watch can write two things here: the client configuration descriptors (to
 * subscribe) and the SC Control Point (Set Cumulative Value). Both are answered here and
 * nothing of them reaches the native library; every other write is refused.
 *
 * Privacy: while it runs, any nearby device can find and connect to the phone. Only the two
 * services above are offered, and at most [MAX_CLIENTS] devices are served; a further one is
 * refused and disconnected. No bonding or encryption is asked for: watches add a foot pod
 * without pairing, and asking would likely make them fail.
 *
 * Threading: GATT server callbacks arrive on binder threads, advertising callbacks on the main
 * thread, the native library calls from its own thread. Everything is handed to one
 * [HandlerThread]; all state below is touched only there.
 *
 * Permissions: on Android 12+ BLUETOOTH_CONNECT and BLUETOOTH_ADVERTISE, checked by
 * [MainActivity] before [start]; below, the install-time BLUETOOTH and BLUETOOTH_ADMIN. A
 * SecurityException is caught and reported as a failure all the same.
 */
@SuppressLint("MissingPermission") // Checked by MainActivity before start; caught below.
object FootPodServer {

    // State codes, the same numbers as `STATE_*` in `crates/app-android/src/foot_pod.rs`.
    private const val STATE_OFF = 0
    private const val STATE_ADVERTISING = 1
    private const val STATE_CONNECTED = 2
    private const val STATE_SUBSCRIBED = 3
    private const val STATE_PERMISSION_REFUSED = 4
    private const val STATE_UNAVAILABLE = 5
    private const val STATE_FAILED = 6

    // Hint codes, the same numbers as `HINT_*` in `crates/app-android/src/foot_pod.rs`.
    private const val HINT_NONE = 0
    private const val HINT_PAIRED_IDLE = 1

    /**
     * A device paired with this phone before it connected, linked this long without a request
     * while no device subscribed, gives the hint. A watch that uses the pod reads the feature
     * and subscribes within seconds.
     */
    private const val HINT_AFTER_MS = 10_000L

    private const val TAG = "FennecPace"

    /** Devices served at the same time; a further one is refused and disconnected. */
    private const val MAX_CLIENTS = 2

    /** Diagnostics notes per start, at most: a misbehaving peer cannot flood the session log. */
    private const val MAX_NOTES_PER_START = 400

    /** Preferences file with what bonded devices subscribed to. */
    private const val SUBSCRIPTIONS = "foot_pod_subscriptions"

    /** Time between two counts of the notifications sent to a device. */
    private const val COUNT_EVERY_MS = 30_000L

    /** Devices given a tag per start; a further one is "device ?". */
    private const val MAX_TAGS = 32

    /** Bytes of a written value shown in a note. */
    private const val MAX_NOTE_BYTES = 8

    /** Longest device name put into the scan response: 31 octets minus length and type. */
    private const val MAX_NAME_BYTES = 29

    private fun uuid16(short: Int): UUID =
        UUID.fromString(String.format("0000%04x-0000-1000-8000-00805f9b34fb", short))

    // Assigned numbers; the same as in `crates/ble/src/rsc.rs`.
    private val RSC_SERVICE = uuid16(0x1814)
    private val RSC_MEASUREMENT = uuid16(0x2A53)
    private val RSC_FEATURE = uuid16(0x2A54)
    private val SC_CONTROL_POINT = uuid16(0x2A55)
    private val SENSOR_LOCATION = uuid16(0x2A5D)
    private val CLIENT_CONFIGURATION = uuid16(0x2902)
    private val DEVICE_INFORMATION = uuid16(0x180A)
    private val MANUFACTURER_NAME = uuid16(0x2A29)
    private val MODEL_NUMBER = uuid16(0x2A24)
    private val SOFTWARE_REVISION = uuid16(0x2A28)

    /** RSC Feature: Total Distance and Walking or Running Status supported (bits 1 and 2). */
    private val FEATURE_VALUE = byteArrayOf(0x06, 0x00)

    /** Sensor Location: Top of shoe. */
    private val LOCATION_VALUE = byteArrayOf(0x01)

    // SC Control Point (GATT Specification Supplement, SC Control Point).
    private const val OP_SET_CUMULATIVE_VALUE = 0x01
    private const val OP_RESPONSE_CODE = 0x10
    private const val RESPONSE_SUCCESS = 0x01
    private const val RESPONSE_OP_CODE_NOT_SUPPORTED = 0x02
    private const val RESPONSE_INVALID_PARAMETER = 0x03

    // ATT errors of the service (RSCS 1.0 §3.4).
    private const val ATT_PROCEDURE_ALREADY_IN_PROGRESS = 0x80
    private const val ATT_CCCD_IMPROPERLY_CONFIGURED = 0x81

    // RSC Measurement flags.
    private const val FLAG_STRIDE_LENGTH = 0x01
    private const val FLAG_TOTAL_DISTANCE = 0x02

    private const val MAX_TOTAL = 0xFFFF_FFFFL

    private val handler: Handler by lazy {
        Handler(HandlerThread("fennecpace-foot-pod").apply { start() }.looper)
    }

    // --- state, touched on [handler] only -------------------------------------------------

    private var context: Context? = null
    private var server: BluetoothGattServer? = null
    private var advertiser: BluetoothLeAdvertiser? = null
    private var advertising = false

    /** Advertising was asked for and the system has not answered yet: never ask twice. */
    private var advertiseRequested = false
    private var advertiseWithName = true
    private var reported = -1
    private var receiver: BroadcastReceiver? = null

    /** What one served device subscribed to, and what waits to go out to it. */
    private class Client {
        var notify = false
        var indicate = false

        /** A notification or indication is on its way; the next waits for onNotificationSent. */
        var inFlight = false

        /** The newest measurement that waits; an older one is dropped (time-sensitive data). */
        var measurement: ByteArray? = null

        /** A control point answer that waits; while it is unconfirmed, a new request is busy. */
        var answer: ByteArray? = null
        var answerOutstanding = false
    }

    /** The devices served: those that made a request to this server. */
    private val clients = LinkedHashMap<String, Client>()

    /**
     * What the diagnostics notes know of a device that showed up since the start: its tag, and
     * counts for the next note. Keyed by address, which never leaves this object.
     */
    private class Seen(val tag: String) {
        /** It made a request and was served. */
        var client = false
        var firstSent = false
        var sent = 0
        var failed = 0
        var notQueued = 0
        var failureNoted = false
    }

    private val seen = HashMap<String, Seen>()
    private var notesLeft = MAX_NOTES_PER_START

    /**
     * Devices that were already bonded when they connected to this server, and when (elapsed
     * realtime, ms); dropped at their disconnect. Keyed by address, which never leaves here.
     */
    private val bondedLinks = HashMap<String, Long>()

    /** The hint was given in this start (once per start at most). */
    private var hintGiven = false

    /** The hint is shown now. */
    private var hintShown = false

    /** Whether the advertisement asked for last holds the device name. */
    private var advertisedWithName = false

    /** Offset of Set Cumulative Value, in 1/10 m, added to every total distance sent. */
    private var distanceOffset = 0L

    /** The last total distance sent, 1/10 m, before the offset. */
    private var lastTotal = 0L

    private var measurementCharacteristic: BluetoothGattCharacteristic? = null
    private var controlPointCharacteristic: BluetoothGattCharacteristic? = null

    // --- entry points (any thread) ---------------------------------------------------------

    /** Starts the pod, or starts it over. The permissions were checked by the caller. */
    fun start(context: Context) {
        val app = context.applicationContext
        handler.post { startNow(app) }
    }

    /** Stops advertising, lets the watches go and closes the server. */
    fun stop() {
        handler.post { stopNow(); report(STATE_OFF, "") }
    }

    /** The user refused the Bluetooth permission the pod needs. */
    fun refused() {
        handler.post { stopNow(); report(STATE_PERMISSION_REFUSED, "") }
    }

    /** Notifies this RSC Measurement to every subscribed device. */
    fun send(measurement: ByteArray) {
        val copy = measurement.copyOf()
        handler.post { sendNow(copy) }
    }

    @JvmStatic
    private external fun nativeFootPodState(state: Int, reason: String)

    @JvmStatic
    private external fun nativeFootPodNote(note: String)

    @JvmStatic
    private external fun nativeFootPodHint(code: Int)

    // --- on [handler] ------------------------------------------------------------------------

    private fun report(state: Int, reason: String) {
        if (state == reported && state != STATE_UNAVAILABLE && state != STATE_FAILED) {
            return
        }
        reported = state
        try {
            nativeFootPodState(state, reason)
        } catch (e: UnsatisfiedLinkError) {
            Log.e(TAG, "foot pod: the native library is not loaded", e)
        }
    }

    // --- diagnostics (on [handler]) -------------------------------------------------------

    /** A note for the session log; the last one of a start says that further ones are dropped. */
    private fun note(text: String) {
        if (notesLeft <= 0) {
            return
        }
        notesLeft -= 1
        val out = if (notesLeft == 0) "$text (further notes dropped until the next start)" else text
        try {
            nativeFootPodNote(out)
        } catch (e: UnsatisfiedLinkError) {
            Log.e(TAG, "foot pod: the native library is not loaded", e)
        }
    }

    private fun seenOf(address: String): Seen? {
        seen[address]?.let { return it }
        if (seen.size >= MAX_TAGS) {
            return null
        }
        val added = Seen("device ${seen.size + 1}")
        seen[address] = added
        return added
    }

    private fun tag(address: String): String = seenOf(address)?.tag ?: "device ?"

    private fun yesNo(value: Boolean): String = if (value) "yes" else "no"

    /** "0x2A53" for an assigned 16-bit UUID, "other" for any other. */
    private fun short(uuid: UUID?): String {
        if (uuid == null) {
            return "none"
        }
        val value = ((uuid.mostSignificantBits ushr 32) and 0xFFFF).toInt()
        return if (uuid == uuid16(value)) String.format("0x%04X", value) else "other"
    }

    private fun hex(bytes: ByteArray?): String {
        if (bytes == null) {
            return "none"
        }
        val shown = bytes.take(MAX_NOTE_BYTES).joinToString(" ") { String.format("%02X", it.toInt() and 0xFF) }
        return if (bytes.size > MAX_NOTE_BYTES) "$shown … (${bytes.size} bytes)" else shown
    }

    /** Every [COUNT_EVERY_MS] while the server is open: what went out to each served device. */
    private val countTask = object : Runnable {
        override fun run() {
            if (server == null) {
                return
            }
            for ((address, client) in clients) {
                val s = seen[address] ?: continue
                if (!client.notify && s.sent == 0 && s.failed == 0 && s.notQueued == 0) {
                    continue
                }
                val subscribed = if (client.notify) "subscribed" else "not subscribed"
                note("${s.tag}: ${s.sent} sent, ${s.failed} failed, ${s.notQueued} not queued in 30 s ($subscribed)")
                s.sent = 0
                s.failed = 0
                s.notQueued = 0
                s.failureNoted = false
            }
            // That advertising was up, and who was linked, while a watch tried.
            context?.getSystemService(BluetoothManager::class.java)?.let { noteLinks(it) }
            handler.postDelayed(this, COUNT_EVERY_MS)
        }
    }

    // --- the hint (on [handler]) -------------------------------------------------------------
    //
    // A watch paired with this phone through its own app cannot use this phone as a foot pod:
    // the watch reports its connection limit, and its existing link to the phone shows here as
    // a connection that never makes a request. Earbuds and other paired devices look the same,
    // so it is a hint, never a state: advertising goes on, another watch can still subscribe.

    private val hintTask = Runnable { checkHint() }

    /**
     * Gives the hint once per start when, while advertising and with no device subscribed, a
     * device that was bonded at its connect has been linked [HINT_AFTER_MS] without a request.
     * Otherwise checks again when the next one becomes due.
     */
    private fun checkHint() {
        handler.removeCallbacks(hintTask)
        if (server == null || hintGiven || clients.values.any { it.notify }) {
            return
        }
        val idle = bondedLinks.filterKeys { !clients.containsKey(it) }
        val since = idle.values.minOrNull() ?: return
        val now = SystemClock.elapsedRealtime()
        val due = since + HINT_AFTER_MS
        if (now < due) {
            handler.postDelayed(hintTask, due - now)
            return
        }
        if (!advertising) {
            // Checked again when advertising starts.
            return
        }
        hintGiven = true
        hintShown = true
        val tags = idle.keys.joinToString(", ") { tag(it) }
        note("hint shown: $tags bonded at connect, linked ${(now - since) / 1000} s without a request, no device subscribed")
        hint(HINT_PAIRED_IDLE)
    }

    /** Takes the hint back, if it is shown. */
    private fun clearHint(why: String) {
        if (!hintShown) {
            return
        }
        hintShown = false
        note("hint cleared: $why")
        hint(HINT_NONE)
    }

    private fun hint(code: Int) {
        try {
            nativeFootPodHint(code)
        } catch (e: UnsatisfiedLinkError) {
            Log.e(TAG, "foot pod: the native library is not loaded", e)
        }
    }

    /** Off, advertising, connected or subscribed, from what is going on. */
    private fun reportProgress() {
        if (clients.values.any { it.notify }) {
            clearHint("a device subscribed")
        }
        when {
            clients.values.any { it.notify } -> report(STATE_SUBSCRIBED, "")
            clients.isNotEmpty() -> report(STATE_CONNECTED, "")
            advertising -> report(STATE_ADVERTISING, "")
        }
    }

    private fun unavailable(reason: String) {
        stopNow()
        report(STATE_UNAVAILABLE, reason)
    }

    private fun failed(reason: String) {
        stopNow()
        report(STATE_FAILED, reason)
    }

    private fun startNow(context: Context) {
        stopNow()
        reported = -1
        seen.clear()
        notesLeft = MAX_NOTES_PER_START
        hintGiven = false
        distanceOffset = 0L
        lastTotal = 0L
        this.context = context
        try {
            val manager = context.getSystemService(BluetoothManager::class.java)
            val adapter = manager?.adapter
            when {
                manager == null || adapter == null -> unavailable("this phone has no Bluetooth")
                !adapter.isEnabled -> unavailable("Bluetooth is off")
                !adapter.isMultipleAdvertisementSupported ->
                    unavailable("this phone cannot advertise")
                else -> {
                    val le = adapter.bluetoothLeAdvertiser
                    if (le == null) {
                        unavailable("this phone cannot advertise")
                        return
                    }
                    advertiser = le
                    watchBluetooth(context)
                    val opened = manager.openGattServer(context, callback)
                    if (opened == null) {
                        failed("the Bluetooth server could not be opened")
                        return
                    }
                    server = opened
                    noteEnvironment(manager, adapter)
                    handler.postDelayed(countTask, COUNT_EVERY_MS)
                    // One service at a time: the next once onServiceAdded confirmed this one.
                    if (!opened.addService(rscService())) {
                        failed("the foot pod service could not be added")
                    }
                }
            }
        } catch (e: RuntimeException) {
            gaveUp(e)
        }
    }

    /** A call into the system's Bluetooth threw, for example because it was just switched off. */
    private fun gaveUp(e: RuntimeException) {
        if (e is SecurityException) {
            stopNow()
            report(STATE_PERMISSION_REFUSED, "")
        } else {
            failed(e.message ?: e.javaClass.simpleName)
        }
    }

    private fun stopNow() {
        handler.removeCallbacks(countTask)
        handler.removeCallbacks(hintTask)
        clearHint("the pod stopped")
        bondedLinks.clear()
        try {
            // Also a request still on its way: it must not start after the stop.
            if (advertising || advertiseRequested) {
                advertiser?.stopAdvertising(advertiseCallback)
                note("advertising stopped")
            }
        } catch (e: RuntimeException) {
            Log.w(TAG, "foot pod: stop advertising", e)
        }
        advertising = false
        advertiseRequested = false
        advertiser = null
        val open = server
        server = null
        if (open != null) {
            try {
                // Only the devices this server served; never another link of the phone.
                val manager = context?.getSystemService(BluetoothManager::class.java)
                manager?.getConnectedDevices(BluetoothProfile.GATT)
                    ?.filter { clients.containsKey(it.address) }
                    ?.forEach { open.cancelConnection(it) }
                open.clearServices()
                open.close()
            } catch (e: RuntimeException) {
                Log.w(TAG, "foot pod: close the server", e)
            }
        }
        clients.clear()
        measurementCharacteristic = null
        controlPointCharacteristic = null
        advertiseWithName = true
        receiver?.let { r ->
            try {
                context?.unregisterReceiver(r)
            } catch (e: IllegalArgumentException) {
                // Not registered.
            }
        }
        receiver = null
    }

    /** Bluetooth switched off while the pod runs: the server is gone with it. */
    private fun watchBluetooth(context: Context) {
        val r = object : BroadcastReceiver() {
            override fun onReceive(c: Context?, intent: Intent?) {
                if (intent?.action != BluetoothAdapter.ACTION_STATE_CHANGED) {
                    linkEvent(intent)
                    return
                }
                val state = intent.getIntExtra(BluetoothAdapter.EXTRA_STATE, -1)
                if (state == BluetoothAdapter.STATE_TURNING_OFF || state == BluetoothAdapter.STATE_OFF) {
                    handler.post { if (server != null) unavailable("Bluetooth is off") }
                }
            }
        }
        // Besides the adapter's state: every link of the phone and every pairing step, for the
        // session log only. They show a device that reaches the phone but not this server.
        val filter = IntentFilter(BluetoothAdapter.ACTION_STATE_CHANGED)
        filter.addAction(BluetoothDevice.ACTION_ACL_CONNECTED)
        filter.addAction(BluetoothDevice.ACTION_ACL_DISCONNECTED)
        filter.addAction(BluetoothDevice.ACTION_BOND_STATE_CHANGED)
        filter.addAction(BluetoothDevice.ACTION_PAIRING_REQUEST)
        // Sent by the system: the receiver must be reachable from outside the app.
        ContextCompat.registerReceiver(context, r, filter, null, handler, ContextCompat.RECEIVER_EXPORTED)
        receiver = r
    }

    private fun bondName(state: Int): String = when (state) {
        BluetoothDevice.BOND_BONDED -> "bonded"
        BluetoothDevice.BOND_BONDING -> "bonding"
        BluetoothDevice.BOND_NONE -> "not bonded"
        else -> "bond $state"
    }

    private fun typeName(type: Int): String = when (type) {
        BluetoothDevice.DEVICE_TYPE_LE -> "low energy"
        BluetoothDevice.DEVICE_TYPE_CLASSIC -> "classic"
        BluetoothDevice.DEVICE_TYPE_DUAL -> "dual"
        else -> "type unknown"
    }

    /**
     * What the phone knows about a device, without its name or address: bond, kind, the two
     * top bits of the address (11 with a random address: static, 01: resolvable, 00: not
     * resolvable; a public address can have any), and its major device class as a number
     * (0x0700 wearable, 0x0400 audio and video, 0x0200 phone, 0x1F00 not given), to tell a
     * watch from the other bonded devices next time.
     */
    private fun describe(device: BluetoothDevice): String = try {
        val top = (device.address.substring(0, 2).toInt(16) ushr 6).toString(2).padStart(2, '0')
        "${bondName(device.bondState)}, ${typeName(device.type)}, address top bits $top, ${majorClass(device)}"
    } catch (e: RuntimeException) {
        "not readable"
    }

    /** "major class 0x0700", or why there is none. A number only, never a name. */
    private fun majorClass(device: BluetoothDevice): String = try {
        val major = device.bluetoothClass?.majorDeviceClass
        if (major == null) "major class none" else String.format("major class 0x%04X", major)
    } catch (e: RuntimeException) {
        "major class not readable"
    }

    /** A link or pairing event of the phone (any device, any app). On [handler]. */
    private fun linkEvent(intent: Intent?) {
        if (intent == null || server == null) {
            return
        }
        val device: BluetoothDevice? = if (Build.VERSION.SDK_INT >= 33) {
            intent.getParcelableExtra(BluetoothDevice.EXTRA_DEVICE, BluetoothDevice::class.java)
        } else {
            @Suppress("DEPRECATION")
            intent.getParcelableExtra(BluetoothDevice.EXTRA_DEVICE)
        }
        val who = if (device == null) "a device" else "${tag(device.address)} (${describe(device)})"
        val transport = when (intent.getIntExtra(BluetoothDevice.EXTRA_TRANSPORT, -1)) {
            BluetoothDevice.TRANSPORT_LE -> "low energy"
            BluetoothDevice.TRANSPORT_BREDR -> "classic"
            else -> "transport not given"
        }
        when (intent.action) {
            BluetoothDevice.ACTION_ACL_CONNECTED -> note("phone link up: $who, $transport")
            BluetoothDevice.ACTION_ACL_DISCONNECTED -> note("phone link down: $who, $transport")
            BluetoothDevice.ACTION_BOND_STATE_CHANGED -> {
                val now = intent.getIntExtra(BluetoothDevice.EXTRA_BOND_STATE, -1)
                val before = intent.getIntExtra(BluetoothDevice.EXTRA_PREVIOUS_BOND_STATE, -1)
                note("bond of $who: ${bondName(before)} to ${bondName(now)}")
                if (device != null) {
                    when (now) {
                        BluetoothDevice.BOND_BONDED -> clients[device.address]?.let { remember(device, it) }
                        BluetoothDevice.BOND_NONE -> forget(device.address)
                    }
                }
            }
            BluetoothDevice.ACTION_PAIRING_REQUEST -> {
                val variant = intent.getIntExtra(BluetoothDevice.EXTRA_PAIRING_VARIANT, -1)
                note("pairing asked by $who (variant $variant)")
            }
        }
    }

    /** The phone and its Bluetooth, once per start. */
    private fun noteEnvironment(manager: BluetoothManager, adapter: BluetoothAdapter) {
        note("phone: Android API ${Build.VERSION.SDK_INT}, ${Build.MANUFACTURER} ${Build.MODEL}")
        try {
            note(
                "adapter: several advertisements ${yesNo(adapter.isMultipleAdvertisementSupported)}, " +
                    "extended advertising ${yesNo(adapter.isLeExtendedAdvertisingSupported)}, " +
                    "2M ${yesNo(adapter.isLe2MPhySupported)}, " +
                    "advertising data up to ${adapter.leMaximumAdvertisingDataLength} bytes",
            )
            val bonded = adapter.bondedDevices.orEmpty()
            note("bonded devices: ${bonded.size} (${bonded.count { it.type != BluetoothDevice.DEVICE_TYPE_CLASSIC }} low energy or dual)")
            noteLinks(manager)
        } catch (e: RuntimeException) {
            note("adapter: not readable (${e.javaClass.simpleName})")
        }
    }

    /** The low-energy links the phone holds right now, as seen by a client and by a server. */
    private fun noteLinks(manager: BluetoothManager) {
        try {
            val asClient = manager.getConnectedDevices(BluetoothProfile.GATT)
            val asServer = manager.getConnectedDevices(BluetoothProfile.GATT_SERVER)
            val all = (asClient + asServer).distinctBy { it.address }
            val listed = all.joinToString("; ") { "${tag(it.address)} (${describe(it)})" }
            note("links now: ${all.size}${if (all.isEmpty()) "" else ": $listed"}; advertising ${yesNo(advertising)}")
        } catch (e: RuntimeException) {
            note("links now: not readable (${e.javaClass.simpleName})")
        }
    }

    // --- services ----------------------------------------------------------------------------

    private fun configuration(): BluetoothGattDescriptor =
        BluetoothGattDescriptor(
            CLIENT_CONFIGURATION,
            BluetoothGattDescriptor.PERMISSION_READ or BluetoothGattDescriptor.PERMISSION_WRITE,
        )

    private fun rscService(): BluetoothGattService {
        val service = BluetoothGattService(RSC_SERVICE, BluetoothGattService.SERVICE_TYPE_PRIMARY)
        val measurement = BluetoothGattCharacteristic(
            RSC_MEASUREMENT,
            BluetoothGattCharacteristic.PROPERTY_NOTIFY,
            0,
        )
        measurement.addDescriptor(configuration())
        service.addCharacteristic(measurement)
        service.addCharacteristic(
            BluetoothGattCharacteristic(
                RSC_FEATURE,
                BluetoothGattCharacteristic.PROPERTY_READ,
                BluetoothGattCharacteristic.PERMISSION_READ,
            ),
        )
        service.addCharacteristic(
            BluetoothGattCharacteristic(
                SENSOR_LOCATION,
                BluetoothGattCharacteristic.PROPERTY_READ,
                BluetoothGattCharacteristic.PERMISSION_READ,
            ),
        )
        // Mandatory with Total Distance: Set Cumulative Value (RSCS 1.0, Table 3.1 and §3.4).
        val controlPoint = BluetoothGattCharacteristic(
            SC_CONTROL_POINT,
            BluetoothGattCharacteristic.PROPERTY_WRITE or BluetoothGattCharacteristic.PROPERTY_INDICATE,
            BluetoothGattCharacteristic.PERMISSION_WRITE,
        )
        controlPoint.addDescriptor(configuration())
        service.addCharacteristic(controlPoint)
        return service
    }

    private fun deviceInformation(): BluetoothGattService {
        val service = BluetoothGattService(DEVICE_INFORMATION, BluetoothGattService.SERVICE_TYPE_PRIMARY)
        for (uuid in listOf(MANUFACTURER_NAME, MODEL_NUMBER, SOFTWARE_REVISION)) {
            service.addCharacteristic(
                BluetoothGattCharacteristic(
                    uuid,
                    BluetoothGattCharacteristic.PROPERTY_READ,
                    BluetoothGattCharacteristic.PERMISSION_READ,
                ),
            )
        }
        return service
    }

    /** The value of a readable characteristic, `null` for any other. */
    private fun readValue(uuid: UUID): ByteArray? = when (uuid) {
        RSC_FEATURE -> FEATURE_VALUE
        SENSOR_LOCATION -> LOCATION_VALUE
        MANUFACTURER_NAME -> "FennecPace".toByteArray(Charsets.UTF_8)
        MODEL_NUMBER -> "Foot pod".toByteArray(Charsets.UTF_8)
        SOFTWARE_REVISION -> appVersion().toByteArray(Charsets.UTF_8)
        else -> null
    }

    private fun appVersion(): String {
        val c = context ?: return ""
        return try {
            val info = if (Build.VERSION.SDK_INT >= 33) {
                c.packageManager.getPackageInfo(c.packageName, PackageManager.PackageInfoFlags.of(0))
            } else {
                @Suppress("DEPRECATION")
                c.packageManager.getPackageInfo(c.packageName, 0)
            }
            info.versionName.orEmpty()
        } catch (e: PackageManager.NameNotFoundException) {
            ""
        }
    }

    // --- advertising -------------------------------------------------------------------------

    /**
     * Asks the system to advertise, unless it does already or was asked and has not answered:
     * a second request with the same callback fails with "already started" (seen when a watch
     * linked while the services were still being added).
     */
    private fun advertise() {
        val le = advertiser ?: return
        if (advertising || advertiseRequested) {
            return
        }
        advertiseRequested = true
        val settings = AdvertiseSettings.Builder()
            .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_BALANCED)
            .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_MEDIUM)
            .setConnectable(true)
            .setTimeout(0)
            .build()
        val data = AdvertiseData.Builder()
            .setIncludeDeviceName(false)
            .setIncludeTxPowerLevel(false)
            .addServiceUuid(ParcelUuid(RSC_SERVICE))
            .build()
        // The name only in the scan response, and only if it fits: a long phone name must not
        // make advertising fail.
        val nameFits = try {
            val name = context?.getSystemService(BluetoothManager::class.java)?.adapter?.name
            name != null && name.toByteArray(Charsets.UTF_8).size <= MAX_NAME_BYTES
        } catch (e: SecurityException) {
            false
        }
        val withName = advertiseWithName && nameFits
        advertisedWithName = withName
        note("advertising requested (name in scan response: ${yesNo(withName)})")
        val response = AdvertiseData.Builder().setIncludeDeviceName(withName).build()
        try {
            le.startAdvertising(settings, data, response, advertiseCallback)
        } catch (e: RuntimeException) {
            gaveUp(e)
        }
    }

    private val advertiseCallback = object : AdvertiseCallback() {
        override fun onStartSuccess(settingsInEffect: AdvertiseSettings?) {
            handler.post {
                if (server == null) {
                    return@post
                }
                note("advertising started (name in scan response: ${yesNo(advertisedWithName)})")
                advertiseRequested = false
                advertising = true
                // The limit may have been reached while the request was on its way.
                followClients()
                reportProgress()
                checkHint()
            }
        }

        override fun onStartFailure(errorCode: Int) {
            handler.post {
                if (server == null) {
                    return@post
                }
                note("advertising failed: code $errorCode (name in scan response: ${yesNo(advertisedWithName)})")
                advertiseRequested = false
                when (errorCode) {
                    ADVERTISE_FAILED_ALREADY_STARTED -> {
                        advertising = true
                        reportProgress()
                    }
                    ADVERTISE_FAILED_DATA_TOO_LARGE -> if (advertiseWithName) {
                        advertiseWithName = false
                        advertise()
                    } else {
                        failed("the advertisement is too large")
                    }
                    ADVERTISE_FAILED_FEATURE_UNSUPPORTED -> unavailable("this phone cannot advertise")
                    ADVERTISE_FAILED_TOO_MANY_ADVERTISERS ->
                        failed("too many apps advertise on this phone")
                    else -> failed("advertising failed (code $errorCode)")
                }
            }
        }
    }

    /** Advertise while fewer than [MAX_CLIENTS] devices are served; pause at the limit. */
    private fun followClients() {
        val le = advertiser ?: return
        if (clients.size >= MAX_CLIENTS && advertising) {
            try {
                le.stopAdvertising(advertiseCallback)
            } catch (e: RuntimeException) {
                Log.w(TAG, "foot pod: pause advertising", e)
            }
            advertising = false
            note("advertising paused: ${clients.size} devices served")
        } else if (clients.size < MAX_CLIENTS && !advertising && !advertiseRequested) {
            note("advertising restarted: ${clients.size} devices served")
            advertise()
        }
    }

    // --- serving -----------------------------------------------------------------------------

    /**
     * The client entry of `device`, added at its first request. `null` when [MAX_CLIENTS]
     * others are served: the device is refused and disconnected.
     */
    private fun client(device: BluetoothDevice): Client? {
        clients[device.address]?.let { return it }
        if (clients.size >= MAX_CLIENTS) {
            note("${tag(device.address)} refused: $MAX_CLIENTS devices served")
            try {
                server?.cancelConnection(device)
            } catch (e: RuntimeException) {
                Log.w(TAG, "foot pod: disconnect a further device", e)
            }
            return null
        }
        val added = Client()
        clients[device.address] = added
        seenOf(device.address)?.client = true
        note("${tag(device.address)} made its first request: served")
        followClients()
        reportProgress()
        return added
    }

    // --- subscriptions of bonded devices ---------------------------------------------------
    //
    // A client configuration of a bonded device lasts across connections (Bluetooth Core,
    // Vol 3 Part G, 3.3.3.3): a bonded watch does not write it again when it comes back, it
    // just expects the measurements. So what a bonded device subscribed to is kept in the
    // app's private preferences on this phone (keyed by address; it leaves the phone never)
    // and put back when that device connects.

    private fun remembered(): android.content.SharedPreferences? =
        context?.getSharedPreferences(SUBSCRIPTIONS, Context.MODE_PRIVATE)

    private fun isBonded(device: BluetoothDevice): Boolean = try {
        device.bondState == BluetoothDevice.BOND_BONDED
    } catch (e: SecurityException) {
        false
    }

    /** Keeps (or drops) what `device` subscribed to, if it is bonded. */
    private fun remember(device: BluetoothDevice, client: Client) {
        val store = remembered() ?: return
        val bits = (if (client.notify) 1 else 0) or (if (client.indicate) 2 else 0)
        val edit = store.edit()
        if (bits != 0 && isBonded(device)) edit.putInt(device.address, bits) else edit.remove(device.address)
        edit.apply()
    }

    private fun forget(address: String) {
        remembered()?.edit()?.remove(address)?.apply()
    }

    /** A bonded device that subscribed before is back: served again without a new request. */
    private fun restore(device: BluetoothDevice) {
        if (server == null || clients.containsKey(device.address)) {
            return
        }
        val bits = remembered()?.getInt(device.address, 0) ?: 0
        if (bits == 0) {
            return
        }
        if (!isBonded(device)) {
            forget(device.address)
            return
        }
        val client = client(device) ?: return
        client.notify = bits and 1 != 0
        client.indicate = bits and 2 != 0
        note("${tag(device.address)} is bonded and subscribed before: subscription restored")
        reportProgress()
    }

    private fun respond(device: BluetoothDevice, requestId: Int, status: Int, offset: Int, value: ByteArray?) {
        try {
            server?.sendResponse(device, requestId, status, offset, value)
        } catch (e: RuntimeException) {
            Log.w(TAG, "foot pod: answer a request", e)
        }
    }

    /** `value` from `offset` on, for a (long) read. Returns the status answered. */
    private fun answerRead(device: BluetoothDevice, requestId: Int, offset: Int, value: ByteArray?): Int {
        val status = when {
            value == null -> BluetoothGatt.GATT_READ_NOT_PERMITTED
            offset > value.size -> BluetoothGatt.GATT_INVALID_OFFSET
            else -> BluetoothGatt.GATT_SUCCESS
        }
        val answer = if (status == BluetoothGatt.GATT_SUCCESS && value != null) value.copyOfRange(offset, value.size) else null
        respond(device, requestId, status, offset, answer)
        return status
    }

    private fun configurationValue(enabled: Boolean, bit: Int): ByteArray =
        if (enabled) byteArrayOf(bit.toByte(), 0) else byteArrayOf(0, 0)

    private val callback = object : BluetoothGattServerCallback() {
        override fun onServiceAdded(status: Int, service: BluetoothGattService) {
            handler.post {
                val open = server ?: return@post
                note("service ${short(service.uuid)} added: status $status")
                if (status != BluetoothGatt.GATT_SUCCESS) {
                    failed("a service could not be added (status $status)")
                    return@post
                }
                when (service.uuid) {
                    RSC_SERVICE -> {
                        measurementCharacteristic = service.getCharacteristic(RSC_MEASUREMENT)
                        controlPointCharacteristic = service.getCharacteristic(SC_CONTROL_POINT)
                        try {
                            if (!open.addService(deviceInformation())) {
                                failed("the device information could not be added")
                            }
                        } catch (e: RuntimeException) {
                            gaveUp(e)
                        }
                    }
                    DEVICE_INFORMATION -> advertise()
                }
            }
        }

        override fun onConnectionStateChange(device: BluetoothDevice, status: Int, newState: Int) {
            val seenAddress = device.address
            handler.post {
                if (server == null) {
                    return@post
                }
                val tag = tag(seenAddress)
                when (newState) {
                    BluetoothProfile.STATE_CONNECTED -> {
                        note("$tag connected (status $status; ${describe(device)})")
                        if (status == BluetoothGatt.GATT_SUCCESS) {
                            if (isBonded(device) && !bondedLinks.containsKey(seenAddress)) {
                                bondedLinks[seenAddress] = SystemClock.elapsedRealtime()
                            }
                            restore(device)
                            checkHint()
                        }
                    }
                    BluetoothProfile.STATE_DISCONNECTED -> {
                        bondedLinks.remove(seenAddress)
                        val served = seen[seenAddress]?.client == true
                        note("$tag disconnected (status $status, ${if (served) "was served" else "made no request"})")
                    }
                    else -> note("$tag connection state $newState (status $status)")
                }
            }
            // Connections show here before a device makes a request; other links of the phone
            // (the treadmill) may show here too, so only a disconnect is acted on.
            if (newState == BluetoothProfile.STATE_DISCONNECTED) {
                val address = device.address
                handler.post {
                    if (clients.remove(address) != null && server != null) {
                        followClients()
                        if (clients.isEmpty()) {
                            // Advertising goes on (or starts again): waiting for the watch.
                            report(STATE_ADVERTISING, "")
                        } else {
                            reportProgress()
                        }
                    }
                }
            }
        }

        override fun onCharacteristicReadRequest(
            device: BluetoothDevice,
            requestId: Int,
            offset: Int,
            characteristic: BluetoothGattCharacteristic,
        ) {
            val uuid = characteristic.uuid
            handler.post {
                if (client(device) == null) {
                    respond(device, requestId, BluetoothGatt.GATT_FAILURE, offset, null)
                    note("${tag(device.address)} read ${short(uuid)} (offset $offset): status ${BluetoothGatt.GATT_FAILURE}")
                    return@post
                }
                val status = answerRead(device, requestId, offset, readValue(uuid))
                note("${tag(device.address)} read ${short(uuid)} (offset $offset): status $status")
            }
        }

        override fun onMtuChanged(device: BluetoothDevice, mtu: Int) {
            val address = device.address
            handler.post {
                if (server != null) {
                    note("${tag(address)} MTU $mtu")
                }
            }
        }

        override fun onDescriptorReadRequest(
            device: BluetoothDevice,
            requestId: Int,
            offset: Int,
            descriptor: BluetoothGattDescriptor,
        ) {
            val owner = descriptor.characteristic?.uuid
            val uuid = descriptor.uuid
            handler.post {
                val client = client(device)
                val what = "${tag(device.address)} read ${short(uuid)} of ${short(owner)} (offset $offset)"
                if (client == null || uuid != CLIENT_CONFIGURATION) {
                    respond(device, requestId, BluetoothGatt.GATT_READ_NOT_PERMITTED, offset, null)
                    note("$what: status ${BluetoothGatt.GATT_READ_NOT_PERMITTED}")
                    return@post
                }
                val value = when (owner) {
                    RSC_MEASUREMENT -> configurationValue(client.notify, 0x01)
                    SC_CONTROL_POINT -> configurationValue(client.indicate, 0x02)
                    else -> null
                }
                val status = answerRead(device, requestId, offset, value)
                note("$what: status $status")
            }
        }

        override fun onDescriptorWriteRequest(
            device: BluetoothDevice,
            requestId: Int,
            descriptor: BluetoothGattDescriptor,
            preparedWrite: Boolean,
            responseNeeded: Boolean,
            offset: Int,
            value: ByteArray?,
        ) {
            val owner = descriptor.characteristic?.uuid
            val uuid = descriptor.uuid
            val bytes = value?.copyOf()
            handler.post {
                val client = client(device)
                val status = when {
                    client == null || uuid != CLIENT_CONFIGURATION -> BluetoothGatt.GATT_WRITE_NOT_PERMITTED
                    preparedWrite || offset != 0 -> BluetoothGatt.GATT_REQUEST_NOT_SUPPORTED
                    bytes == null || bytes.size != 2 -> BluetoothGatt.GATT_INVALID_ATTRIBUTE_LENGTH
                    else -> {
                        val bits = (bytes[0].toInt() and 0xFF) or ((bytes[1].toInt() and 0xFF) shl 8)
                        when (owner) {
                            RSC_MEASUREMENT -> client.notify = bits and 0x01 != 0
                            SC_CONTROL_POINT -> client.indicate = bits and 0x02 != 0
                        }
                        BluetoothGatt.GATT_SUCCESS
                    }
                }
                if (responseNeeded) {
                    respond(device, requestId, status, offset, null)
                }
                val answered = if (responseNeeded) "" else ", no response asked"
                note(
                    "${tag(device.address)} wrote ${short(uuid)} of ${short(owner)} = ${hex(bytes)}" +
                        " (offset $offset, prepared ${yesNo(preparedWrite)}): status $status$answered",
                )
                if (client != null && owner == RSC_MEASUREMENT && !client.notify) {
                    client.measurement = null
                }
                if (client != null && status == BluetoothGatt.GATT_SUCCESS) {
                    remember(device, client)
                }
                reportProgress()
            }
        }

        override fun onCharacteristicWriteRequest(
            device: BluetoothDevice,
            requestId: Int,
            characteristic: BluetoothGattCharacteristic,
            preparedWrite: Boolean,
            responseNeeded: Boolean,
            offset: Int,
            value: ByteArray?,
        ) {
            val uuid = characteristic.uuid
            val bytes = value?.copyOf() ?: ByteArray(0)
            handler.post { controlPointWrite(device, requestId, uuid, preparedWrite, responseNeeded, offset, bytes) }
        }

        override fun onExecuteWrite(device: BluetoothDevice, requestId: Int, execute: Boolean) {
            // No prepared writes are taken.
            handler.post {
                respond(device, requestId, BluetoothGatt.GATT_REQUEST_NOT_SUPPORTED, 0, null)
                note(
                    "${tag(device.address)} execute write (execute ${yesNo(execute)}): " +
                        "status ${BluetoothGatt.GATT_REQUEST_NOT_SUPPORTED}",
                )
            }
        }

        override fun onNotificationSent(device: BluetoothDevice, status: Int) {
            val address = device.address
            handler.post {
                val s = seen[address]
                if (s != null && server != null) {
                    if (status != BluetoothGatt.GATT_SUCCESS) {
                        s.failed += 1
                        // The first failure of a count period; the rest are counted.
                        if (!s.failureNoted) {
                            s.failureNoted = true
                            note("${s.tag} notification failed: status $status")
                        }
                    } else {
                        s.sent += 1
                        if (!s.firstSent) {
                            s.firstSent = true
                            note("${s.tag} first notification delivered")
                        }
                    }
                }
                val client = clients[address] ?: return@post
                client.inFlight = false
                pump(device, client)
            }
        }
    }

    /**
     * A write to the SC Control Point (the only writable characteristic): answered here, with
     * the service's errors first (RSCS 1.0 §3.4), then the Response Code indication. Set
     * Cumulative Value is applied as an offset to the total distance sent; every other op code
     * is "op code not supported".
     */
    private fun controlPointWrite(
        device: BluetoothDevice,
        requestId: Int,
        uuid: UUID,
        preparedWrite: Boolean,
        responseNeeded: Boolean,
        offset: Int,
        value: ByteArray,
    ) {
        val client = client(device)
        val status = when {
            client == null || uuid != SC_CONTROL_POINT -> BluetoothGatt.GATT_WRITE_NOT_PERMITTED
            preparedWrite || offset != 0 -> BluetoothGatt.GATT_REQUEST_NOT_SUPPORTED
            value.isEmpty() -> BluetoothGatt.GATT_INVALID_ATTRIBUTE_LENGTH
            !client.indicate -> ATT_CCCD_IMPROPERLY_CONFIGURED
            client.answerOutstanding -> ATT_PROCEDURE_ALREADY_IN_PROGRESS
            else -> BluetoothGatt.GATT_SUCCESS
        }
        if (responseNeeded) {
            respond(device, requestId, status, offset, null)
        }
        val answered = if (responseNeeded) "" else ", no response asked"
        note(
            "${tag(device.address)} wrote ${short(uuid)} = ${hex(value)}" +
                " (offset $offset, prepared ${yesNo(preparedWrite)}): status $status$answered",
        )
        if (status != BluetoothGatt.GATT_SUCCESS || client == null) {
            return
        }
        val op = value[0].toInt() and 0xFF
        val result = when {
            op != OP_SET_CUMULATIVE_VALUE -> RESPONSE_OP_CODE_NOT_SUPPORTED
            value.size < 5 -> RESPONSE_INVALID_PARAMETER
            else -> {
                val wanted = (value[1].toLong() and 0xFF) or
                    ((value[2].toLong() and 0xFF) shl 8) or
                    ((value[3].toLong() and 0xFF) shl 16) or
                    ((value[4].toLong() and 0xFF) shl 24)
                distanceOffset = wanted - lastTotal
                RESPONSE_SUCCESS
            }
        }
        note("${tag(device.address)} control point op ${String.format("0x%02X", op)}: result $result")
        client.answer = byteArrayOf(OP_RESPONSE_CODE.toByte(), op.toByte(), result.toByte())
        client.answerOutstanding = true
        pump(device, client)
    }

    private fun sendNow(measurement: ByteArray) {
        if (server == null) {
            return
        }
        val value = withOffset(measurement)
        val manager = context?.getSystemService(BluetoothManager::class.java) ?: return
        val connected = try {
            manager.getConnectedDevices(BluetoothProfile.GATT)
        } catch (e: SecurityException) {
            return
        }
        for (device in connected) {
            val client = clients[device.address] ?: continue
            if (!client.notify) {
                continue
            }
            // Only the newest waits: an older measurement is dropped, not queued.
            client.measurement = value
            pump(device, client)
        }
    }

    /** Sends what waits for `device` unless something is on its way: an answer first. */
    private fun pump(device: BluetoothDevice, client: Client) {
        if (client.inFlight) {
            return
        }
        val answer = client.answer
        if (answer != null) {
            client.answer = null
            val characteristic = controlPointCharacteristic ?: return
            // The procedure ends once the answer went out (or could not).
            client.inFlight = notify(device, characteristic, answer, true)
            if (!client.inFlight) {
                client.answerOutstanding = false
            }
            return
        }
        // An answer that went out ends its procedure at the next pump.
        client.answerOutstanding = false
        val measurement = client.measurement ?: return
        client.measurement = null
        val characteristic = measurementCharacteristic ?: return
        client.inFlight = notify(device, characteristic, measurement, false)
        if (!client.inFlight) {
            seen[device.address]?.let { it.notQueued += 1 }
        }
    }

    /** One notification (`confirm` false) or indication; `true` if it is on its way. */
    private fun notify(
        device: BluetoothDevice,
        characteristic: BluetoothGattCharacteristic,
        value: ByteArray,
        confirm: Boolean,
    ): Boolean {
        val open = server ?: return false
        return try {
            if (Build.VERSION.SDK_INT >= 33) {
                open.notifyCharacteristicChanged(device, characteristic, confirm, value) ==
                    BluetoothStatusCodes.SUCCESS
            } else {
                notifyLegacy(open, device, characteristic, value, confirm)
            }
        } catch (e: RuntimeException) {
            Log.w(TAG, "foot pod: notify", e)
            false
        }
    }

    @Suppress("DEPRECATION")
    private fun notifyLegacy(
        open: BluetoothGattServer,
        device: BluetoothDevice,
        characteristic: BluetoothGattCharacteristic,
        value: ByteArray,
        confirm: Boolean,
    ): Boolean {
        characteristic.value = value
        return open.notifyCharacteristicChanged(device, characteristic, confirm)
    }

    /**
     * The measurement with the Set Cumulative Value offset applied to its total distance,
     * held between 0 and the largest uint32 (the service does not allow it to roll over).
     */
    private fun withOffset(measurement: ByteArray): ByteArray {
        if (measurement.isEmpty()) {
            return measurement
        }
        val flags = measurement[0].toInt() and 0xFF
        if (flags and FLAG_TOTAL_DISTANCE == 0) {
            return measurement
        }
        val at = if (flags and FLAG_STRIDE_LENGTH != 0) 6 else 4
        if (measurement.size < at + 4) {
            return measurement
        }
        val total = (measurement[at].toLong() and 0xFF) or
            ((measurement[at + 1].toLong() and 0xFF) shl 8) or
            ((measurement[at + 2].toLong() and 0xFF) shl 16) or
            ((measurement[at + 3].toLong() and 0xFF) shl 24)
        lastTotal = total
        if (distanceOffset == 0L) {
            return measurement
        }
        val shifted = (total + distanceOffset).coerceIn(0L, MAX_TOTAL)
        val out = measurement.copyOf()
        for (i in 0 until 4) {
            out[at + i] = ((shifted shr (8 * i)) and 0xFF).toByte()
        }
        return out
    }
}
