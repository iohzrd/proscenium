use crate::audio::android::{self, CommAudioDevice};
use crate::error::CmdResult;
use crate::state::AppState;
use protocol::{Id, Pubkey};
use std::sync::Arc;

pub async fn start_call(state: &Arc<AppState>, peer_pubkey: Pubkey) -> CmdResult<Id> {
    let call_id = state.call().start_call(&peer_pubkey).await?;
    Ok(call_id)
}

pub async fn accept_call(state: &Arc<AppState>, call_id: Id) -> CmdResult<()> {
    state.call().accept_call(&call_id).await
}

pub async fn reject_call(state: &Arc<AppState>, call_id: Id) -> CmdResult<()> {
    state.call().reject_call(&call_id).await
}

pub async fn hangup_call(state: &Arc<AppState>) -> CmdResult<()> {
    state.call().hangup().await
}

pub async fn toggle_mute_call(state: &Arc<AppState>) -> CmdResult<bool> {
    state.call().toggle_mute().await
}

pub async fn switch_call_input_device(state: &Arc<AppState>, name: String) -> CmdResult<()> {
    state.call().switch_input_device(&name).await
}

pub async fn switch_call_output_device(state: &Arc<AppState>, name: String) -> CmdResult<()> {
    state.call().switch_output_device(&name).await
}

/// List available Android communication audio devices.
pub fn list_android_audio_devices() -> CmdResult<Vec<CommAudioDevice>> {
    android::list_communication_devices().map_err(crate::error::AppError::Other)
}

/// Switch Android audio route by device ID.
/// Sets the OS-level route, then rebuilds the cpal streams so they
/// pick up the new routing.
pub async fn set_android_audio_device(state: &Arc<AppState>, device_id: i32) -> CmdResult<()> {
    android::set_communication_device_by_id(device_id).map_err(crate::error::AppError::Other)?;

    // Android disconnects existing AAudio streams when the communication
    // device changes (onAudioDeviceUpdate -> DISCONNECT). We must wait for
    // that to happen, then rebuild the cpal streams on the new device.
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    state.call().rebuild_streams().await;
    Ok(())
}
