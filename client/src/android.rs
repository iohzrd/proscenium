//! The Android entry point: gpui-mobile supplies the platform, and the accounts keep
//! their data in the app's internal storage.

use crate::{
    LOG_FILTER, RuntimeSlot, assets, background, forward_opened_urls, launch, links, open_account,
    scanner,
};
use android_activity::AndroidApp;
use gpui_kit::{Application, WindowOptions};
use gpui_mobile::android::jni;

/// Called by android-activity on the app's native thread; returns when the app exits.
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_filter(
                android_logger::FilterBuilder::new()
                    .parse(LOG_FILTER)
                    .build(),
            )
            .with_tag("proscenium"),
    );
    jni::install_panic_hook();

    let Some(data_dir) = app.internal_data_path() else {
        log::error!("the app has no internal data path");
        return;
    };
    let (accounts, opening) = match open_account(data_dir) {
        Ok(opened) => opened,
        Err(e) => {
            log::error!("the node failed to start: {e}");
            return;
        }
    };

    jni::init_platform(&app);
    let Some(platform) = jni::shared_platform() else {
        log::error!("gpui-mobile has no platform");
        return;
    };
    // The platform's event loop runs inside `run` until the activity is destroyed.
    let (incoming, incoming_receiver) = links::channel();
    let application = Application::with_platform(platform.into_rc()).with_assets(assets::AppAssets);
    forward_opened_urls(&application, incoming);
    let runtime = RuntimeSlot::default();
    application.run({
        let runtime = runtime.clone();
        move |cx| {
            cx.set_global(scanner::Camera::android());
            cx.set_global(background::Background::android());
            launch(
                accounts,
                opening,
                runtime,
                incoming_receiver,
                WindowOptions::default(),
                cx,
            )
        }
    });
    drop(runtime.take());
    // The activity was destroyed or the app quit, and the node stopped with it. GPUI
    // runs once per process, so an activity created in this process could not start the
    // app again: the process ends here, and with it the service that kept it running.
    if let Err(e) = gpui_mobile::android::background::stop() {
        log::warn!("stopping the background service: {e}");
    }
    std::process::exit(0);
}
