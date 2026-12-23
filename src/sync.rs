//! 같은 네트워크에 있는 PC끼리 음소거를 맞춘다.
//!
//! 두 PC가 같은 연결 코드를 가지고, 모든 패킷을 그 코드로 서명(HMAC-SHA256)한다.
//! "입력 중이니 이만큼 음소거를 유지하라"는 사실만 보내며 키 정보는 보내지 않는다.
//!
//! 녹화한 패킷의 재전송을 막기 위해, 실행할 때마다 새로 만드는 세션 번호를 상대에게 알리고
//! 자기 세션 번호 앞으로 온, 번호가 증가하는 패킷만 받아들인다. 세션 번호를 모르는 첫 인사에는
//! 응답만 하고 상대로 등록하지 않는다.

use crate::app::{Event, app};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    sync::{Arc, Mutex, RwLock},
    thread::sleep,
    time::{Duration, Instant},
};
use windows::Win32::NetworkManagement::IpHelper::{GetIpAddrTable, MIB_IPADDRROW_XP, MIB_IPADDRTABLE};

const PORT: u16 = 47821;
const HELLO_EVERY: Duration = Duration::from_secs(2);
const PEER_TIMEOUT: Duration = Duration::from_secs(10);

const MAGIC: &[u8; 4] = b"MOK1";
const HEADER: usize = 33;
const MAC: usize = 32;
const MAX_NAME: usize = 64;
const HELLO: u8 = 0;
const TYPING: u8 = 1;
/// 아직 상대의 세션 번호를 모를 때의 수신자
const ANYONE: u64 = 0;

/// 헷갈리는 글자(I O 0 1)를 뺀 32자. 16글자면 80비트라 패킷을 엿보고 추측할 수 없다.
const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const CODE_LEN: usize = 16;

pub fn new_code() -> String {
    let mut bytes = [0u8; CODE_LEN];
    getrandom::fill(&mut bytes).expect("난수 생성 실패");
    let chars: Vec<char> = bytes.iter().map(|b| ALPHABET[usize::from(b % 32)] as char).collect();
    chars.chunks(4).map(String::from_iter).collect::<Vec<_>>().join("-")
}

/// 사용자가 입력한 코드를 XXXX-XXXX-XXXX-XXXX 형태로 맞춘다. 올바르지 않으면 None.
pub fn normalize_code(input: &str) -> Option<String> {
    let chars: Vec<char> =
        input.chars().filter(|c| !c.is_whitespace() && *c != '-').map(|c| c.to_ascii_uppercase()).collect();
    let valid = chars.len() == CODE_LEN && chars.iter().all(|c| c.is_ascii() && ALPHABET.contains(&(*c as u8)));
    valid.then(|| chars.chunks(4).map(String::from_iter).collect::<Vec<_>>().join("-"))
}

struct Peer {
    addr: SocketAddr,
    seen: Instant,
    name: String,
}

#[derive(Default)]
struct State {
    counter: u64,
    peers: HashMap<u64, Peer>,
    /// 세션별로 마지막에 받아들인 패킷 번호
    last: HashMap<u64, u64>,
}

struct Node {
    socket: UdpSocket,
    code: String,
    name: String,
    session: u64,
    state: Mutex<State>,
}

impl Node {
    fn new(socket: UdpSocket, code: String, name: String) -> Self {
        let mut session = [0u8; 8];
        getrandom::fill(&mut session).expect("난수 생성 실패");
        let session = u64::from_le_bytes(session).max(ANYONE + 1);
        Self { socket, code, name, session, state: Mutex::default() }
    }

    fn mac(&self, data: &[u8]) -> Hmac<Sha256> {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.code.as_bytes()).expect("HMAC은 모든 키 길이를 받는다");
        mac.update(data);
        mac
    }

    fn send(&self, kind: u8, to: u64, hold: Duration, addr: SocketAddr) {
        let counter = {
            let mut state = self.state.lock().unwrap();
            state.counter += 1;
            state.counter
        };
        let mut packet = Vec::with_capacity(HEADER + MAX_NAME + MAC);
        packet.extend(MAGIC);
        packet.push(kind);
        packet.extend(self.session.to_le_bytes());
        packet.extend(to.to_le_bytes());
        packet.extend(counter.to_le_bytes());
        packet.extend((hold.as_millis() as u32).to_le_bytes());
        packet.extend(self.name.bytes().take(MAX_NAME));
        let mac = self.mac(&packet).finalize().into_bytes();
        packet.extend(mac);
        let _ = self.socket.send_to(&packet, addr);
    }

    /// 새 상대를 찾고, 이미 연결된 상대에게는 살아 있음을 알린다.
    fn hello(&self, broadcast: &[SocketAddr]) {
        for addr in broadcast {
            self.send(HELLO, ANYONE, Duration::ZERO, *addr);
        }
        for (session, addr) in self.peers() {
            self.send(HELLO, session, Duration::ZERO, addr);
        }
    }

    fn typing(&self, hold: Duration) {
        for (session, addr) in self.peers() {
            // UDP는 유실될 수 있으므로 두 번 보낸다.
            self.send(TYPING, session, hold, addr);
            self.send(TYPING, session, hold, addr);
        }
    }

    fn peers(&self) -> Vec<(u64, SocketAddr)> {
        let mut state = self.state.lock().unwrap();
        state.peers.retain(|_, p| p.seen.elapsed() < PEER_TIMEOUT);
        state.peers.iter().map(|(session, p)| (*session, p.addr)).collect()
    }

    fn peer_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.state.lock().unwrap().peers.values().map(|p| p.name.clone()).collect();
        names.sort();
        names
    }

    /// 받은 패킷을 처리한다. 상대가 입력 중이면 음소거를 유지할 시간을 돌려준다.
    fn handle(&self, packet: &[u8], from_addr: SocketAddr) -> Option<Duration> {
        if packet.len() < HEADER + MAC || packet.len() > HEADER + MAX_NAME + MAC {
            return None;
        }
        let (data, mac) = packet.split_at(packet.len() - MAC);
        if &data[..4] != MAGIC || self.mac(data).verify_slice(mac).is_err() {
            return None;
        }
        let u64_at = |i: usize| u64::from_le_bytes(data[i..i + 8].try_into().unwrap());
        let (kind, from, to, counter) = (data[4], u64_at(5), u64_at(13), u64_at(21));
        let hold = u32::from_le_bytes(data[29..33].try_into().unwrap());
        if from == self.session {
            return None; // 자기가 보낸 브로드캐스트
        }

        let addressed = to == self.session;
        let mut introduce = !addressed;
        if addressed {
            let mut state = self.state.lock().unwrap();
            let last = state.last.entry(from).or_default();
            if counter <= *last {
                return None; // 중복이거나 재전송된 패킷
            }
            *last = counter;
            introduce = !state.peers.contains_key(&from);
            // 같은 주소의 이전 세션은 다시 시작된 상대다.
            state.peers.retain(|session, p| *session == from || p.addr != from_addr);
            let name = String::from_utf8_lossy(&data[HEADER..]).into_owned();
            state.peers.insert(from, Peer { addr: from_addr, seen: Instant::now(), name });
        }
        if introduce {
            self.send(HELLO, from, Duration::ZERO, from_addr);
        }
        (addressed && kind == TYPING).then(|| Duration::from_millis(hold.min(3_600_000).into()))
    }
}

static NODE: RwLock<Option<Arc<Node>>> = RwLock::new(None);

fn node() -> Option<Arc<Node>> {
    NODE.read().unwrap().clone()
}

/// 연결된 PC들에 입력 중임을 알린다.
pub fn typing(hold: Duration) {
    if let Some(node) = node() {
        node.typing(hold);
    }
}

pub fn connected() -> bool {
    node().is_some_and(|n| !n.peers().is_empty())
}

/// 각 네트워크 어댑터의 브로드캐스트 주소. 255.255.255.255는 어댑터 하나로만 나가므로 쓰지 않는다.
fn broadcast_addresses() -> Vec<SocketAddr> {
    unsafe {
        let mut size = 0u32;
        GetIpAddrTable(None, &mut size, false);
        // u32로 잡아 구조체 정렬을 맞춘다.
        let mut buf = vec![0u32; size as usize / 4 + 1];
        size = (buf.len() * 4) as u32;
        let table = buf.as_mut_ptr().cast::<MIB_IPADDRTABLE>();
        if GetIpAddrTable(Some(table), &mut size, false) != 0 {
            return Vec::new();
        }
        let rows = std::slice::from_raw_parts(
            (&raw const (*table).table).cast::<MIB_IPADDRROW_XP>(),
            (*table).dwNumEntries as usize,
        );
        rows.iter()
            .filter(|r| r.dwAddr != 0 && r.dwMask != 0 && r.dwMask != u32::MAX)
            // 네트워크 바이트 순서로 저장돼 있다.
            .map(|r| (Ipv4Addr::from(r.dwAddr.to_ne_bytes()), Ipv4Addr::from((r.dwAddr | !r.dwMask).to_ne_bytes())))
            .filter(|(ip, _)| !ip.is_loopback())
            .map(|(_, broadcast)| SocketAddr::from((broadcast, PORT)))
            .collect()
    }
}

fn open(code: String) -> io::Result<Node> {
    // 디버그 빌드에서는 방화벽 창을 띄우지 않고 시험할 수 있다.
    let local = cfg!(debug_assertions) && std::env::var_os("MUTEMICONKEY_LOOPBACK").is_some();
    let ip = if local { Ipv4Addr::LOCALHOST } else { Ipv4Addr::UNSPECIFIED };
    let socket = UdpSocket::bind((ip, PORT))?;
    socket.set_broadcast(true)?;
    socket.set_read_timeout(Some(Duration::from_millis(300)))?;
    Ok(Node::new(socket, code, std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into())))
}

/// 동기화 스레드 본문
pub fn run() {
    let mut next_hello = Instant::now();
    loop {
        let code = {
            let cfg = app().config.read().unwrap();
            cfg.sync.enabled.then(|| normalize_code(&cfg.sync.code)).flatten()
        };
        let current = node();
        if current.as_ref().map(|n| &n.code) != code.as_ref() {
            *NODE.write().unwrap() = None;
            drop(current); // 포트를 놓은 뒤 다시 연다.
            app().set_status(|s| {
                s.sync_peers.clear();
                s.sync_error = None;
            });
            if let Some(code) = code {
                match open(code) {
                    Ok(node) => {
                        *NODE.write().unwrap() = Some(Arc::new(node));
                        next_hello = Instant::now();
                    }
                    Err(e) => {
                        app().set_status(|s| s.sync_error = Some(format!("동기화를 시작하지 못했습니다: {e}")));
                        sleep(Duration::from_secs(2));
                    }
                }
            }
            continue;
        }
        let Some(node) = current else {
            sleep(Duration::from_millis(300));
            continue;
        };

        if Instant::now() >= next_hello {
            next_hello = Instant::now() + HELLO_EVERY;
            node.hello(&broadcast_addresses());
        }
        let mut buf = [0u8; 256];
        match node.socket.recv_from(&mut buf) {
            Ok((len, from)) => {
                if let Some(hold) = node.handle(&buf[..len], from) {
                    app().send(Event::Remote { until: Instant::now() + hold });
                }
            }
            // ConnectionReset: 앞서 보낸 패킷을 상대가 받지 못했다는 Windows의 통지
            Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::ConnectionReset) => {}
            Err(_) => sleep(Duration::from_millis(200)),
        }
        let names = node.peer_names();
        app().set_status(|s| s.sync_peers = names);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(code: &str, name: &str) -> (Node, SocketAddr) {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let addr = socket.local_addr().unwrap();
        (Node::new(socket, code.into(), name.into()), addr)
    }

    /// 쌓인 패킷을 모두 처리하고 (받은 원본들, 음소거 요청들)을 돌려준다.
    fn drain(node: &Node) -> (Vec<Vec<u8>>, Vec<Duration>) {
        let (mut raw, mut holds) = (Vec::new(), Vec::new());
        let mut buf = [0u8; 256];
        while let Ok((len, from)) = node.socket.recv_from(&mut buf) {
            raw.push(buf[..len].to_vec());
            holds.extend(node.handle(&buf[..len], from));
        }
        (raw, holds)
    }

    fn connect(a: &Node, b: &Node, b_addr: SocketAddr) {
        a.hello(&[b_addr]);
        for _ in 0..3 {
            drain(b);
            drain(a);
        }
    }

    #[test]
    fn codes() {
        let code = new_code();
        assert_eq!(normalize_code(&code), Some(code.clone()));
        assert_eq!(normalize_code(&code.replace('-', " ").to_lowercase()), Some(code));
        assert_eq!(normalize_code("ABCD-EFGH"), None);
        assert_eq!(normalize_code("ABCD-EFGH-JKLM-NPQ0"), None); // 0은 쓰지 않는다
        assert_eq!(normalize_code("가나다라마바사아자차카타파하가나"), None);
    }

    #[test]
    fn same_code_connects_both_ways_and_delivers_typing() {
        let ((a, _), (b, b_addr)) = (local("K", "PC-A"), local("K", "PC-B"));
        connect(&a, &b, b_addr);
        assert_eq!(a.peer_names(), ["PC-B"]);
        assert_eq!(b.peer_names(), ["PC-A"]);
        a.typing(Duration::from_millis(1000));
        assert_eq!(drain(&b).1, [Duration::from_millis(1000); 2]);
        b.typing(Duration::from_millis(500));
        assert_eq!(drain(&a).1, [Duration::from_millis(500); 2]);
    }

    #[test]
    fn different_code_is_ignored() {
        let ((a, _), (b, b_addr)) = (local("K", "PC-A"), local("OTHER", "PC-B"));
        connect(&a, &b, b_addr);
        assert!(a.peer_names().is_empty() && b.peer_names().is_empty());
    }

    #[test]
    fn replayed_tampered_and_stale_packets_are_rejected() {
        let ((a, a_addr), (b, b_addr)) = (local("K", "PC-A"), local("K", "PC-B"));
        connect(&a, &b, b_addr);
        a.typing(Duration::from_millis(1000));
        let (raw, _) = drain(&b);
        assert_eq!(b.handle(&raw[0], a_addr), None); // 재전송
        a.send(TYPING, b.session, Duration::from_millis(1000), "127.0.0.1:9".parse().unwrap());
        let mut tampered = raw[1].clone();
        tampered[29] ^= 1;
        assert_eq!(b.handle(&tampered, a_addr), None);
        assert_eq!(b.handle(&raw[0][..10], a_addr), None);
        // 다시 시작한 b(새 세션)에게 예전 패킷을 보내도 음소거되지 않고 상대로 등록되지도 않는다.
        let (b2, _) = local("K", "PC-B");
        assert_eq!(b2.handle(&raw[0], a_addr), None);
        assert!(b2.peer_names().is_empty());
    }

    #[test]
    fn finds_a_broadcast_address() {
        let list = broadcast_addresses();
        println!("adapters: {}", list.len());
        assert!(list.iter().all(|a| !a.ip().is_loopback() && a.port() == PORT));
    }

    /// 작업 스레드까지 포함해, 상대 PC의 신호로 실제 마이크가 꺼지고 다시 켜지는지 확인한다.
    #[test]
    #[ignore]
    fn remote_typing_mutes_a_real_microphone() {
        use crate::{app, config::Config, mic};
        // SAFETY: 이 테스트는 --test-threads=1로 실행한다.
        unsafe {
            std::env::set_var("MUTEMICONKEY_LOOPBACK", "1");
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let code = new_code();
        let mut config = Config { mic: mic::list().into_iter().next(), ..Default::default() };
        config.sync.enabled = true;
        config.sync.code = code.clone();
        let rx = app::init(config);
        std::thread::spawn(move || app::run_worker(rx));
        std::thread::spawn(run);
        sleep(Duration::from_millis(500));

        let (peer, _) = local(&code, "PC-B");
        connect(&peer, &peer, SocketAddr::from((Ipv4Addr::LOCALHOST, PORT)));
        assert_eq!(peer.peer_names().len(), 1);
        for _ in 0..3 {
            let t = Instant::now();
            peer.typing(Duration::from_millis(600));
            while !app().status().muted {
                assert!(t.elapsed() < Duration::from_secs(1), "음소거되지 않음");
                sleep(Duration::from_micros(200));
            }
            println!("remote mute confirmed after {:?}", t.elapsed());
            while app().status().muted {
                assert!(t.elapsed() < Duration::from_secs(2), "해제되지 않음");
                sleep(Duration::from_millis(1));
            }
            println!("released after {:?}", t.elapsed());
            assert!(t.elapsed() >= Duration::from_millis(600));
        }
        // 마이크 없음: 음소거 표시는 나오지만 이 PC의 장치는 건드리지 않는다.
        app().config.write().unwrap().no_mic = true;
        let record = crate::config::data_dir().join("muted-devices.txt");
        assert!(!record.exists());
        let t = Instant::now();
        peer.typing(Duration::from_millis(600));
        while !app().status().muted {
            assert!(t.elapsed() < Duration::from_secs(1), "표시되지 않음");
            sleep(Duration::from_millis(1));
        }
        assert!(!record.exists());
        sleep(Duration::from_millis(800));
        assert!(!app().status().muted);
        app().shutdown();
    }
}
