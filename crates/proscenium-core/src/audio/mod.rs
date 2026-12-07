pub mod aec;
pub mod android;
pub mod capture;
pub mod codec;
mod device;
pub mod mic;
pub mod playback;
pub mod transport;

pub use capture::SharedCapture;
pub use codec::{FRAME_SIZE, OpusDecoder, OpusEncoder, SAMPLES_PER_FRAME};
pub use device::lock;
pub use mic::{MicConfig, PCM_CHANNEL_CAPACITY, spawn_mic_thread};
pub use playback::{AudioPlayback, PLAYBACK_CAPACITY_FRAMES, SharedPlayback};
pub use transport::{TAG_CHECKPOINT, TAG_NORMAL, WireFrame, read_audio_frame, write_audio_frame};

use capture::device_name;
use cpal::traits::HostTrait;
use std::collections::HashSet;

#[derive(Debug, Clone)]
pub struct AudioDevice {
    pub name: String,
    pub is_default: bool,
}

/// List the input devices offered for choice (`offered`), deduplicated by name.
pub fn list_input_devices() -> Vec<AudioDevice> {
    let host = cpal::default_host();
    listed(host.input_devices(), host.default_input_device())
}

/// List the output devices offered for choice (`offered`), deduplicated by name.
pub fn list_output_devices() -> Vec<AudioDevice> {
    let host = cpal::default_host();
    listed(host.output_devices(), host.default_output_device())
}

/// The offered devices of `devices`, the first of each name, with the one named like
/// `default` marked as the default.
fn listed<E>(
    devices: Result<impl Iterator<Item = cpal::Device>, E>,
    default: Option<cpal::Device>,
) -> Vec<AudioDevice> {
    let default_name = default.map(|d| device_name(&d));
    let mut seen = HashSet::new();
    devices
        .map(|devices| {
            devices
                .filter(offered)
                .map(|d| device_name(&d))
                .filter(|name| seen.insert(name.clone()))
                .map(|name| AudioDevice {
                    is_default: default_name.as_ref() == Some(&name),
                    name,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Whether `device` is offered for choice: on ALSA, `alsa_pcm_offered` of its PCM name.
#[cfg(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd"
))]
fn offered(device: &cpal::Device) -> bool {
    use cpal::traits::DeviceTrait;
    // cpal's ALSA host, the default host on these systems, reports the PCM name as the
    // description's driver.
    device
        .description()
        .ok()
        .and_then(|description| description.driver().map(alsa_pcm_offered))
        .unwrap_or(true)
}

/// Whether `device` is offered for choice: every device of the platform's host.
#[cfg(not(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd"
)))]
fn offered(_device: &cpal::Device) -> bool {
    true
}

/// Whether the ALSA PCM `pcm`, such as `hdmi:CARD=NVidia,DEV=0`, is offered: PCMs bound to
/// a sound card (a `CARD=` argument) and the sound servers' PCMs (`pipewire`, `pulse`,
/// `jack`, `bluealsa`). Left out are the other PCMs without a card, which are plugins
/// (rate converters, channel up- and downmixers, `null`, OSS emulation, Speex DSP);
/// `default`, which the system default choice opens; and `usbstream`, which ALSA lists
/// for every card but which opens only on some USB audio interfaces.
#[cfg(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd"
))]
fn alsa_pcm_offered(pcm: &str) -> bool {
    let (plugin, arguments) = pcm.split_once(':').unwrap_or((pcm, ""));
    match plugin {
        "pipewire" | "pulse" | "jack" | "bluealsa" => true,
        "usbstream" => false,
        _ => arguments
            .split(',')
            .any(|argument| argument.starts_with("CARD=")),
    }
}

#[cfg(all(
    test,
    any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd"
    )
))]
mod tests {
    use super::alsa_pcm_offered;

    #[test]
    fn alsa_cards_and_sound_servers_are_offered_and_plugins_are_not() {
        for pcm in [
            "sysdefault:CARD=Generic_1",
            "front:CARD=Generic_1,DEV=0",
            "hdmi:CARD=NVidia,DEV=0",
            "hw:CARD=2,DEV=0",
            "plughw:CARD=2,DEV=0",
            "pipewire",
            "pulse",
            "jack",
            "bluealsa:DEV=00:11:22:33:44:55,PROFILE=a2dp",
        ] {
            assert!(alsa_pcm_offered(pcm), "{pcm}");
        }
        for pcm in [
            "default",
            "null",
            "lavrate",
            "samplerate",
            "speexrate",
            "oss",
            "speex",
            "upmix",
            "vdownmix",
            "usbstream:CARD=NVidia",
        ] {
            assert!(!alsa_pcm_offered(pcm), "{pcm}");
        }
    }
}
