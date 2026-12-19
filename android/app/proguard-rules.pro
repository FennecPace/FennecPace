# Code that only native code reaches through JNI: R8 cannot see those uses and would remove or
# rename it.

# btleplug's Java side and its vendored helper classes (see btleplug's README, "Android").
-keep class com.nonpolynomial.** { *; }
-keep class io.github.gedgygedgy.** { *; }

# The activity is the app's whole JNI surface: crates/app-android calls its methods by name
# (setRunState, setPinned, leaveApp, shareFile, setKeepScreenOn, speak, stopSpeaking, duckFor,
# pickDataFile, installUpdate, openUrl, footPodStart, footPodStop, footPodSend, hasCamera,
# openScanner, scanAnswer) and implements its `external` ones (nativeBluetoothPermission,
# nativeBack, nativeSmallWindow, nativeTransferLink, nativeWorkoutFile*, nativeDataFile*).
# All of its members are kept, so a method added for the native side needs no rule of its own; a
# list of names went stale once and R8 removed the method behind it.
-keep class io.fennecpace.app.MainActivity { *; }

# The foot pod server's native methods are found by class and method name
# (Java_io_fennecpace_app_FootPodServer_nativeFootPodState, ..._nativeFootPodNote,
# ..._nativeFootPodHint).
-keep class io.fennecpace.app.FootPodServer {
    native <methods>;
}

# The scanner bridge's native methods, the same way (Java_io_fennecpace_app_CodeScan_nativeScanned,
# ..._nativeScannerEvent).
-keep class io.fennecpace.app.CodeScan {
    native <methods>;
}
