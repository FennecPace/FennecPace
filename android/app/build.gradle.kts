// The FennecPace Android app: a NativeActivity subclass (Kotlin) around the native library built
// from the Cargo workspace (crates/app-android) with cargo-ndk.
//
// Gradle properties (all optional; CI sets them from packaging/version.sh):
//   fennecpace.versionName  shown version, e.g. 0.2.0 or 0.2.0-dev.1a2b3c4d   (default 0.0.0-local)
//   fennecpace.versionCode  Android version code, see android/README.md       (default 1)
//   fennecpace.dev          true: development build, installed next to the release as
//                           io.fennecpace.app.dev, named "FennecPace Dev"
//   fennecpace.cargo        cargo executable                                    (default cargo)
// Release signing comes from the environment, see android/README.md: FENNECPACE_KEYSTORE,
// FENNECPACE_KEYSTORE_PASSWORD, FENNECPACE_KEY_ALIAS, FENNECPACE_KEY_PASSWORD. Without them the
// release APK is signed with the debug key of the machine that builds it.

import groovy.json.JsonSlurper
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

val workspaceDir: File = rootDir.parentFile
val cargoExecutable = providers.gradleProperty("fennecpace.cargo").getOrElse("cargo")
val dev = providers.gradleProperty("fennecpace.dev").map(String::toBoolean).getOrElse(false)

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
        if (dev) {
            applicationIdSuffix = ".dev"
            manifestPlaceholders["appLabel"] = "FennecPace Dev"
        }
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
            environment("ANDROID_HOME", sdk.path)
            environment("ANDROID_NDK_HOME", sdk.resolve("ndk/${ndkVersion.get()}").path)
            // The Slint Android backend compiles a small Java helper against this platform.
            environment("ANDROID_JAR", sdk.resolve("platforms/android-${sdkLevel.get()}/android.jar").path)
        }
    }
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
        }
        variant.sources.jniLibs?.addGeneratedSourceDirectory(build, CargoNdk::outputDir)
        variant.sources.java?.addStaticSourceDirectory(btleplugJava)
    }
}
