//! The desktop client for the Proscenium node; see the library. On Android the app starts
//! from the library's `android_main` instead.

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    proscenium::run()
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn main() {}
