use std::io::{Read, Write};
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::sync::atomic::{AtomicU32, Ordering};

use interprocess::local_socket::{Stream, prelude::*};
use trlui_core::TrluiPaths;
use trlui_core::ipc::protocol::{MAX_LINE_BYTES, UNSUPPORTED_MESSAGE};
use trlui_core::ipc::*;

#[cfg(windows)]
static COUNTER: AtomicU32 = AtomicU32::new(0);

/// Unique endpoint per test (named pipes are global on Windows).
fn endpoint(dir: &Path) -> IpcEndpoint {
    #[cfg(unix)]
    {
        IpcEndpoint::Path(dir.join("t.sock"))
    }
    #[cfg(windows)]
    {
        let _ = dir;
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        IpcEndpoint::Pipe(format!("trlui-test-{}-{n}", std::process::id()))
    }
}

fn spawn_handler(
    rx: smol::channel::Receiver<RequestEnvelope>,
) -> std::thread::JoinHandle<Vec<IpcRequest>> {
    std::thread::spawn(move || {
        let mut seen = Vec::new();
        while let Ok((req, reply)) = rx.recv_blocking() {
            let resp = match &req {
                IpcRequest::Focus => IpcResponse::ok(),
                IpcRequest::OpenPath { path } if path == "/bad" => IpcResponse::error("nope"),
                IpcRequest::OpenPath { .. } => IpcResponse::ok(),
            };
            seen.push(req);
            let _ = reply.send_blocking(resp);
        }
        seen
    })
}

fn raw_exchange(ep: &IpcEndpoint, bytes: &[u8]) -> String {
    let stream = Stream::connect(ep.name().unwrap()).unwrap();
    let mut w = &stream;
    // The server may reply and close before we finish writing a huge payload.
    let _ = w.write_all(bytes);
    let _ = w.flush();
    let mut out = String::new();
    let _ = (&stream).read_to_string(&mut out);
    out
}

#[test]
fn lock_contention() {
    let t = tempfile::tempdir().unwrap();
    let paths = TrluiPaths::from_base(t.path().join(".trlui"));
    let first = match InstanceLock::try_acquire(&paths).unwrap() {
        LockOutcome::Acquired(l) => l,
        _ => panic!("first acquire should succeed"),
    };
    assert!(matches!(
        InstanceLock::try_acquire(&paths).unwrap(),
        LockOutcome::AlreadyRunning
    ));
    drop(first);
    assert!(matches!(
        InstanceLock::try_acquire(&paths).unwrap(),
        LockOutcome::Acquired(_)
    ));
}

#[test]
fn focus_and_open_path_roundtrip() {
    let t = tempfile::tempdir().unwrap();
    let ep = endpoint(t.path());
    let (tx, rx) = smol::channel::unbounded();
    let handler = spawn_handler(rx);
    let server = IpcServer::start_at(ep.clone(), tx).unwrap();

    smol::block_on(async {
        let r = IpcClient::send_to(&ep, &IpcRequest::Focus).await.unwrap();
        assert!(r.ok);
        let r = IpcClient::send_to(&ep, &IpcRequest::OpenPath { path: "/x".into() })
            .await
            .unwrap();
        assert!(r.ok);
        let r = IpcClient::send_to(&ep, &IpcRequest::OpenPath { path: "/bad".into() })
            .await
            .unwrap();
        assert_eq!(r.error.as_deref(), Some("nope"));
    });
    drop(server);
    let seen = handler.join().unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0], IpcRequest::Focus);
}

#[test]
fn unknown_version_or_type_gets_error_and_server_survives() {
    let t = tempfile::tempdir().unwrap();
    let ep = endpoint(t.path());
    let (tx, rx) = smol::channel::unbounded();
    let handler = spawn_handler(rx);
    let _server = IpcServer::start_at(ep.clone(), tx).unwrap();

    for bad in [
        &b"{\"v\":2,\"type\":\"focus\"}\n"[..],
        b"{\"v\":1,\"type\":\"explode\"}\n",
    ] {
        let out = raw_exchange(&ep, bad);
        let resp = IpcResponse::parse(out.trim().as_bytes()).unwrap();
        assert!(!resp.ok);
        assert_eq!(resp.error.as_deref(), Some(UNSUPPORTED_MESSAGE));
    }
    // Still serving.
    let r = smol::block_on(IpcClient::send_to(&ep, &IpcRequest::Focus)).unwrap();
    assert!(r.ok);
    drop(_server);
    drop(handler);
}

#[test]
fn oversized_line_rejected() {
    let t = tempfile::tempdir().unwrap();
    let ep = endpoint(t.path());
    let (tx, rx) = smol::channel::unbounded();
    let _handler = spawn_handler(rx);
    let _server = IpcServer::start_at(ep.clone(), tx).unwrap();

    let mut big = vec![b'a'; MAX_LINE_BYTES + 10];
    big.push(b'\n');
    let out = raw_exchange(&ep, &big);
    if !out.is_empty() {
        let resp = IpcResponse::parse(out.trim().as_bytes()).unwrap();
        assert!(!resp.ok);
    }
    let r = smol::block_on(IpcClient::send_to(&ep, &IpcRequest::Focus)).unwrap();
    assert!(r.ok);
}

#[test]
fn client_reports_not_running() {
    let t = tempfile::tempdir().unwrap();
    let ep = endpoint(t.path());
    let err = smol::block_on(IpcClient::send_to(&ep, &IpcRequest::Focus)).unwrap_err();
    assert!(matches!(err, IpcClientError::NotRunning), "{err:?}");
}

#[test]
fn long_socket_path_falls_back_to_tmpdir() {
    let short = select_socket_path(Path::new("/h/.trlui/trlui.sock"), Path::new("/tmp"), 501);
    assert_eq!(short.path, PathBuf::from("/h/.trlui/trlui.sock"));
    assert!(!short.needs_pointer);

    let long_base = format!("/{}/.trlui/trlui.sock", "a".repeat(100));
    let at_limit = "x".repeat(UNIX_SOCKET_PATH_LIMIT);
    let long = select_socket_path(Path::new(&long_base), Path::new("/tmp"), 501);
    assert_eq!(long.path, PathBuf::from("/tmp").join("trlui-501.sock"));
    assert!(long.needs_pointer);
    // Exactly the limit already falls back (must be < 104 bytes).
    assert!(select_socket_path(Path::new(&at_limit), Path::new("/tmp"), 1).needs_pointer);
    assert!(!select_socket_path(Path::new(&at_limit[..103]), Path::new("/tmp"), 1).needs_pointer);
}

#[cfg(unix)]
#[test]
fn server_endpoint_writes_and_clears_pointer() {
    let t = tempfile::tempdir().unwrap();
    let deep = t.path().join("d".repeat(110)).join(".trlui");
    let paths = TrluiPaths::from_base(deep);
    let ep = server_endpoint(&paths).unwrap();
    let IpcEndpoint::Path(p) = &ep else { panic!() };
    assert!(p.starts_with(std::env::temp_dir()));
    assert_eq!(client_endpoint(&paths), ep);
    assert!(paths.socket_pointer_path().exists());

    let short_paths = TrluiPaths::from_base(t.path().join(".trlui"));
    std::fs::create_dir_all(short_paths.base()).unwrap();
    std::fs::write(short_paths.socket_pointer_path(), "/stale").unwrap();
    server_endpoint(&short_paths).unwrap();
    assert!(!short_paths.socket_pointer_path().exists());
}
