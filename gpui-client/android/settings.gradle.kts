// The Android app of the GPUI client: packages the Rust library and the Java half of the
// vendored gpui-mobile into an APK. `build.sh` builds the library first.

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

rootProject.name = "ProsceniumGpui"
include(":app")
