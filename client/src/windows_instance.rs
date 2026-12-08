//! One running app per user on Windows: the first launch creates a named pipe and serves
//! it; a later launch writes its command-line arguments to the pipe and exits. The
//! running app then comes to the front and opens the link among the arguments, which is
//! how a `proscenium://` link reaches it once Windows starts the app for the link (the
//! installer registers the scheme).
//!
//! The pipe's default security lets only the user who created it, administrators and
//! the system write to it, and it refuses remote clients.

use crate::links::{self, Incoming};
use std::io;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};
use tokio::sync::mpsc::UnboundedSender;

/// `CreateNamedPipe` with `FILE_FLAG_FIRST_PIPE_INSTANCE` fails with it when the pipe
/// exists.
const ERROR_ACCESS_DENIED: i32 = 5;
/// Every instance of the pipe is connected to a client.
const ERROR_PIPE_BUSY: i32 = 231;
/// The most a later launch writes: its arguments, as JSON.
const MAX_HANDOFF: u64 = 64 * 1024;
/// How long a later launch has to write its arguments.
const HANDOFF_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a later launch waits for a free instance of the pipe.
const OPEN_ATTEMPTS: u32 = 50;
const OPEN_RETRY: Duration = Duration::from_millis(50);

/// The outcome of `claim`.
pub enum Claim {
    /// This launch is the app; a thread serves the pipe while the process runs.
    Owner,
    /// Another launch is the app, and it was handed the arguments.
    HandedOff,
}

/// The pipe's name, one per user.
fn pipe_name() -> String {
    let user = std::env::var("USERNAME")
        .unwrap_or_default()
        .replace('\\', "_");
    format!(r"\\.\pipe\com.proscenium.app.SingleInstance.{user}")
}

/// Own the pipe and send what later launches hand over to `incoming`; or, when another
/// launch owns it, hand it `args` (the program first).
pub fn claim(args: &[String], incoming: UnboundedSender<Incoming>) -> io::Result<Claim> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let name = pipe_name();
    let first = {
        let _entered = runtime.enter();
        ServerOptions::new().first_pipe_instance(true).create(&name)
    };
    match first {
        Ok(server) => {
            std::thread::Builder::new()
                .name("single-instance".into())
                .spawn(move || runtime.block_on(serve(server, name, incoming)))?;
            Ok(Claim::Owner)
        }
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED) => {
            runtime.block_on(hand_off(&name, args))?;
            Ok(Claim::HandedOff)
        }
        Err(e) => Err(e),
    }
}

/// Accept later launches for as long as the process runs. The next instance of the pipe
/// is created before the connected one is handed on, so the pipe never stops existing
/// and no other process can create it.
async fn serve(mut server: NamedPipeServer, name: String, incoming: UnboundedSender<Incoming>) {
    loop {
        let connected = server.connect().await;
        let next = match ServerOptions::new().create(&name) {
            Ok(next) => next,
            Err(e) => {
                log::warn!("single instance: creating the pipe failed, no longer serving: {e}");
                return;
            }
        };
        let current = std::mem::replace(&mut server, next);
        if let Err(e) = connected {
            log::debug!("single instance: a connection failed: {e}");
            continue;
        }
        let incoming = incoming.clone();
        tokio::spawn(async move {
            match tokio::time::timeout(HANDOFF_TIMEOUT, receive(current)).await {
                Ok(Ok(args)) => {
                    let _ = incoming.send(Incoming::Relaunch(links::from_args(&args)));
                }
                Ok(Err(e)) => log::warn!("single instance: reading a launch failed: {e}"),
                Err(_) => log::warn!("single instance: a launch sent nothing"),
            }
        });
    }
}

/// The arguments a later launch wrote to `pipe`.
async fn receive(pipe: NamedPipeServer) -> io::Result<Vec<String>> {
    let mut bytes = Vec::new();
    pipe.take(MAX_HANDOFF).read_to_end(&mut bytes).await?;
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

/// Write `args` to the running app. It may take the foreground: Windows lets a process
/// do so only when the one in the foreground, this launch, allows it.
async fn hand_off(name: &str, args: &[String]) -> io::Result<()> {
    let mut attempts = 0;
    let mut client = loop {
        match ClientOptions::new().open(name) {
            Ok(client) => break client,
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempts < OPEN_ATTEMPTS => {
                attempts += 1;
                tokio::time::sleep(OPEN_RETRY).await;
            }
            Err(e) => return Err(e),
        }
    };
    // SAFETY: AllowSetForegroundWindow takes a process ID and has no other effect than
    // the permission.
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(
            windows_sys::Win32::UI::WindowsAndMessaging::ASFW_ANY,
        );
    }
    client
        .write_all(&serde_json::to_vec(args).map_err(io::Error::other)?)
        .await?;
    client.shutdown().await
}
