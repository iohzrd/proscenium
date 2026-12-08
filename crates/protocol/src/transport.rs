//! QUIC transport settings and the stream framing shared by the client and server
//! endpoints.

use iroh::endpoint::{ReadExactError, RecvStream, SendStream, WriteError};

/// Streams a peer may have open on one gossip connection (iroh-gossip
/// `Builder::max_peer_streams`, set on the client and the server). iroh-gossip opens one per
/// shared topic, so a client that follows many users registered on the discovery server
/// needs more than the default 100.
pub const GOSSIP_MAX_PEER_STREAMS: u32 = 1024;

/// Maximum size of one gossip frame (iroh-gossip `Builder::max_message_size`, set on the
/// client and the server). A serialized post (10,000 content bytes plus ten video
/// attachments whose tickets and posters' tickets are up to 2,048 bytes each, about
/// 56 KB) must fit.
pub const GOSSIP_MAX_MESSAGE_SIZE: usize = 64 * 1024;

/// Largest frame `write_frame` sends and `read_frame` accepts. A sync responder splits
/// its post frames at 512 KiB; one post of maximum size is about 56 KB.
pub const MAX_FRAME_SIZE: usize = 10_000_000;

/// Bytes requested from the stream per read call. A receive buffer grows by at most
/// this amount before the corresponding data has arrived.
const READ_CHUNK: usize = 64 * 1024;

/// An error of `write_frame` or `read_frame`.
#[derive(Debug)]
pub enum FrameError {
    /// The frame is longer than the limit.
    TooLarge {
        len: usize,
        max: usize,
    },
    Write(WriteError),
    Read(ReadExactError),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::TooLarge { len, max } => {
                write!(f, "frame of {len} bytes exceeds {max}")
            }
            FrameError::Write(e) => write!(f, "frame write failed: {e}"),
            FrameError::Read(e) => write!(f, "frame read failed: {e}"),
        }
    }
}

impl std::error::Error for FrameError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FrameError::TooLarge { .. } => None,
            FrameError::Write(e) => Some(e),
            FrameError::Read(e) => Some(e),
        }
    }
}

impl From<WriteError> for FrameError {
    fn from(e: WriteError) -> Self {
        FrameError::Write(e)
    }
}

impl From<ReadExactError> for FrameError {
    fn from(e: ReadExactError) -> Self {
        FrameError::Read(e)
    }
}

/// Write a length-prefixed frame: a 4-byte big-endian length, then `data`. An empty
/// `data` writes the zero-length frame that ends a sequence of frames.
///
/// Returns an error if `data` is longer than `MAX_FRAME_SIZE`.
pub async fn write_frame(send: &mut SendStream, data: &[u8]) -> Result<(), FrameError> {
    let too_large = FrameError::TooLarge {
        len: data.len(),
        max: MAX_FRAME_SIZE,
    };
    if data.len() > MAX_FRAME_SIZE {
        return Err(too_large);
    }
    let len = u32::try_from(data.len()).map_err(|_| too_large)?;
    send.write_all(&len.to_be_bytes()).await?;
    if !data.is_empty() {
        send.write_all(data).await?;
    }
    Ok(())
}

/// Read a length-prefixed frame of at most `max_len` bytes. Returns `None` for the
/// zero-length frame that ends a sequence of frames.
///
/// The buffer grows in steps of `READ_CHUNK` as data arrives, so a declared length
/// alone does not allocate memory.
pub async fn read_frame(
    recv: &mut RecvStream,
    max_len: usize,
) -> Result<Option<Vec<u8>>, FrameError> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 {
        return Ok(None);
    }
    if len > max_len {
        return Err(FrameError::TooLarge { len, max: max_len });
    }
    let mut buf = Vec::new();
    while buf.len() < len {
        let start = buf.len();
        let end = len.min(start + READ_CHUNK);
        buf.resize(end, 0);
        recv.read_exact(&mut buf[start..end]).await?;
    }
    Ok(Some(buf))
}
