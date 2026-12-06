plugins {
    id("com.android.application")
}

android {
    namespace = "com.proscenium.gpui"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.proscenium.gpui"
        // Vulkan 1.0 is available from API 26.
        minSdk = 26
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
        // The library GpuiActivity loads: libproscenium_gpui.so, built by build.sh.
        manifestPlaceholders["nativeLibraryName"] = "proscenium_gpui"
    }

    buildTypes {
        release {
            isMinifyEnabled = false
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
