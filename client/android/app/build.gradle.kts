plugins {
    id("com.android.application")
}

// The version is the client crate's: versionName is it, versionCode encodes it as
// major * 1000000 + minor * 1000 + patch, the encoding of the Tauri app's builds (0.2.x),
// which a new version must exceed for Android to install it over them.
val crateVersion: String = Regex("""(?m)^version = "([0-9]+\.[0-9]+\.[0-9]+)"""")
    .find(file("../../Cargo.toml").readText())
    ?.groupValues?.get(1)
    ?: error("no version in client/Cargo.toml")
val crateVersionCode: Int = crateVersion.split(".").map(String::toInt)
    .let { (major, minor, patch) -> major * 1000000 + minor * 1000 + patch }

// A release build is signed with the keystore named by these variables, when they are
// set; otherwise it is left unsigned.
val keystore: String? = System.getenv("PROSCENIUM_KEYSTORE")

android {
    namespace = "com.proscenium.app"
    compileSdk = 36

    defaultConfig {
        // The name on Google Play, where com.proscenium.app is taken. It is permanent. The
        // desktop builds keep com.proscenium.app, which names their data directory.
        applicationId = "app.identia.proscenium"
        // Vulkan 1.0 is available from API 26.
        minSdk = 26
        targetSdk = 36
        versionCode = crateVersionCode
        versionName = crateVersion
        // The library GpuiActivity loads: libproscenium.so, built by build.sh.
        manifestPlaceholders["nativeLibraryName"] = "proscenium"
    }

    signingConfigs {
        if (keystore != null) {
            create("release") {
                storeFile = file(keystore)
                storePassword = System.getenv("PROSCENIUM_KEYSTORE_PASSWORD")
                keyAlias = System.getenv("PROSCENIUM_KEY_ALIAS")
                keyPassword = System.getenv("PROSCENIUM_KEY_PASSWORD")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            if (keystore != null) {
                signingConfig = signingConfigs.getByName("release")
            }
        }
    }

    packaging {
        jniLibs {
            // A release APK compresses the library, which is downloaded rather than
            // installed from the build machine; it is extracted on installation. A debug
            // APK stores it as is, which packages and installs faster.
            useLegacyPackaging = gradle.startParameter.taskNames.any { it.contains("Release") }
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    sourceSets {
        getByName("main") {
            // The Java half of the platform lives with its Rust half.
            java.directories.add("../../vendor/gpui-mobile/java")
        }
    }
}

dependencies {
    // GpuiActivity holds the splash screen until the native side is ready.
    implementation("androidx.core:core-splashscreen:1.2.0")
}
