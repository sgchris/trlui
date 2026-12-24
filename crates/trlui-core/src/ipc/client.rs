//! IPC client: one request, one response, 10 s response timeout.

use std::io::{self, BufReader, Write};
use std::time::Duration;

use interprocess::local_socket::{Stream, prelude::*};

use super::protocol::{IpcRequest, IpcResponse};
use super::server::{Line, read_capped_line};
use super::{IpcEndpoint, client_endpoint};
use crate::paths::TrluiPaths;

pub const RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum IpcClientError {
    /// Nothing is listening (missing or refused).
    #[error("Trlui is not running")]
    NotRunning,
    #[error("timed out waiting for a response")]
    Timeout,
    #[error("invalid response from Trlui")]
    BadResponse,
    #[error("ipc error: {0}")]
    Io(#[from] io::Error),
}

pub struct IpcClient;

fn exchange(endpoint: &IpcEndpoint, req: &IpcRequest) -> Result<IpcResponse, IpcClientError> {
    let stream = Stream::connect(endpoint.name()?).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => IpcClientError::NotRunning,
        _ => IpcClientError::Io(e),
    })?;
    let mut w = &stream;
    w.write_all(req.to_line().as_bytes())?;
    w.flush()?;
    let mut reader = BufReader::new(&stream);
    match read_capped_line(&mut reader)? {
        Line::Data(line) => IpcResponse::parse(&line).ok_or(IpcClientError::BadResponse),
        _ => Err(IpcClientError::BadResponse),
    }
}

impl IpcClient {
    pub async fn send_to(
        endpoint: &IpcEndpoint,
        req: &IpcRequest,
    ) -> Result<IpcResponse, IpcClientError> {
        let (endpoint, req) = (endpoint.clone(), req.clone());
        let work = smol::unblock(move || exchange(&endpoint, &req));
        smol::future::or(work, async {
            smol::Timer::after(RESPONSE_TIMEOUT).await;
            Err(IpcClientError::Timeout)
        })
        .await
    }

    /// Resolve the endpoint from `paths` (honoring `trlui.sockpath`) and send.
    pub async fn send(paths: &TrluiPaths, req: &IpcRequest) -> Result<IpcResponse, IpcClientError> {
        Self::send_to(&client_endpoint(paths), req).await
    }
}
