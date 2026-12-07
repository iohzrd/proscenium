use crate::error::AppError;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use proscenium_types::MAX_FRAME_SIZE;
use std::time::Duration;

/// Time allowed to send or receive one frame.
pub const FRAME_TIMEOUT: Duration = Duration::from_secs(30);

/// `proscenium_types::write_frame` within `FRAME_TIMEOUT`.
pub async fn write_frame(send: &mut SendStream, data: &[u8]) -> Result<(), AppError> {
    tokio::time::timeout(FRAME_TIMEOUT, proscenium_types::write_frame(send, data))
        .await
        .map_err(|_| AppError::Other("frame write timed out".into()))?
        .map_err(AppError::from)
}

/// Read a frame of at most `MAX_FRAME_SIZE` bytes within `FRAME_TIMEOUT`. Returns `None`
/// for the zero-length frame that ends a sequence of frames.
pub async fn read_frame(recv: &mut RecvStream) -> Result<Option<Vec<u8>>, AppError> {
    read_frame_limited(recv, MAX_FRAME_SIZE).await
}

/// `proscenium_types::read_frame` of at most `max_len` bytes within `FRAME_TIMEOUT`.
pub async fn read_frame_limited(
    recv: &mut RecvStream,
    max_len: usize,
) -> Result<Option<Vec<u8>>, AppError> {
    tokio::time::timeout(FRAME_TIMEOUT, proscenium_types::read_frame(recv, max_len))
        .await
        .map_err(|_| AppError::Other("frame read timed out".into()))?
        .map_err(AppError::from)
}

/// Read `recv` until the remote finishes the stream, within `timeout`.
/// Returns an error if more than `limit` bytes arrive.
pub async fn read_to_end_timeout(
    recv: &mut RecvStream,
    limit: usize,
    timeout: Duration,
) -> Result<Vec<u8>, AppError> {
    let bytes = tokio::time::timeout(timeout, recv.read_to_end(limit))
        .await
        .map_err(|_| AppError::Other("stream read timed out".into()))??;
    Ok(bytes)
}

/// Write `data` to `send` and finish the stream, within `timeout`.
pub async fn write_all_timeout(
    send: &mut SendStream,
    data: &[u8],
    timeout: Duration,
) -> Result<(), AppError> {
    tokio::time::timeout(timeout, send.write_all(data))
        .await
        .map_err(|_| AppError::Other("stream write timed out".into()))??;
    send.finish()?;
    Ok(())
}

/// Wait until the remote closes `conn`, for at most `timeout`.
///
/// A handler calls this after its response so the connection is not dropped before the
/// remote has read the response.
pub async fn wait_closed(conn: &Connection, timeout: Duration) {
    let _ = tokio::time::timeout(timeout, conn.closed()).await;
}
