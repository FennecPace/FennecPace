// The FennecPace Android app: a NativeActivity subclass (Kotlin) around the native library built
// from the Cargo workspace (crates/app-android) with cargo-ndk.
//
// Gradle properties (all optional; CI sets them from packaging/version.sh):
//   fennecpace.versionName  shown version, e.g. 0.4.2 or 0.4.2-pre.3.g1a2b3c4d  (default 0.0.0-local)
//   fennecpace.versionCode  Android version code, see android/README.md       (default 1)
// Every build is the same app (io.fennecpace.app, "FennecPace"): a development build installs
// over a release and a release over a development build, so a phone holds one FennecPace.
//   fennecpace.cargo        cargo executable                                    (default cargo)
// Release signing comes from the environment, see android/README.md: FENNECPACE_KEYSTORE,
// FENNECPACE_KEYSTORE_PASSWORD, FENNECPACE_KEY_ALIAS, FENNECPACE_KEY_PASSWORD. Without them the
// release APK is signed with the debug key of the machine that builds it.

import groovy.json.JsonSlurper
import java.net.URI
import java.security.MessageDigest
import java.util.zip.ZipFile
import javax.inject.Inject

plugins {
    id("com.android.application")
}

/** API level of the platform the app is compiled against and targets. */
val appSdkLevel = 36

/** Android 8.0, the minimum of the Slint Android backend. */
val appMinSdkLevel = 26

/** Native ABIs: 64-bit ARM phones only (see android/README.md). */
val appAbis = listOf("arm64-v8a")

/**
 * ONNX Runtime, the inference runtime of the built-in voice: Microsoft's official Android build
 * (Maven Central `com.microsoft.onnxruntime:onnxruntime-android`), the version the desktop
 * packages ship (packaging/voice/fetch.sh) and the `ort` crate's API level (24) accepts. Only its
 * `libonnxruntime.so` for [appAbis] goes into the APK; the voices themselves are downloaded in
 * the app. Each file is checked against its pinned SHA-256.
 */
val onnxRuntimeVersion = "1.32.0"
val onnxRuntimeFiles = mapOf(
    "onnxruntime-android.aar" to (
        "https://repo1.maven.org/maven2/com/microsoft/onnxruntime/onnxruntime-android/" +
            "$onnxRuntimeVersion/onnxruntime-android-$onnxRuntimeVersion.aar" to
            "8e8dbb412ed4939675a157702f0c1e3621b436a645af7f7244536ac20bfad628"
        ),
    "LICENSE" to (
        "https://raw.githubusercontent.com/microsoft/onnxruntime/v$onnxRuntimeVersion/LICENSE" to
            "2f07c72751aed99790b8a4869cf2311df85a860b22ded05fa22803587a48922c"
        ),
    "ThirdPartyNotices.txt" to (
        "https://raw.githubusercontent.com/microsoft/onnxruntime/v$onnxRuntimeVersion/" +
            "ThirdPartyNotices.txt" to
            "d8696258afcf9df7827a5e01d6b6d55ee9b461b4e82020f5f48242deb9cc2270"
        ),
)

val workspaceDir: File = rootDir.parentFile
val cargoExecutable = providers.gradleProperty("fennecpace.cargo").getOrElse("cargo")

android {
    namespace = "io.fennecpace.app"
    compileSdk = appSdkLevel
    // r30 or newer: the prebuilt Skia renderer that Slint downloads needs its C++ library.
    ndkVersion = "30.0.16248370"

    defaultConfig {
        applicationId = "io.fennecpace.app"
        minSdk = appMinSdkLevel
        targetSdk = appSdkLevel
        versionCode = providers.gradleProperty("fennecpace.versionCode").getOrElse("1").toInt()
        versionName = providers.gradleProperty("fennecpace.versionName").getOrElse("0.0.0-local")
        manifestPlaceholders["appLabel"] = "FennecPace"
        ndk {
            abiFilters += appAbis
        }
    }

    signingConfigs {
        val keystore = System.getenv("FENNECPACE_KEYSTORE")
        if (!keystore.isNullOrEmpty()) {
            create("release") {
                storeFile = file(keystore)
                storePassword = System.getenv("FENNECPACE_KEYSTORE_PASSWORD")
                keyAlias = System.getenv("FENNECPACE_KEY_ALIAS")
                keyPassword = System.getenv("FENNECPACE_KEY_PASSWORD")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
            signingConfig = signingConfigs.findByName("release") ?: signingConfigs.getByName("debug")
        }
        // The same app for Google Play (`bundlePlay`): the store updates it, so the native
        // library is built without the app's own updater (feature `store` of crates/app-android)
        // and src/play/AndroidManifest.xml takes the permission to install packages out.
        create("play") {
            initWith(getByName("release"))
        }
    }

    packaging {
        jniLibs {
            // Native libraries compressed in the APK and unpacked at install: the download is
            // about 40 MB smaller than with them stored (the voice runtime alone is 36 MB
            // uncompressed, 14 MB compressed), for some disk space on the phone.
            useLegacyPackaging = true
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    // FileProvider only: hands an exported report to the system share sheet.
    implementation("androidx.core:core:1.17.0") {
        // Pulled in for start-up profiles only; they would add a provider and an exported
        // receiver to the manifest that this app has no use for.
        exclude(group = "androidx.profileinstaller")
        exclude(group = "androidx.startup")
    }
    // "Scan codes" (phone transfer): the camera preview and continuous QR decoding of ZXing
    // Android Embedded and the ZXing decoder itself, both Apache-2.0, plain Java, no Google
    // Play services. Exact versions; the decoder is the one the scanner names as its own
    // dependency. Listed in packaging/licences/components.tsv.
    implementation("com.journeyapps:zxing-android-embedded:4.3.0")
    implementation("com.google.zxing:core:3.4.1")
}

/**
 * The Java side of btleplug, compiled into the app from the sources of the btleplug version in
 * Cargo.lock, so that it always matches the Rust side.
 */
val btleplugJava: String = run {
    val metadata = providers.exec {
        workingDir = workspaceDir
        commandLine(
            cargoExecutable, "metadata", "--format-version", "1", "--locked",
            "--filter-platform", "aarch64-linux-android",
        )
    }.standardOutput.asText.get()

    @Suppress("UNCHECKED_CAST")
    val packages = (JsonSlurper().parseText(metadata) as Map<String, Any>)["packages"] as List<Map<String, Any>>
    val btleplug = packages.single { it["name"] == "btleplug" }
    File(btleplug["manifest_path"] as String).resolveSibling("src/droidplug/java/src/main/java").path
}

/** Builds the native library for every ABI into `outputDir/<abi>/`. */
abstract class CargoNdk : DefaultTask() {
    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @get:Internal
    abstract val workspace: DirectoryProperty

    @get:Internal
    abstract val sdkDirectory: DirectoryProperty

    @get:Input
    abstract val ndkVersion: Property<String>

    @get:Input
    abstract val sdkLevel: Property<Int>

    @get:Input
    abstract val minSdkLevel: Property<Int>

    @get:Input
    abstract val abis: ListProperty<String>

    @get:Input
    abstract val cargo: Property<String>

    /** Cargo features of the native library, on top of its defaults. */
    @get:Input
    abstract val features: ListProperty<String>

    @get:Inject
    abstract val execOperations: ExecOperations

    init {
        // Cargo decides what is up to date; a build without changes takes a second.
        outputs.upToDateWhen { false }
    }

    @TaskAction
    fun build() {
        val sdk = sdkDirectory.get().asFile
        val out = outputDir.get().asFile
        out.deleteRecursively()
        val targets = abis.get().flatMap { listOf("-t", it) }
        execOperations.exec {
            workingDir = workspace.get().asFile
            executable = cargo.get()
            args(listOf("ndk") + targets + listOf("-P", minSdkLevel.get().toString(), "-o", out.path))
            args("build", "--release", "--locked", "-p", "fennecpace-android")
            args(features.get().flatMap { listOf("--features", it) })
            environment("ANDROID_HOME", sdk.path)
            environment("ANDROID_NDK_HOME", sdk.resolve("ndk/${ndkVersion.get()}").path)
            // The Slint Android backend compiles a small Java helper against this platform.
            environment("ANDROID_JAR", sdk.resolve("platforms/android-${sdkLevel.get()}/android.jar").path)
        }
    }
}

/** Downloads pinned files into `outputDir`, each checked against its SHA-256. */
abstract class PinnedDownload : DefaultTask() {
    /** File name to (URL, SHA-256). */
    @get:Input
    abstract val files: MapProperty<String, Pair<String, String>>

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @TaskAction
    fun download() {
        val out = outputDir.get().asFile
        out.mkdirs()
        for ((name, pin) in files.get()) {
            val (url, sha256) = pin
            val file = out.resolve(name)
            if (file.isFile && sha256Of(file) == sha256) continue
            val part = out.resolve("$name.part")
            URI(url).toURL().openStream().use { input ->
                part.outputStream().use { input.copyTo(it) }
            }
            val got = sha256Of(part)
            if (got != sha256) {
                part.delete()
                throw GradleException("$url: SHA-256 $got, expected $sha256")
            }
            part.renameTo(file)
        }
    }

    private fun sha256Of(file: File): String {
        val digest = MessageDigest.getInstance("SHA-256")
        file.inputStream().use { input ->
            val buffer = ByteArray(1 shl 16)
            while (true) {
                val n = input.read(buffer)
                if (n < 0) break
                digest.update(buffer, 0, n)
            }
        }
        return digest.digest().joinToString("") { "%02x".format(it) }
    }
}

/** The voice runtime's library for each ABI, taken from the downloaded AAR, as `<abi>/`. */
abstract class VoiceRuntime : DefaultTask() {
    @get:InputDirectory
    abstract val downloads: DirectoryProperty

    @get:Input
    abstract val abis: ListProperty<String>

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @TaskAction
    fun extract() {
        val out = outputDir.get().asFile
        out.deleteRecursively()
        ZipFile(downloads.get().asFile.resolve("onnxruntime-android.aar")).use { aar ->
            for (abi in abis.get()) {
                val entry = aar.getEntry("jni/$abi/libonnxruntime.so")
                    ?: throw GradleException("the ONNX Runtime AAR has no library for $abi")
                val target = out.resolve("$abi/libonnxruntime.so")
                target.parentFile.mkdirs()
                aar.getInputStream(entry).use { input ->
                    target.outputStream().use { input.copyTo(it) }
                }
            }
        }
    }
}

/**
 * The licence notices of the built-in voice, as APK assets under `licenses/`: the voices' and
 * the runtime's notice (packaging/voice/NOTICE.txt, the same file the desktop packages ship,
 * with ONNX Runtime's licence appended) and the runtime's third-party notices.
 */
abstract class VoiceNotices : DefaultTask() {
    @get:InputFile
    abstract val notice: RegularFileProperty

    @get:InputDirectory
    abstract val downloads: DirectoryProperty

    @get:Input
    abstract val version: Property<String>

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @TaskAction
    fun write() {
        val out = outputDir.get().asFile.resolve("licenses")
        out.deleteRecursively()
        out.mkdirs()
        val downloaded = downloads.get().asFile
        val rule = "-".repeat(78)
        out.resolve("voice-NOTICE.txt").writeText(
            notice.get().asFile.readText() + "\n" + rule + "\n" +
                "ONNX Runtime ${version.get()}: LICENSE\n" + rule + "\n" +
                downloaded.resolve("LICENSE").readText(),
        )
        downloaded.resolve("ThirdPartyNotices.txt")
            .copyTo(out.resolve("onnxruntime-ThirdPartyNotices.txt"), overwrite = true)
    }
}

val onnxRuntimeDownload = tasks.register<PinnedDownload>("downloadVoiceRuntime") {
    files.set(onnxRuntimeFiles)
    outputDir.set(layout.buildDirectory.dir("downloads/onnxruntime-$onnxRuntimeVersion"))
}

androidComponents {
    onVariants { variant ->
        val name = variant.name.replaceFirstChar(Char::uppercaseChar)
        val build = tasks.register<CargoNdk>("cargoNdk$name") {
            workspace.set(workspaceDir)
            sdkDirectory.set(androidComponents.sdkComponents.sdkDirectory)
            ndkVersion.set(android.ndkVersion)
            sdkLevel.set(appSdkLevel)
            minSdkLevel.set(appMinSdkLevel)
            abis.set(appAbis)
            cargo.set(cargoExecutable)
            features.set(if (variant.buildType == "play") listOf("store") else emptyList())
        }
        variant.sources.jniLibs?.addGeneratedSourceDirectory(build, CargoNdk::outputDir)
        val runtime = tasks.register<VoiceRuntime>("voiceRuntime$name") {
            downloads.set(onnxRuntimeDownload.flatMap { it.outputDir })
            abis.set(appAbis)
        }
        variant.sources.jniLibs?.addGeneratedSourceDirectory(runtime, VoiceRuntime::outputDir)
        val notices = tasks.register<VoiceNotices>("voiceNotices$name") {
            notice.set(workspaceDir.resolve("packaging/voice/NOTICE.txt"))
            downloads.set(onnxRuntimeDownload.flatMap { it.outputDir })
            version.set(onnxRuntimeVersion)
        }
        variant.sources.assets?.addGeneratedSourceDirectory(notices, VoiceNotices::outputDir)
        variant.sources.java?.addStaticSourceDirectory(btleplugJava)
        val licenceList = tasks.register<LicenceList>("licenceList$name") {
            list.set(workspaceDir.resolve("packaging/licences/THIRD-PARTY-LICENSES.txt"))
        }
        variant.sources.assets?.addGeneratedSourceDirectory(licenceList, LicenceList::outputDir)
    }
}

/**
 * The third-party software in the app and its licence texts (packaging/licences, generated
 * from Cargo.lock), as the APK asset `licenses/THIRD-PARTY-LICENSES.txt`. Settings, About,
 * "Licences" hands it to the share sheet.
 */
abstract class LicenceList : DefaultTask() {
    @get:InputFile
    abstract val list: RegularFileProperty

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @TaskAction
    fun copy() {
        val out = outputDir.get().asFile.resolve("licenses")
        out.mkdirs()
        list.get().asFile.copyTo(out.resolve("THIRD-PARTY-LICENSES.txt"), overwrite = true)
    }
}
