//! IPC listener. `interprocess` is used in blocking mode on dedicated threads;
//! requests are forwarded to the app over a `smol` channel.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use interprocess::local_socket::{ListenerOptions, Stream, prelude::*};

use super::protocol::{IpcRequest, IpcResponse, MAX_LINE_BYTES, parse_request};
use super::{IpcEndpoint, server_endpoint};
use crate::paths::TrluiPaths;

/// A request plus the one-shot channel (`bounded(1)`) used to reply.
pub type RequestEnvelope = (IpcRequest, smol::channel::Sender<IpcResponse>);

const HANDLER_TIMEOUT: Duration = Duration::from_secs(15);

pub struct IpcServer {
    endpoint: IpcEndpoint,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pointer_to_remove: Option<std::path::PathBuf>,
}

pub(crate) enum Line {
    Empty,
    TooLarge,
    Data(Vec<u8>),
}

/// Read one `\n`-terminated line, refusing more than `MAX_LINE_BYTES`.
pub(crate) fn read_capped_line<R: BufRead>(r: &mut R) -> io::Result<Line> {
    let mut buf = Vec::new();
    let n = r.take(MAX_LINE_BYTES as u64 + 1).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(Line::Empty);
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
        if buf.last() == Some(&b'\r') {
            buf.pop();
        }
        return Ok(Line::Data(buf));
    }
    if buf.len() > MAX_LINE_BYTES {
        return Ok(Line::TooLarge);
    }
    // EOF without newline: accept what we have.
    Ok(Line::Data(buf))
}

fn handle_connection(stream: Stream, handler: smol::channel::Sender<RequestEnvelope>) {
    let mut reader = BufReader::new(&stream);
    let response = match read_capped_line(&mut reader) {
        Ok(Line::Empty) | Err(_) => return,
        Ok(Line::TooLarge) => IpcResponse::error("Request too large"),
        Ok(Line::Data(line)) => match parse_request(&line) {
            Err(resp) => resp,
            Ok(req) => {
                let (tx, rx) = smol::channel::bounded(1);
                if handler.send_blocking((req, tx)).is_err() {
                    IpcResponse::error("Trlui is shutting down")
                } else {
                    smol::block_on(smol::future::or(
                        async { rx.recv().await.ok() },
                        async {
                            smol::Timer::after(HANDLER_TIMEOUT).await;
                            None
                        },
                    ))
                    .unwrap_or_else(|| IpcResponse::error("Timed out waiting for Trlui"))
                }
            }
        },
    };
    let mut writer = &stream;
    let _ = writer.write_all(response.to_line().as_bytes());
    let _ = writer.flush();
}

impl IpcServer {
    /// Resolve the endpoint (see Spec §3.2) and start listening.
    /// The caller must already hold the `InstanceLock`.
    pub fn start(
        paths: &TrluiPaths,
        handler: smol::channel::Sender<RequestEnvelope>,
    ) -> io::Result<Self> {
        let endpoint = server_endpoint(paths)?;
        let mut server = Self::start_at(endpoint, handler)?;
        if paths.socket_pointer_path().exists() {
            server.pointer_to_remove = Some(paths.socket_pointer_path());
        }
        Ok(server)
    }

    pub fn start_at(
        endpoint: IpcEndpoint,
        handler: smol::channel::Sender<RequestEnvelope>,
    ) -> io::Result<Self> {
        if let IpcEndpoint::Path(p) = &endpoint {
            // Stale by definition: we hold the instance lock.
            let _ = std::fs::remove_file(p);
        }
        let listener = ListenerOptions::new().name(endpoint.name()?).create_sync()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_t = stop.clone();
        let thread = std::thread::Builder::new()
            .name("trlui-ipc".into())
            .spawn(move || {
                for conn in listener.incoming() {
                    if stop_t.load(Ordering::SeqCst) {
                        break;
                    }
                    match conn {
                        Ok(stream) => {
                            let h = handler.clone();
                            let _ = std::thread::Builder::new()
                                .name("trlui-ipc-conn".into())
                                .spawn(move || handle_connection(stream, h));
                        }
                        Err(e) => tracing::warn!("ipc accept failed: {e}"),
                    }
                }
            })?;
        Ok(Self {
            endpoint,
            stop,
            thread: Some(thread),
            pointer_to_remove: None,
        })
    }

    pub fn endpoint(&self) -> &IpcEndpoint {
        &self.endpoint
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the blocking accept so the thread can exit.
        if let Ok(name) = self.endpoint.name() {
            let _ = Stream::connect(name);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if let IpcEndpoint::Path(p) = &self.endpoint {
            let _ = std::fs::remove_file(p);
        }
        if let Some(p) = &self.pointer_to_remove {
            let _ = std::fs::remove_file(p);
        }
    }
}
