//! The HTTP/1 listener: hyper with a timer, so that a client that does not send the
//! header of its request in time is disconnected, and with a bound on open connections.

use axum::Router;
use axum::extract::{ConnectInfo, Request};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tower::Service;

/// Time a client has to send the whole header of a request once the server waits for
/// it. A kept-alive connection without a next request within this time is closed too.
pub const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(15);
/// Time the open connections get to finish their requests after the shutdown signal.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(30);
/// Wait after an accept error that is not about one connection, such as a lack of file
/// descriptors.
const ACCEPT_ERROR_DELAY: Duration = Duration::from_secs(1);

/// Serve `router` on `listener` until `shutdown` completes, with at most
/// `max_connections` connections open. Past it, no further connection is accepted until
/// one closes; the system queues them meanwhile. Each request carries the peer address of
/// its connection as `ConnectInfo<SocketAddr>`. After `shutdown`, no connection is
/// accepted and the open ones are closed once their current request is answered, waiting
/// for them at most `SHUTDOWN_GRACE`.
pub async fn serve(
    listener: TcpListener,
    router: Router,
    max_connections: usize,
    shutdown: impl Future<Output = ()>,
) {
    serve_with(
        listener,
        router,
        max_connections,
        HEADER_READ_TIMEOUT,
        shutdown,
    )
    .await;
}

/// `serve` with `header_read_timeout` in place of `HEADER_READ_TIMEOUT`.
async fn serve_with(
    listener: TcpListener,
    router: Router,
    max_connections: usize,
    header_read_timeout: Duration,
    shutdown: impl Future<Output = ()>,
) {
    let permits = Arc::new(Semaphore::new(max_connections));
    let graceful = GracefulShutdown::new();
    let mut builder = http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(header_read_timeout);
    let mut shutdown = std::pin::pin!(shutdown);

    loop {
        let permit = tokio::select! {
            permit = permits.clone().acquire_owned() => match permit {
                Ok(permit) => permit,
                // The semaphore is never closed.
                Err(_) => break,
            },
            () = &mut shutdown => break,
        };
        let (stream, peer) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(e) => {
                    if !is_connection_error(&e) {
                        tracing::error!("[http] accept failed: {e}");
                        tokio::time::sleep(ACCEPT_ERROR_DELAY).await;
                    }
                    continue;
                }
            },
            () = &mut shutdown => break,
        };

        let router = router.clone();
        let service = service_fn(move |mut request: Request<Incoming>| {
            request.extensions_mut().insert(ConnectInfo(peer));
            router.clone().call(request)
        });
        let connection = graceful.watch(builder.serve_connection(TokioIo::new(stream), service));
        tokio::spawn(async move {
            if let Err(e) = connection.await {
                tracing::debug!("[http] connection from {peer} ended: {e}");
            }
            drop(permit);
        });
    }

    drop(listener);
    if tokio::time::timeout(SHUTDOWN_GRACE, graceful.shutdown())
        .await
        .is_err()
    {
        tracing::warn!(
            "[http] connections still open {}s after the shutdown signal were dropped",
            SHUTDOWN_GRACE.as_secs()
        );
    }
}

/// Whether `e` concerns only the connection being accepted.
fn is_connection_error(e: &std::io::Error) -> bool {
    use std::io::ErrorKind;
    matches!(
        e.kind(),
        ErrorKind::ConnectionRefused | ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use std::net::SocketAddr;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    const TEST_HEADER_TIMEOUT: Duration = Duration::from_millis(300);
    const REQUEST: &[u8] = b"GET / HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n";

    async fn start(max_connections: usize) -> (SocketAddr, tokio::sync::oneshot::Sender<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = Router::new().route(
            "/",
            get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.ip().to_string() }),
        );
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(serve_with(
            listener,
            router,
            max_connections,
            TEST_HEADER_TIMEOUT,
            async move {
                let _ = stopped.await;
            },
        ));
        (addr, stop)
    }

    async fn read_response(stream: &mut TcpStream) -> String {
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }

    #[tokio::test]
    async fn requests_carry_the_peer_address_and_slow_headers_are_cut_off() {
        let (addr, stop) = start(4).await;

        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(REQUEST).await.unwrap();
        let response = read_response(&mut stream).await;
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(response.ends_with("127.0.0.1"), "{response}");

        // A header that does not end in time, and a connection that sends nothing: both
        // are closed.
        let mut slow = TcpStream::connect(addr).await.unwrap();
        slow.write_all(b"GET / HTTP/1.1\r\nHost: te").await.unwrap();
        let mut idle = TcpStream::connect(addr).await.unwrap();
        for stream in [&mut slow, &mut idle] {
            let mut rest = Vec::new();
            let read = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut rest));
            assert!(read.await.is_ok(), "the connection was still open");
        }

        stop.send(()).unwrap();
    }

    #[tokio::test]
    async fn connections_past_the_limit_wait_for_a_free_one() {
        let (addr, stop) = start(1).await;
        // The first connection holds the only slot without sending anything until the
        // header timeout closes it; the second waits for the slot meanwhile.
        let mut first = TcpStream::connect(addr).await.unwrap();
        let mut second = TcpStream::connect(addr).await.unwrap();
        second.write_all(REQUEST).await.unwrap();
        let mut byte = [0u8; 1];
        let early = tokio::time::timeout(TEST_HEADER_TIMEOUT / 2, second.read(&mut byte)).await;
        assert!(early.is_err(), "the second connection was served at once");

        let response = tokio::time::timeout(Duration::from_secs(5), read_response(&mut second))
            .await
            .expect("the second connection was not served");
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        let mut rest = Vec::new();
        first.read_to_end(&mut rest).await.unwrap();
        assert!(rest.is_empty());

        stop.send(()).unwrap();
    }
}
