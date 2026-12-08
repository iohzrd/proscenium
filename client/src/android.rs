//! The Android entry point: gpui-mobile supplies the platform, and the node keeps its
//! data in the app's internal storage.

use crate::{
    LOG_FILTER, RuntimeSlot, assets, forward_opened_urls, launch, links, open_node, scanner,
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
    let opening = match open_node(data_dir) {
        Ok(opening) => opening,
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
            launch(
                opening,
                runtime,
                incoming_receiver,
                WindowOptions::default(),
                cx,
            )
        }
    });
    drop(runtime.take());
}
