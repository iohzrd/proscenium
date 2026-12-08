//! A demo peer for trying the client.
//!
//! Usage: `cargo run --example demo_peer -- <client-data-dir> <peer-data-dir>`
//!
//! Run it while the client is closed. It opens the client's node headless, gives it a
//! profile if it has none (an existing profile is kept), makes it follow the peer, and
//! has the peer post (with images and mentions) and send direct messages. It then stops the client's node and keeps the peer online to
//! serve its images and to answer every direct message with an echo. Start the client
//! with `PROSCENIUM_DATA_DIR=<client-data-dir>` while the peer runs.

use futures_lite::future::Boxed;
use node::host::{AppEvent, ConfirmRequest, Frontend};
use node::{AppState, api};
use protocol::MediaAttachment;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const POSTS: usize = 72;
const MESSAGES: usize = 60;

/// Accepts every confirmation and forwards events to the peer's loop.
struct Headless(mpsc::UnboundedSender<AppEvent>);

impl Frontend for Headless {
    fn emit(&self, event: AppEvent) {
        let _ = self.0.send(event);
    }

    fn confirm(&self, _: ConfirmRequest) -> Boxed<bool> {
        Box::pin(async { true })
    }

    fn request_restart(&self) {}
}

/// Write an RGB PNG of `width` x `height` whose pixels `pixel` gives.
fn write_png(
    path: &Path,
    width: u32,
    height: u32,
    pixel: impl Fn(u32, u32) -> [u8; 3],
) -> Result<()> {
    let mut encoder = png::Encoder::new(BufWriter::new(File::create(path)?), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut data = Vec::with_capacity((width * height * 3) as usize);
    for y in 0..height {
        for x in 0..width {
            data.extend_from_slice(&pixel(x, y));
        }
    }
    encoder.write_header()?.write_image_data(&data)?;
    Ok(())
}

/// Test files in `dir`: gradients of several shapes, a 14 MB noise image above the
/// automatic download limit, and bytes named as a video.
fn write_media(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let gradient = |from: [u8; 3], to: [u8; 3], height: u32| {
        move |_: u32, y: u32| {
            let t = y as f32 / height as f32;
            std::array::from_fn(|i| (from[i] as f32 * (1. - t) + to[i] as f32 * t) as u8)
        }
    };
    write_png(
        &dir.join("avatar.png"),
        256,
        256,
        gradient([230, 90, 60], [120, 40, 160], 256),
    )?;
    write_png(
        &dir.join("landscape.png"),
        900,
        600,
        gradient([30, 120, 200], [20, 200, 140], 600),
    )?;
    write_png(
        &dir.join("tall.png"),
        400,
        1000,
        gradient([240, 200, 40], [200, 60, 60], 1000),
    )?;
    let mut seed = 0x9e37_79b9_u32;
    let noise: Vec<u8> = (0..2200 * 2200 * 3)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        })
        .collect();
    write_png(&dir.join("noise.png"), 2200, 2200, |x, y| {
        let i = ((y * 2200 + x) * 3) as usize;
        [noise[i], noise[i + 1], noise[i + 2]]
    })?;
    File::create(dir.join("clip.mp4"))?.write_all(&noise[..200_000])?;
    Ok(())
}

async fn attach(state: &Arc<AppState>, dir: &Path, name: &str) -> Result<MediaAttachment> {
    Ok(api::add_blob_from_file(state, &dir.join(name)).await?)
}

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("warn,demo_peer=info"),
    )
    .init();
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [client_dir, peer_dir] = &args[..] else {
        return Err("usage: demo_peer <client-data-dir> <peer-data-dir>".into());
    };
    let media = peer_dir.join("demo-media");
    write_media(&media)?;

    let (client_tx, _client_rx) = mpsc::unbounded_channel();
    let client = node::start(client_dir.clone(), Arc::new(Headless(client_tx))).await?;
    let (peer_tx, mut peer_events) = mpsc::unbounded_channel();
    let peer = node::start(peer_dir.clone(), Arc::new(Headless(peer_tx))).await?;
    let client_pubkey = api::get_pubkey(&client).await?;
    let peer_pubkey = api::get_pubkey(&peer).await?;

    // An existing profile is kept; only an empty data directory gets one.
    if api::get_my_profile(&client).await?.is_none() {
        api::save_my_profile(
            &client,
            "Gee Pew Eye".into(),
            "GPUI client".into(),
            None,
            None,
            "public".into(),
        )
        .await?;
    }
    let avatar = attach(&peer, &media, "avatar.png").await?;
    api::save_my_profile(
        &peer,
        "Bea Demo".into(),
        "Demo peer".into(),
        Some(avatar.hash),
        Some(avatar.ticket),
        "public".into(),
    )
    .await?;

    let images = ["landscape.png", "tall.png"];
    for i in 0..POSTS {
        let mut content = format!("Post number {i} from Bea.");
        let mut media_list = Vec::new();
        match i % 9 {
            0 => media_list.push(attach(&peer, &media, images[(i / 9) % images.len()]).await?),
            3 => content.push_str(&format!(" Hey @{client_pubkey}, does this mention render?")),
            5 => {
                media_list.push(attach(&peer, &media, "landscape.png").await?);
                media_list.push(attach(&peer, &media, "tall.png").await?);
            }
            7 => content.push_str(
                " A longer post to check wrapping: Lorem ipsum dolor sit amet, consectetur \
                 adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna \
                 aliqua. Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris.",
            ),
            _ => {}
        }
        if i == POSTS - 2 {
            content.push_str(" A 14 MB image, above the automatic download limit.");
            media_list.push(attach(&peer, &media, "noise.png").await?);
        }
        if i == POSTS - 1 {
            content.push_str(" A video. Unicode: cafe\u{301}, \u{4f60}\u{597d}, \u{05e9}\u{05dc}\u{05d5}\u{05dd}.");
            media_list.push(attach(&peer, &media, "clip.mp4").await?);
        }
        let new = api::NewPost {
            content,
            media: media_list,
            ..Default::default()
        };
        api::create_post(&peer, new).await?;
    }

    let peer_node = api::get_node_id(&peer).await?;
    api::follow_user(&client, peer_node, Some(peer_pubkey.clone())).await?;
    let client_node = api::get_node_id(&client).await?;
    api::follow_user(&peer, client_node, Some(client_pubkey.clone())).await?;

    for i in 0..MESSAGES {
        let media_list = if i == MESSAGES - 3 {
            Some(vec![attach(&peer, &media, "landscape.png").await?])
        } else {
            None
        };
        let content = format!("DM {i} from Bea");
        api::send_dm(&peer, client_pubkey.clone(), content, media_list, None).await?;
    }

    for _ in 0..30 {
        let posts = api::get_feed(&client, Some(POSTS), None, None).await?.len();
        let messages =
            api::get_dm_messages(&client, peer_pubkey.clone(), Some(MESSAGES), None, None)
                .await?
                .len();
        log::info!("the client has {posts}/{POSTS} posts and {messages}/{MESSAGES} messages");
        if posts >= POSTS && messages >= MESSAGES {
            break;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    node::shutdown(&client).await;
    drop(client);
    log::info!(
        "ready: start the client with PROSCENIUM_DATA_DIR={}",
        client_dir.display()
    );

    loop {
        tokio::select! {
            event = peer_events.recv() => {
                let Some(event) = event else { break };
                if let AppEvent::DmReceived { from, message, .. } = event {
                    let reply = format!("echo: {}", message.content);
                    if let Err(e) = api::send_dm(&peer, from, reply, None, None).await {
                        log::warn!("echo failed: {e}");
                    }
                }
            }
            _ = tokio::signal::ctrl_c() => break,
        }
    }
    node::shutdown(&peer).await;
    Ok(())
}
