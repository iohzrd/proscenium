use crate::error::CmdResult;
use crate::state::AppState;
use crate::types::StageState;
use protocol::Pubkey;
use std::sync::Arc;

pub async fn create_stage(state: &Arc<AppState>, title: String) -> CmdResult<String> {
    let ticket = state.stage().actor_handle().create_stage(title).await?;
    Ok(ticket.to_string())
}

pub async fn join_stage(state: &Arc<AppState>, ticket: String) -> CmdResult<()> {
    let ticket = ticket
        .trim()
        .parse()
        .map_err(|e: String| crate::error::AppError::Other(e))?;
    state.stage().actor_handle().join_stage(ticket).await
}

pub async fn leave_stage(state: &Arc<AppState>) -> CmdResult<()> {
    state.stage().actor_handle().leave_stage().await
}

pub async fn end_stage(state: &Arc<AppState>) -> CmdResult<()> {
    state.stage().actor_handle().end_stage().await
}

pub async fn get_stage_state(state: &Arc<AppState>) -> CmdResult<Option<StageState>> {
    Ok(state.stage().actor_handle().get_state().await)
}

pub async fn stage_promote_speaker(state: &Arc<AppState>, pubkey: Pubkey) -> CmdResult<()> {
    state.stage().actor_handle().promote_speaker(pubkey).await
}

pub async fn stage_demote_speaker(state: &Arc<AppState>, pubkey: Pubkey) -> CmdResult<()> {
    state.stage().actor_handle().demote_speaker(pubkey).await
}

/// Remove a participant from the stage (host or co-host).
pub async fn stage_kick(state: &Arc<AppState>, pubkey: Pubkey) -> CmdResult<()> {
    state.stage().actor_handle().kick(pubkey).await
}

/// Remove a participant and reject it for the rest of the stage (host).
pub async fn stage_ban(state: &Arc<AppState>, pubkey: Pubkey) -> CmdResult<()> {
    state.stage().actor_handle().ban(pubkey).await
}

/// Make the host discard a speaker's audio until the speaker is demoted (host or co-host).
pub async fn stage_mute_speaker(state: &Arc<AppState>, pubkey: Pubkey) -> CmdResult<()> {
    state.stage().actor_handle().mute_speaker(pubkey).await
}

pub async fn stage_toggle_mute(state: &Arc<AppState>) -> CmdResult<bool> {
    state.stage().actor_handle().toggle_self_mute().await
}

pub async fn stage_raise_hand(state: &Arc<AppState>) -> CmdResult<()> {
    state.stage().actor_handle().raise_hand().await
}

pub async fn stage_lower_hand(state: &Arc<AppState>) -> CmdResult<()> {
    state.stage().actor_handle().lower_hand().await
}

pub async fn stage_send_reaction(state: &Arc<AppState>, emoji: String) -> CmdResult<()> {
    state.stage().actor_handle().send_reaction(emoji).await
}

pub async fn stage_send_chat(state: &Arc<AppState>, text: String) -> CmdResult<()> {
    state.stage().actor_handle().send_chat(text).await
}

pub async fn stage_volunteer_relay(state: &Arc<AppState>, capacity: u32) -> CmdResult<()> {
    state
        .stage()
        .actor_handle()
        .volunteer_as_relay(capacity)
        .await
}
