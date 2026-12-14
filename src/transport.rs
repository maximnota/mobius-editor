//! Carries a game's server and client messages over the network, as WebSocket messages.
//!
//! WebSockets because they go wherever web pages go: through Railway's (and most hosts') HTTP
//! proxies, which only pass HTTP and WebSocket traffic (and no UDP at all), and later from a game
//! running in a browser. A server listens with plain `ws://` (the host's proxy adds TLS in front);
//! clients join `ws://host:port` or `wss://host` (TLS, with the usual web certificates).
//!
//! Each connection runs on its own thread, handing whole messages to and from the game through
//! channels, so the game never waits on the network. A plain HTTP request to the server (a host's
//! health check, a browser, the hub's API: see `hub`) goes to the listener's `Handler`, or gets a
//! short page back. `http` makes such requests from the other end.
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

/// Biggest message taken (a joining client's catch-up can be a few megabytes).
const MAX_MESSAGE: usize = 256 << 20;
/// Biggest HTTP request body taken (a published game).
pub const MAX_BODY: usize = 1 << 30;

/// An HTTP request that isn't a WebSocket.
#[derive(Debug, Default)]
pub struct Request {
    pub method: String,
    /// Without the query.
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub peer: String,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// A query parameter (`?name=value`), percent-decoded.
    pub fn param(&self, name: &str) -> Option<String> {
        self.query.split('&').find_map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            (k == name).then(|| percent_decode(v))
        })
    }
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn percent_encode(s: &str) -> String {
    s.bytes().map(|c| match c {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (c as char).to_string(),
        _ => format!("%{c:02X}"),
    }).collect()
}

/// The answer to a `Request`.
#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

impl Response {
    pub fn text(status: u16, body: impl Into<String>) -> Response {
        Response { status, content_type: "text/plain; charset=utf-8".into(), body: body.into().into_bytes() }
    }

    pub fn json(status: u16, value: &serde_json::Value) -> Response {
        Response { status, content_type: "application/json".into(), body: value.to_string().into_bytes() }
    }
}

/// What a listener does with HTTP requests (on the request's own thread).
pub type Handler = Arc<dyn Fn(Request) -> Response + Send + Sync>;
/// How long the connection thread waits for data before checking for things to send.
const POLL: Duration = Duration::from_millis(2);

/// What arrives on a connection.
#[derive(Debug)]
pub enum Event {
    Message(Vec<u8>),
    /// It's over (the other end left, or the network failed): why.
    Closed(String),
}

/// One WebSocket connection: messages go out with `send` and come in with `poll`. Dropping it
/// closes it.
pub struct Connection {
    out: Sender<Vec<u8>>,
    inbox: Receiver<Event>,
    /// Who's at the other end (an address), for logs.
    pub peer: String,
    /// What it asked for (a server's side: `/play/<game>`...).
    pub path: String,
    closed: bool,
}

impl Connection {
    /// Sends one message (false if the connection is gone).
    pub fn send(&self, message: Vec<u8>) -> bool {
        !self.closed && self.out.send(message).is_ok()
    }

    /// Everything that's arrived since last asked.
    pub fn poll(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        loop {
            match self.inbox.try_recv() {
                Ok(e) => {
                    if matches!(e, Event::Closed(_)) {
                        self.closed = true;
                    }
                    events.push(e);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if !self.closed {
                        self.closed = true;
                        events.push(Event::Closed("connection lost".into()));
                    }
                    break;
                }
            }
        }
        events
    }

    /// Joins a server: `ws://host:port/path` or `wss://host/path` (also `host:port`, as ws).
    pub fn connect(url: &str, timeout: Duration) -> Result<Connection, String> {
        let (tls, rest) = match url.split_once("://") {
            Some(("ws", rest)) => (false, rest),
            Some(("wss", rest)) => (true, rest),
            Some((scheme, _)) => return Err(format!("Can't join a {scheme}:// address: use ws:// or wss://")),
            None => (false, url),
        };
        let key = base64(&random_bytes::<16>());
        let (stream, tcp, peer, host_header, path) = open(tls, rest, timeout, false)?;
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {host_header}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nUser-Agent: mobius\r\n\r\n"
        );
        start_client(stream, tcp, request, &key, peer)
    }
}

/// A stream to `host[:port]/path`, with TLS or without.
pub trait Stream: Read + Write + Send {}
impl<S: Read + Write + Send> Stream for S {}

/// Opens a connection (TLS or not) to `authority/path`: the stream, its socket, who it is, the
/// Host header for it, and the path. `public`: never anything on this machine's own networks.
fn open(tls: bool, rest: &str, timeout: Duration, public: bool) -> Result<(Box<dyn Stream>, TcpStream, String, String, String), String> {
    let url = rest;
    {
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) if !h.ends_with(']') || authority.starts_with('[') => {
                (h.trim_matches(['[', ']']).to_string(), p.parse::<u16>().map_err(|_| format!("Bad port in {url}"))?)
            }
            _ => (authority.to_string(), if tls { 443 } else { 80 }),
        };
        if host.is_empty() {
            return Err(format!("No host in {url}"));
        }
        let address = (host.as_str(), port).to_socket_addrs().map_err(|e| format!("Couldn't find {host}: {e}"))?
            .find(|a| !public || is_public(a.ip())).ok_or_else(|| format!("Couldn't find {host}"))?;
        let tcp = TcpStream::connect_timeout(&address, timeout).map_err(|e| format!("Couldn't reach {host}:{port}: {e}"))?;
        let _ = tcp.set_nodelay(true);
        tcp.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
        let peer = format!("{host}:{port}");
        let host_header = if (tls && port == 443) || (!tls && port == 80) { host.clone() } else { format!("{host}:{port}") };
        let path = path.to_string();
        if tls {
            let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
            let config = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .map_err(|e| e.to_string())?
                .with_root_certificates(roots)
                .with_no_client_auth();
            let name = rustls::pki_types::ServerName::try_from(host.clone()).map_err(|e| format!("Bad host name {host}: {e}"))?;
            let session = rustls::ClientConnection::new(Arc::new(config), name).map_err(|e| e.to_string())?;
            let stream = rustls::StreamOwned::new(session, tcp.try_clone().map_err(|e| e.to_string())?);
            Ok((Box::new(stream), tcp, peer, host_header, path))
        } else {
            let stream = tcp.try_clone().map_err(|e| e.to_string())?;
            Ok((Box::new(stream), tcp, peer, host_header, path))
        }
    }
}

/// An address out on the internet, not one of a machine's own or its network's.
fn is_public(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            let special = v4.is_private() || v4.is_loopback() || v4.is_link_local() || v4.is_broadcast() || v4.is_documentation() || v4.is_unspecified() || v4.is_multicast();
            !special && a != 0 && a < 240 && !(a == 100 && (64..128).contains(&b)) && !(a == 198 && (18..20).contains(&b))
        }
        //(2000::/3 is the internet's; 2002:: and 64:ff9b:: carry IPv4 addresses inside)
        std::net::IpAddr::V6(v6) => v6.segments()[0] & 0xe000 == 0x2000 && v6.segments()[0] != 0x2002,
    }
}

/// An HTTP request to `http://` or `https://` somewhere: the status and the body.
pub fn http(method: &str, url: &str, headers: &[(&str, &str)], body: &[u8], timeout: Duration) -> Result<(u16, Vec<u8>), String> {
    http_at(method, url, headers, body, timeout, false)
}

/// The same; `public`: only out on the internet, not to this machine or its network.
pub fn http_at(method: &str, url: &str, headers: &[(&str, &str)], body: &[u8], timeout: Duration, public: bool) -> Result<(u16, Vec<u8>), String> {
    /// The longest answer taken.
    const LONGEST: usize = 32 << 20;
    let (tls, rest) = match url.split_once("://") {
        Some(("http", rest)) | Some(("ws", rest)) => (false, rest),
        Some(("https", rest)) | Some(("wss", rest)) => (true, rest),
        Some((scheme, _)) => return Err(format!("Can't reach a {scheme}:// address")),
        None => (false, url),
    };
    let (mut stream, _tcp, peer, host_header, path) = open(tls, rest, timeout, public)?;
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host_header}\r\nUser-Agent: mobius\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).and_then(|_| stream.write_all(body)).and_then(|_| stream.flush())
        .map_err(|e| format!("Couldn't talk to {peer}: {e}"))?;
    let (head, mut rest) = read_head(&mut stream).map_err(|e| format!("No answer from {peer}: {e}"))?;
    let status = head.split_whitespace().nth(1).and_then(|s| s.parse::<u16>().ok()).ok_or_else(|| format!("{peer} sent a strange answer"))?;
    let length = header(&head, "content-length").and_then(|v| v.parse::<usize>().ok());
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        if length.is_some_and(|n| rest.len() >= n) {
            break;
        }
        if rest.len() > LONGEST {
            return Err(format!("{peer}'s answer is too long"));
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => rest.extend_from_slice(&chunk[..n]),
            //(a TLS peer that just hangs up)
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(format!("{peer} stopped answering: {e}")),
        }
    }
    if let Some(n) = length {
        rest.truncate(n);
    } else if header(&head, "transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        rest = unchunk(&rest).ok_or_else(|| format!("{peer} stopped halfway through its answer"))?;
    }
    Ok((status, rest))
}

/// A body sent in pieces, each after its size (in hex) on a line; None: the end is missing.
fn unchunk(mut body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line = body.windows(2).position(|w| w == b"\r\n")?;
        let size = std::str::from_utf8(&body[..line]).ok()?.split(';').next()?.trim();
        let size = usize::from_str_radix(size, 16).ok()?;
        if size == 0 {
            return Some(out);
        }
        let start = line + 2;
        out.extend_from_slice(body.get(start..start.checked_add(size)?)?);
        body = body.get(start + size + 2..)?;
    }
}

/// Finishes a client's handshake, then hands the stream to its thread.
fn start_client<S: Read + Write + Send + 'static>(mut stream: S, tcp: TcpStream, request: String, key: &str, peer: String) -> Result<Connection, String> {
    stream.write_all(request.as_bytes()).and_then(|_| stream.flush()).map_err(|e| format!("Couldn't talk to {peer}: {e}"))?;
    let (head, rest) = read_head(&mut stream).map_err(|e| format!("No answer from {peer}: {e}"))?;
    let status = head.lines().next().unwrap_or_default();
    if !status.contains(" 101") {
        return Err(format!("{peer} isn't a Mobius game server (it said \"{status}\")"));
    }
    let expected = accept_key(key);
    if header(&head, "sec-websocket-accept").as_deref() != Some(expected.as_str()) {
        return Err(format!("{peer} answered the handshake wrongly"));
    }
    Ok(spawn(stream, tcp, true, rest, peer))
}

/// Starts a connection's thread.
fn spawn<S: Read + Write + Send + 'static>(stream: S, tcp: TcpStream, client: bool, already: Vec<u8>, peer: String) -> Connection {
    let (out_tx, out_rx) = channel::<Vec<u8>>();
    let (in_tx, in_rx) = channel::<Event>();
    let _ = tcp.set_read_timeout(Some(POLL));
    std::thread::Builder::new()
        .name(format!("ws {peer}"))
        .spawn(move || {
            let why = run(stream, client, already, out_rx, &in_tx);
            let _ = in_tx.send(Event::Closed(why));
            let _ = tcp.shutdown(std::net::Shutdown::Both);
        })
        .expect("a thread for the connection");
    Connection { out: out_tx, inbox: in_rx, peer, path: String::new(), closed: false }
}

/// A connection's life: sends what's queued, reads what's come, until it's over (returns why).
fn run<S: Read + Write>(mut stream: S, client: bool, already: Vec<u8>, out: Receiver<Vec<u8>>, inbox: &Sender<Event>) -> String {
    let mut buffer = already;
    let mut chunk = vec![0u8; 64 * 1024];
    let mut message: Vec<u8> = Vec::new();
    loop {
        //what the game wants sent
        let mut wrote = false;
        loop {
            match out.try_recv() {
                Ok(data) => {
                    if let Err(e) = write_frame(&mut stream, 0x2, &data, client) {
                        return format!("couldn't send: {e}");
                    }
                    wrote = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    //the game let go of it: say goodbye
                    let _ = write_frame(&mut stream, 0x8, &1000u16.to_be_bytes(), client);
                    let _ = stream.flush();
                    return "closed".into();
                }
            }
        }
        if wrote {
            if let Err(e) = stream.flush() {
                return format!("couldn't send: {e}");
            }
        }
        //what's arrived
        match stream.read(&mut chunk) {
            Ok(0) => return "the other end left".into(),
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
            Err(e) => return format!("connection lost: {e}"),
        }
        loop {
            let frame = match parse_frame(&buffer) {
                Ok(Some(f)) => f,
                Ok(None) => break,
                Err(e) => return e,
            };
            buffer.drain(..frame.length);
            match frame.opcode {
                0x0 | 0x1 | 0x2 => {
                    message.extend_from_slice(&frame.payload);
                    if message.len() > MAX_MESSAGE {
                        return "message too big".into();
                    }
                    if frame.fin && inbox.send(Event::Message(std::mem::take(&mut message))).is_err() {
                        return "closed".into();
                    }
                }
                0x8 => {
                    let _ = write_frame(&mut stream, 0x8, &frame.payload[..frame.payload.len().min(2)], client);
                    let _ = stream.flush();
                    return "the other end closed it".into();
                }
                0x9 => {
                    let _ = write_frame(&mut stream, 0xA, &frame.payload, client).and_then(|_| stream.flush());
                }
                _ => {} //pong, or something unknown
            }
        }
    }
}

struct Frame {
    fin: bool,
    opcode: u8,
    payload: Vec<u8>,
    /// Bytes it took in the buffer.
    length: usize,
}

/// One whole frame from the start of `b`, if it's all there.
fn parse_frame(b: &[u8]) -> Result<Option<Frame>, String> {
    if b.len() < 2 {
        return Ok(None);
    }
    let fin = b[0] & 0x80 != 0;
    let opcode = b[0] & 0x0f;
    let masked = b[1] & 0x80 != 0;
    let (len, mut at) = match b[1] & 0x7f {
        126 if b.len() >= 4 => (u16::from_be_bytes([b[2], b[3]]) as usize, 4),
        127 if b.len() >= 10 => (u64::from_be_bytes(b[2..10].try_into().unwrap()) as usize, 10),
        126 | 127 => return Ok(None),
        n => (n as usize, 2),
    };
    if len > MAX_MESSAGE {
        return Err("message too big".into());
    }
    let mask = if masked {
        if b.len() < at + 4 {
            return Ok(None);
        }
        let m = [b[at], b[at + 1], b[at + 2], b[at + 3]];
        at += 4;
        Some(m)
    } else {
        None
    };
    if b.len() < at + len {
        return Ok(None);
    }
    let mut payload = b[at..at + len].to_vec();
    if let Some(m) = mask {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= m[i % 4];
        }
    }
    Ok(Some(Frame { fin, opcode, payload, length: at + len }))
}

/// Writes one frame (a client masks what it sends, as WebSockets require).
fn write_frame(w: &mut impl Write, opcode: u8, payload: &[u8], mask: bool) -> std::io::Result<()> {
    let mut head = Vec::with_capacity(14);
    head.push(0x80 | opcode);
    let m = if mask { 0x80 } else { 0 };
    match payload.len() {
        n if n < 126 => head.push(m | n as u8),
        n if n <= u16::MAX as usize => {
            head.push(m | 126);
            head.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            head.push(m | 127);
            head.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    if mask {
        let key = random_bytes::<4>();
        head.extend_from_slice(&key);
        w.write_all(&head)?;
        let masked: Vec<u8> = payload.iter().enumerate().map(|(i, b)| b ^ key[i % 4]).collect();
        w.write_all(&masked)
    } else {
        w.write_all(&head)?;
        w.write_all(payload)
    }
}

/// A server waiting for players: connections that finished the handshake come out of `accept`.
pub struct Listener {
    accepted: Receiver<Connection>,
    pub port: u16,
}

impl Listener {
    /// Listens on every address of this machine (as a host's container must).
    pub fn bind(port: u16) -> Result<Listener, String> {
        Self::bind_with(port, None)
    }

    /// `bind`, answering HTTP requests with `handler`.
    pub fn bind_with(port: u16, handler: Option<Handler>) -> Result<Listener, String> {
        let listener = TcpListener::bind(("0.0.0.0", port)).map_err(|e| format!("Couldn't listen on port {port}: {e}"))?;
        let port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
        let (tx, rx) = channel();
        std::thread::Builder::new()
            .name("ws listener".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let tx = tx.clone();
                    let handler = handler.clone();
                    //each handshake on its own thread, so a slow one holds nobody up
                    std::thread::spawn(move || {
                        if let Some(c) = handshake(stream, handler) {
                            let _ = tx.send(c);
                        }
                    });
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Listener { accepted: rx, port })
    }

    /// Players who've connected since last asked.
    pub fn accept(&self) -> Vec<Connection> {
        self.accepted.try_iter().collect()
    }
}

/// A server's side of the handshake; anything that isn't a WebSocket gets a page and goes.
fn handshake(mut stream: TcpStream, handler: Option<Handler>) -> Option<Connection> {
    let peer = stream.peer_addr().map(|a| a.to_string()).unwrap_or_default();
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_nodelay(true);
    let (head, rest) = read_head(&mut stream).ok()?;
    let upgrade = header(&head, "upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let mut first = head.lines().next().unwrap_or_default().split_whitespace();
    let method = first.next().unwrap_or_default().to_string();
    let target = first.next().unwrap_or("/").to_string();
    let (path, query) = target.split_once('?').map(|(p, q)| (p.to_string(), q.to_string())).unwrap_or((target.clone(), String::new()));
    match header(&head, "sec-websocket-key") {
        Some(key) if upgrade => {
            let answer = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                accept_key(&key)
            );
            stream.write_all(answer.as_bytes()).ok()?;
            let tcp = stream.try_clone().ok()?;
            let mut c = spawn(stream, tcp, false, rest, peer);
            c.path = target; //(with what follows the ?)
            Some(c)
        }
        _ if handler.is_some() => {
            let handler = handler?;
            let length = header(&head, "content-length").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
            let response = if length > MAX_BODY {
                Response::text(413, "That's too big.")
            } else {
                let mut body = rest;
                let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
                let mut chunk = vec![0u8; 256 * 1024];
                while body.len() < length {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => body.extend_from_slice(&chunk[..n]),
                    }
                }
                body.truncate(length);
                let headers = head.lines().skip(1).filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
                handler(Request { method, path: percent_decode(&path), query, headers, body, peer })
            };
            let reason = match response.status { 200 => "OK", 201 => "Created", 400 => "Bad Request", 401 => "Unauthorized", 403 => "Forbidden", 404 => "Not Found", 409 => "Conflict", 413 => "Payload Too Large", 429 => "Too Many Requests", 502 => "Bad Gateway", 503 => "Service Unavailable", _ => "Error" };
            let head = format!("HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", response.status, response.content_type, response.body.len());
            let _ = stream.write_all(head.as_bytes()).and_then(|_| stream.write_all(&response.body)).and_then(|_| stream.flush());
            None
        }
        _ => {
            let body = "Mobius game server: join it from the game with this address (ws:// or wss://).\n";
            let page = format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            let _ = stream.write_all(page.as_bytes());
            None
        }
    }
}

/// Reads an HTTP head (up to the blank line); returns it and whatever came after it.
fn read_head(stream: &mut impl Read) -> std::io::Result<(String, Vec<u8>)> {
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..end]).into_owned();
            return Ok((head, data[end + 4..].to_vec()));
        }
        if data.len() > 16 * 1024 {
            return Err(std::io::Error::new(ErrorKind::InvalidData, "header too long"));
        }
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Err(std::io::Error::new(ErrorKind::UnexpectedEof, "closed during the handshake"));
        }
        data.extend_from_slice(&chunk[..n]);
    }
}

fn header(head: &str, name: &str) -> Option<String> {
    head.lines().skip(1).find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_string())
    })
}

/// The answer to a handshake key (RFC 6455).
fn accept_key(key: &str) -> String {
    base64(&sha1(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()))
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    for chunk in out.chunks_mut(8) {
        let mut h = RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        let v = h.finish().to_le_bytes();
        chunk.copy_from_slice(&v[..chunk.len()]);
    }
    out
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_key_matches_the_rfc() {
        //the example in RFC 6455
        assert_eq!(accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
        assert_eq!(base64(b"hello"), "aGVsbG8=");
    }

    #[test]
    fn messages_go_both_ways_over_a_socket() {
        let listener = Listener::bind(0).unwrap();
        let mut client = Connection::connect(&format!("ws://127.0.0.1:{}", listener.port), Duration::from_secs(5)).unwrap();
        let mut server = loop {
            if let Some(c) = listener.accept().pop() {
                break c;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        assert!(client.send(b"hello".to_vec()));
        assert!(client.send(big.clone()));
        assert!(server.send(b"welcome".to_vec()));
        let mut got_server = Vec::new();
        let mut got_client = Vec::new();
        for _ in 0..500 {
            got_server.extend(server.poll());
            got_client.extend(client.poll());
            if got_server.len() >= 2 && !got_client.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(&got_server[0], Event::Message(m) if m == b"hello"));
        assert!(matches!(&got_server[1], Event::Message(m) if *m == big));
        assert!(matches!(&got_client[0], Event::Message(m) if m == b"welcome"));

        //leaving: the other end hears of it
        drop(client);
        let mut closed = false;
        for _ in 0..500 {
            if server.poll().iter().any(|e| matches!(e, Event::Closed(_))) {
                closed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(closed);

        //a plain web request gets a page, not a game
        let mut s = TcpStream::connect(("127.0.0.1", listener.port)).unwrap();
        s.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut page = String::new();
        let _ = s.read_to_string(&mut page);
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    }
}
