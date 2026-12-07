//! A video player for GPUI applications, built on GStreamer.
//!
//! GStreamer 1.14 or later and its plugins must be installed. A [`Video`] plays a URI in a
//! pipeline of its own, with a worker thread pulling frames; [`video`] makes an element
//! that paints the latest frame and keeps requesting frames while it plays.

mod color;
mod element;
mod error;
mod video;

pub use element::{VideoElement, video};
pub use error::Error;
pub use gpui;
pub use gstreamer as gst;
pub use url::Url;
pub use video::{Position, Video, VideoOptions};
