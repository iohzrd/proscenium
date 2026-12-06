//! One running app per user on Linux, as the Tauri app's `tauri-plugin-single-instance`:
//! the first launch owns a well-known name on the session bus and serves an object
//! there; a later launch hands its command-line arguments to that object and exits. The
//! running app then comes to the front and opens the link among the arguments, which is
//! how a `proscenium://` link reaches it once the desktop starts the app for the link.

use crate::links::{self, Incoming};
use tokio::sync::mpsc::UnboundedSender;
use zbus::{Connection, connection, interface};

const NAME: &str = "com.proscenium.gpui.SingleInstance";
const PATH: &str = "/com/proscenium/gpui/SingleInstance";
const INTERFACE: &str = "com.proscenium.gpui.SingleInstance";

/// The outcome of `claim`.
pub enum Claim {
    /// This launch is the app. The connection owns the name until it is dropped.
    Owner(Connection),
    /// Another launch is the app, and it was handed the arguments.
    HandedOff,
}

struct Instance {
    incoming: UnboundedSender<Incoming>,
}

#[interface(name = "com.proscenium.gpui.SingleInstance")]
impl Instance {
    /// The command-line arguments of a later launch, the program first.
    fn relaunch(&self, args: Vec<String>) {
        let _ = self
            .incoming
            .send(Incoming::Relaunch(links::from_args(&args)));
    }
}

/// Own the app's name on the bus at `address` (the session bus when `None`), and send
/// what later launches hand over to `incoming`; or, when another launch owns it, hand it
/// `args`.
pub async fn claim(
    address: Option<&str>,
    args: Vec<String>,
    incoming: UnboundedSender<Incoming>,
) -> zbus::Result<Claim> {
    // zbus requests names with replacement allowed unless told otherwise.
    let owner = bus(address)?
        .name(NAME)
        .allow_name_replacements(false)
        .replace_existing_names(false)
        .serve_at(PATH, Instance { incoming })
        .build()
        .await;
    match owner {
        Ok(connection) => Ok(Claim::Owner(connection)),
        Err(zbus::Error::NameTaken) => {
            let connection = bus(address)?.build().await?;
            connection
                .call_method(Some(NAME), PATH, Some(INTERFACE), "Relaunch", &(args,))
                .await?;
            Ok(Claim::HandedOff)
        }
        Err(e) => Err(e),
    }
}

fn bus(address: Option<&str>) -> zbus::Result<connection::Builder<'static>> {
    Ok(match address {
        Some(address) => connection::Builder::address(address),
        None => connection::Builder::session(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};

    /// A private message bus, so the tests never touch the user's session bus.
    struct Bus {
        daemon: Child,
        address: String,
        _dir: tempfile::TempDir,
    }

    impl Bus {
        fn start() -> Self {
            let dir = tempfile::tempdir().expect("temporary directory");
            let listen = format!("unix:dir={}", dir.path().display());
            let mut daemon = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address", "--address"])
                .arg(listen)
                .stdout(Stdio::piped())
                .spawn()
                .expect("dbus-daemon runs");
            let mut address = String::new();
            BufReader::new(daemon.stdout.take().expect("stdout"))
                .read_line(&mut address)
                .expect("dbus-daemon prints its address");
            Self {
                daemon,
                address: address.trim().to_string(),
                _dir: dir,
            }
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
        }
    }

    fn args(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn a_later_launch_hands_its_link_to_the_first() {
        let bus = Bus::start();
        let address = Some(bus.address.as_str());
        let (sender, mut incoming) = links::channel();
        let first = futures_lite::future::block_on(claim(address, args(&["app"]), sender))
            .expect("first launch");
        assert!(matches!(first, Claim::Owner(_)));

        let link = format!("proscenium://profile/{}", "a".repeat(64));
        let (other, _) = links::channel();
        let second =
            futures_lite::future::block_on(claim(address, args(&["app", &link]), other.clone()))
                .expect("second launch");
        assert!(matches!(second, Claim::HandedOff));
        assert_eq!(
            incoming.blocking_recv(),
            Some(Incoming::Relaunch(Some(link)))
        );

        // A launch without a link only brings the app to the front.
        let third = futures_lite::future::block_on(claim(address, args(&["app"]), other))
            .expect("third launch");
        assert!(matches!(third, Claim::HandedOff));
        assert_eq!(incoming.blocking_recv(), Some(Incoming::Relaunch(None)));

        // Once the first launch is gone, the next one is the app.
        let Claim::Owner(connection) = first else {
            unreachable!()
        };
        futures_lite::future::block_on(connection.release_name(NAME)).expect("release");
        drop(connection);
        let (sender, _) = links::channel();
        let fourth = futures_lite::future::block_on(claim(address, args(&["app"]), sender))
            .expect("fourth launch");
        assert!(matches!(fourth, Claim::Owner(_)));
    }
}
