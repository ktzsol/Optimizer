//! The listener: one thread with a small tokio runtime, serving HTTP/1.1 with hyper. Every request is handed to
//! [`McpController::handle`] on the blocking pool, so a slow tool never stalls the accept loop.

use std::convert::Infallible;
use std::io;
use std::net::TcpListener as StdListener;
use std::sync::mpsc;
use std::sync::{Arc, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::sync::Notify;

use crate::controller::McpController;
use crate::{HttpRequest, HttpResponse, MAX_BODY};

/// A running listener. Dropping it without [`ServerHandle::stop`] leaves the thread running.
pub(crate) struct ServerHandle {
    pub(crate) port: u16,
    shutdown: Arc<Notify>,
    thread: Option<JoinHandle<()>>,
}

impl ServerHandle {
    /// Closes the listener and every connection, and waits until the thread has ended (the port is free again).
    pub(crate) fn stop(mut self) {
        self.shutdown.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Binds 127.0.0.1:`port` and listens. On Windows the socket gets SO_EXCLUSIVEADDRUSE before the bind, so that no
/// other socket can share the port and receive the agents' connections and tokens. Microsoft documents that without it
/// a SO_REUSEADDR socket of the same account may bind the same port; Windows 11 build 26300 refused that in a test even
/// without the option, so here it is defence in depth. If the option can't be set there is no fallback to a plain bind.
#[cfg(windows)]
fn bind_loopback(port: u16) -> io::Result<StdListener> {
    use std::net::SocketAddr;
    use std::os::windows::io::AsRawSocket;

    use socket2::{Domain, Protocol, Socket, Type};
    use windows::Win32::Networking::WinSock::{SO_EXCLUSIVEADDRUSE, SOCKET, SOL_SOCKET, setsockopt};

    let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
    let on = 1i32.to_ne_bytes();
    // SAFETY: the handle is a live socket owned by `socket` for the whole call, and `on` is a live 4-byte option value.
    let rc = unsafe { setsockopt(SOCKET(socket.as_raw_socket() as usize), SOL_SOCKET, SO_EXCLUSIVEADDRUSE, Some(&on)) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    socket.bind(&SocketAddr::from(([127, 0, 0, 1], port)).into())?;
    socket.listen(128)?;
    Ok(socket.into())
}

#[cfg(not(windows))]
fn bind_loopback(port: u16) -> io::Result<StdListener> {
    StdListener::bind(("127.0.0.1", port))
}

/// Binds 127.0.0.1:`port` (0 = any free port, for tests) and serves until stopped. The bind happens here, so a port
/// that is taken is reported to the caller; nothing else is ever tried.
pub(crate) fn start(controller: Weak<McpController>, port: u16) -> io::Result<ServerHandle> {
    let listener = bind_loopback(port)?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let shutdown = Arc::new(Notify::new());
    let signal = Arc::clone(&shutdown);
    let (ready_tx, ready_rx) = mpsc::channel::<io::Result<()>>();
    let thread = std::thread::Builder::new().name("mcp-server".into()).spawn(move || run(listener, controller, &signal, &ready_tx))?;
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(ServerHandle { port, shutdown, thread: Some(thread) }),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => {
            let _ = thread.join();
            Err(io::Error::other("the server thread ended before it started"))
        }
    }
}

fn run(listener: StdListener, controller: Weak<McpController>, shutdown: &Notify, ready: &mpsc::Sender<io::Result<()>>) {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build() {
        Ok(runtime) => runtime,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    runtime.block_on(async {
        // Converting needs the runtime's reactor, so it happens in here.
        let listener = match TcpListener::from_std(listener) {
            Ok(listener) => listener,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        let _ = ready.send(Ok(()));
        tokio::spawn(accept_loop(listener, controller));
        shutdown.notified().await;
    });
    // Drops the accept loop (and with it the listener) and every open connection; running tool calls are not waited for.
    runtime.shutdown_background();
}

async fn accept_loop(listener: TcpListener, controller: Weak<McpController>) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let controller = controller.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |req| serve(req, controller.clone()));
                    // A connection that ends badly is only that client's problem.
                    let _ = http1::Builder::new().serve_connection(TokioIo::new(stream), service).await;
                });
            }
            // Usually "too many open files"-style trouble that passes; don't spin.
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

async fn serve(req: Request<Incoming>, controller: Weak<McpController>) -> Result<Response<Full<Bytes>>, Infallible> {
    let (parts, body) = req.into_parts();
    let headers = parts.headers.iter().map(|(k, v)| (k.as_str().to_owned(), String::from_utf8_lossy(v.as_bytes()).into_owned())).collect();
    let mut request = HttpRequest { method: parts.method.as_str().to_owned(), path: parts.uri.path().to_owned(), headers, body: Vec::new() };
    let Some(controller) = controller.upgrade() else {
        return Ok(into_hyper(plain(503)));
    };
    // The head checks (path, method, Host, Origin, token) answer 401/403 before any body is read, so a caller without
    // the token can't make us wait for or buffer one. The refused request's body is dropped unread.
    if let Err(rejection) = controller.check_head(&request) {
        return Ok(into_hyper(rejection));
    }
    // A body over the limit is not read further; the gate gets an over-limit body so that it answers 413. That
    // placeholder is only ever seen by callers that passed the head checks.
    request.body = match Limited::new(body, MAX_BODY).collect().await {
        Ok(collected) => collected.to_bytes().to_vec(),
        Err(_) => vec![0; MAX_BODY + 1],
    };
    // `handle` runs the whole gate again: one code path, and the token may have changed while the body was read.
    let response = tokio::task::spawn_blocking(move || controller.handle(request)).await.unwrap_or_else(|_| plain(500));
    Ok(into_hyper(response))
}

fn plain(status: u16) -> HttpResponse {
    HttpResponse { status, headers: Vec::new(), body: Vec::new() }
}

fn into_hyper(res: HttpResponse) -> Response<Full<Bytes>> {
    let mut builder = Response::builder().status(res.status);
    for (name, value) in &res.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    builder.body(Full::new(Bytes::from(res.body))).unwrap_or_else(|_| {
        let mut fallback = Response::new(Full::new(Bytes::new()));
        *fallback.status_mut() = hyper::StatusCode::INTERNAL_SERVER_ERROR;
        fallback
    })
}

#[cfg(all(test, windows))]
mod tests {
    use std::os::windows::io::AsRawSocket;

    use windows::core::PSTR;
    use windows::Win32::Networking::WinSock::{SO_EXCLUSIVEADDRUSE, SOCKET, SOL_SOCKET, getsockopt};

    use super::bind_loopback;

    #[test]
    fn the_listener_is_bound_with_exclusive_address_use() {
        let listener = bind_loopback(0).expect("bind");
        let mut buf = [0u8; 4];
        let mut len = buf.len() as i32;
        // SAFETY: the handle is a live socket owned by `listener` for the whole call, and `buf` is a live 4-byte
        // buffer whose size is passed in `len`.
        let rc = unsafe {
            getsockopt(SOCKET(listener.as_raw_socket() as usize), SOL_SOCKET, SO_EXCLUSIVEADDRUSE, PSTR(buf.as_mut_ptr()), &mut len)
        };
        assert_eq!(rc, 0, "getsockopt failed");
        assert_eq!(len, 4);
        assert_ne!(i32::from_ne_bytes(buf), 0, "SO_EXCLUSIVEADDRUSE is not set on the listener");
    }
}
