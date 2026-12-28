//! Authenticated, bounded local IPC. MCP itself uses stdio; this private link
//! attaches the stdio process to the existing GUI without opening another window.
use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
pub const MAX_MESSAGE: usize = 1024 * 1024;
#[derive(Serialize, Deserialize)]
struct Endpoint {
    port: u16,
    token: String,
    pid: u32,
}
pub struct Pending {
    pub method: String,
    pub params: Value,
    pub deadline: Instant,
    pub reply: mpsc::Sender<Result<Value, String>>,
}
pub struct Service {
    pub receiver: mpsc::Receiver<Pending>,
    stop: Arc<AtomicBool>,
    path: PathBuf,
    token: String,
}
fn endpoint_path() -> PathBuf {
    crate::setup::app_dir().join("mcp-connection.json")
}
pub fn read_line(reader: &mut impl BufRead) -> Result<Option<String>, String> {
    let mut bytes = Vec::new();
    let n = reader
        .take((MAX_MESSAGE + 1) as u64)
        .read_until(b'\n', &mut bytes)
        .map_err(|e| e.to_string())?;
    if n == 0 {
        return Ok(None);
    }
    if n > MAX_MESSAGE || !bytes.ends_with(b"\n") {
        return Err("MCP message exceeds 1 MiB or is not newline terminated".into());
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "Message must be UTF-8".into())
}
fn send(stream: &mut TcpStream, v: &Value) -> Result<(), String> {
    // One buffered frame avoids delayed-ACK/Nagle stalls from a JSON serializer
    // issuing hundreds of tiny socket writes, especially for base designs.
    let mut bytes = serde_json::to_vec(v).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    stream.write_all(&bytes).map_err(|e| e.to_string())
}
fn call_endpoint(ep: &Endpoint, method: &str, params: Value) -> Result<Value, String> {
    let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, ep.port);
    let mut stream =
        TcpStream::connect_timeout(&address.into(), Duration::from_secs(2)).map_err(|_| {
            "Atlas is not available. Start Atlas and enable Settings → AI control (MCP)."
                .to_string()
        })?;
    stream
        .set_read_timeout(Some(Duration::from_secs(35)))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(3)))
        .map_err(|e| e.to_string())?;
    send(
        &mut stream,
        &json!({"token":ep.token,"method":method,"params":params}),
    )?;
    let line = read_line(&mut BufReader::new(stream))?.ok_or("Atlas disconnected")?;
    let value: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
    if let Some(error) = value.get("error").and_then(Value::as_str) {
        Err(error.into())
    } else {
        Ok(value["result"].clone())
    }
}
pub fn call(method: &str, params: Value) -> Result<Value, String> {
    let bytes = std::fs::read(endpoint_path()).map_err(|_| {
        "Start Atlas and enable Settings → AI control (MCP) before connecting.".to_string()
    })?;
    let ep: Endpoint = serde_json::from_slice(&bytes)
        .map_err(|_| "Invalid Atlas connection metadata".to_string())?;
    if ep.token.len() != 64 || ep.port == 0 {
        return Err("Invalid Atlas connection metadata".into());
    }
    call_endpoint(&ep, method, params)
}
impl Service {
    pub fn start(ctx: egui::Context) -> Result<Self, String> {
        Self::start_at(ctx, endpoint_path())
    }
    fn start_at(ctx: egui::Context, path: PathBuf) -> Result<Self, String> {
        std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
        if let Ok(bytes) = std::fs::read(&path) {
            if let Ok(ep) = serde_json::from_slice::<Endpoint>(&bytes)
                && call_endpoint(&ep, "ping", json!({})).is_ok()
            {
                return Err("Another Atlas window already provides MCP. Connect to that window or disable its AI control first.".into());
            }
            if std::fs::read(&path).ok().as_deref() == Some(bytes.as_slice()) {
                std::fs::remove_file(&path).map_err(|e| e.to_string())?;
            }
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let token = crate::common::random_hex(32)?;
        let ep = Endpoint {
            port: listener.local_addr().map_err(|e| e.to_string())?.port(),
            token: token.clone(),
            pid: std::process::id(),
        };
        crate::persistence::create_new(&path, &serde_json::to_vec(&ep).unwrap())
            .map_err(|e| e.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let secret = token.clone();
        let (tx, receiver) = mpsc::sync_channel::<Pending>(16);
        std::thread::spawn(move || {
            while !cancel.load(Ordering::Acquire) {
                let (mut stream, peer) = match listener.accept() {
                    Ok(v) => v,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                        continue;
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::Interrupted | std::io::ErrorKind::ConnectionAborted
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => break,
                };
                if !peer.ip().is_loopback() {
                    continue;
                }
                // Accepted sockets inherit nonblocking state on some platforms.
                // Explicitly restore blocking I/O before bounded frame reads.
                if stream.set_nonblocking(false).is_err() {
                    continue;
                }
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
                let result = (|| -> Result<Value, String> {
                    let request = read_line(&mut BufReader::new(
                        stream.try_clone().map_err(|e| e.to_string())?,
                    ))?
                    .ok_or("Empty request")?;
                    let request: Value = serde_json::from_str(&request)
                        .map_err(|_| "Invalid request".to_string())?;
                    let supplied = request["token"].as_str().unwrap_or("");
                    if !constant_time_eq(supplied.as_bytes(), secret.as_bytes()) {
                        return Err("Not authorized".into());
                    }
                    let method = request["method"].as_str().ok_or("Missing operation")?;
                    if method == "ping" {
                        return Ok(json!({"pid":std::process::id()}));
                    }
                    let (reply, answer) = mpsc::channel();
                    let deadline = Instant::now() + Duration::from_secs(30);
                    tx.try_send(Pending {
                        method: method.into(),
                        params: request["params"].clone(),
                        deadline,
                        reply,
                    })
                    .map_err(|_| "Atlas request queue is full".to_string())?;
                    ctx.request_repaint();
                    loop {
                        if cancel.load(Ordering::Acquire) {
                            return Err("AI control stopped".into());
                        }
                        if Instant::now() >= deadline {
                            return Err("Atlas did not respond before the deadline; inspect status before retrying an edit".into());
                        }
                        match answer.recv_timeout(Duration::from_millis(50)) {
                            Ok(v) => return v,
                            Err(mpsc::RecvTimeoutError::Disconnected) => {
                                return Err("Atlas disconnected".into());
                            }
                            Err(_) => {}
                        }
                    }
                })();
                let response = match result {
                    Ok(v) => json!({"result":v}),
                    Err(e) => json!({"error":e}),
                };
                let _ = send(&mut stream, &response);
            }
        });
        Ok(Self {
            receiver,
            stop,
            path,
            token,
        })
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Ok(bytes) = std::fs::read(&self.path)
            && serde_json::from_slice::<Endpoint>(&bytes).is_ok_and(|e| e.token == self.token)
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |v, (a, b)| v | (a ^ b)) == 0
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn framing_and_authentication() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
        assert_eq!(read_line(&mut &b"{}\n"[..]).unwrap(), Some("{}\n".into()));
        assert!(read_line(&mut &b"{}"[..]).is_err());
        assert!(read_line(&mut &vec![b'x'; MAX_MESSAGE + 1][..]).is_err());
    }
}

#[cfg(test)]
mod endpoint_tests {
    use super::*;
    #[test]
    fn endpoint_is_private_authenticated_and_cannot_be_replaced_while_live() {
        let root = crate::common::unique_test_dir("ipc");
        let _ = std::fs::remove_dir_all(&root);
        let path = root.join("endpoint.json");
        let service = Service::start_at(egui::Context::default(), path.clone()).unwrap();
        let mut ep: Endpoint = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            call_endpoint(&ep, "ping", json!({})).unwrap()["pid"],
            std::process::id()
        );
        let mut delayed = TcpStream::connect((Ipv4Addr::LOCALHOST, ep.port)).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        send(
            &mut delayed,
            &json!({"token":ep.token,"method":"ping","params":{}}),
        )
        .unwrap();
        assert!(
            read_line(&mut BufReader::new(delayed))
                .unwrap()
                .unwrap()
                .contains("pid")
        );
        ep.token = "x".repeat(64);
        assert!(
            call_endpoint(&ep, "ping", json!({}))
                .unwrap_err()
                .contains("Not authorized")
        );
        assert!(Service::start_at(egui::Context::default(), path.clone()).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        drop(service);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod frame_tests {
    use super::*;
    #[test]
    fn large_requests_and_responses_are_transferred_as_complete_frames() {
        let root = crate::common::unique_test_dir("ipc-large");
        let _ = std::fs::remove_dir_all(&root);
        let path = root.join("endpoint.json");
        let service = Service::start_at(egui::Context::default(), path.clone()).unwrap();
        let ep: Endpoint = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let bytes = "x".repeat(128000);
        let client =
            std::thread::spawn(move || call_endpoint(&ep, "test-large", json!({"text":bytes})));
        let started = Instant::now();
        let request = service
            .receiver
            .recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|error| {
                panic!(
                    "large MCP request was not received after {:?}: {error}",
                    started.elapsed()
                )
            });
        assert_eq!(request.params["text"].as_str().unwrap().len(), 128000);
        request
            .reply
            .send(Ok(json!({"text":"y".repeat(128000)})))
            .unwrap();
        assert_eq!(
            client.join().unwrap().unwrap()["text"]
                .as_str()
                .unwrap()
                .len(),
            128000
        );
        drop(service);
        let _ = std::fs::remove_dir_all(root);
    }
}
