// Gradle project of the Android app. The native library comes from the Cargo workspace one
// directory up (crates/app-android); see app/build.gradle.kts and android/README.md.
pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
    }
}

rootProject.name = "FennecPace"
include(":app")
