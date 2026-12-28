//! Tests of `std::net` (addresses, `TcpStream`, `TcpListener`, `UdpSocket`).
//! Everything runs on this computer (127.0.0.1) at ports the system chooses.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_net_test_{}_{n}.fl", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(cmd.split(' ')).arg(&path).output().unwrap();
    let _ = std::fs::remove_file(&path);
    let text = |b: &[u8]| String::from_utf8_lossy(b).replace("\r\n", "\n");
    (out.status.success(), text(&out.stdout), text(&out.stderr))
}

fn has_clang() -> bool {
    Command::new(std::env::var("FLINT_CLANG").unwrap_or("clang".into())).arg("--version").output().is_ok()
}

fn run_native(src: &str) -> String {
    let (ok, out, err) = flint("run", src);
    assert!(ok, "native program failed:\n{err}\n{out}");
    assert!(!err.contains("runs in the interpreter"), "not compiled natively:\n{err}");
    out
}

/// Runs the program in the interpreter and (when clang is there) natively; both must agree.
fn run_both(src: &str) -> String {
    let (ok, out, err) = flint("run --interp", src);
    assert!(ok, "program failed:\n{err}\n{out}");
    if has_clang() {
        assert_eq!(run_native(src), out, "native output differs");
    }
    out
}

#[test]
fn addresses_are_read_and_printed_like_rust() {
    let texts = [
        "127.0.0.1", "0.0.0.0", "255.255.255.255", "256.0.0.1", "1.2.3", "1.2.3.4.5", "01.2.3.4", "1.2.3.4 ", "", "a.b.c.d",
        "::", "::1", "1::", "2001:db8::1", "1:2:3:4:5:6:7:8", "1:0:0:4:0:0:0:8", "1:0:3:0:5:0:7:0", "::ffff:1.2.3.4", "::1.2.3.4",
        "1:2:3:4:5:6:1.2.3.4", "1:2:3:4:5:6:7:1.2.3.4", "1:2:3:4:5:6:7", "1:2:3:4:5:6:7:8:9", "1::2::3", "1:2:3:4:5:6:7::", "::2:3:4:5:6:7:8",
        "12345::", ":1", "1:", "FE80::A", "g::", "0:0:1:0:0:1:0:0",
    ];
    let sockets = [
        "127.0.0.1:80", "1.2.3.4:65535", "1.2.3.4:65536", "1.2.3.4:", "1.2.3.4", "[::1]:80", "[fe80::1%3]:443", "[fe80::1%]:443", "::1:80", "[::1]",
        "1.2.3.4:0080", "localhost:80", "[1.2.3.4]:80", "[::ffff:1.2.3.4]:5",
    ];
    let mut src = String::from(
        r#"
use std::net::{IpAddr, SocketAddr};
void fn ip(string t) { match (IpAddr::parse(t)) { Ok(a) => { println("{0} -> {1}", t, a); } Err(e) => { println("{0} -> {1}", t, e); } } }
void fn so(string t) { match (SocketAddr::parse(t)) { Ok(a) => { println("{0} -> {1}", t, a); } Err(e) => { println("{0} -> {1}", t, e); } } }
void fn main() {
"#,
    );
    let mut want = String::new();
    for t in texts {
        src += &format!("    ip(\"{t}\");\n");
        want += &match t.parse::<std::net::IpAddr>() {
            Ok(a) => format!("{t} -> {a}\n"),
            Err(e) => format!("{t} -> {e}\n"),
        };
    }
    for t in sockets {
        src += &format!("    so(\"{t}\");\n");
        want += &match t.parse::<std::net::SocketAddr>() {
            Ok(a) => format!("{t} -> {a}\n"),
            Err(e) => format!("{t} -> {e}\n"),
        };
    }
    src += "}\n";
    assert_eq!(run_both(&src), want);
}

#[test]
fn address_values() {
    let out = run_both(
        r#"
use std::heap::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, ToSocketAddrs};
const Ipv4Addr HOME = Ipv4Addr::localhost();
void fn main() {
    a := Ipv4Addr::new(192, 168, 1, 10);
    println("{0} {1} {2} {3}", a, a.isPrivate(), a.isLoopback(), HOME.isLoopback());
    println("{0:X} {1}", a.toBits(), Ipv4Addr::fromBits(0x01020304));
    println("{0} {1}", a.toIpv6Mapped(), a.toIpv6Mapped().toIpv4Mapped().unwrap());
    println("{0} {1}", a == Ipv4Addr::parse("192.168.1.10").unwrap(), a < Ipv4Addr::new(192, 168, 2, 0));
    b := Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1);
    println("{0} {1} {2}", b, b.segments(), Ipv6Addr::localhost().isLoopback());
    mut s := SocketAddr::new(IpAddr::V4(a), 80);
    s.setPort(8080);
    println("{0} {1} {2}", s, s.ip(), s.port());
    s.setIp(IpAddr::V6(b));
    println("{0} {1}", s, s.isIpv6());
    println("{0}", SocketAddrV6::new(b, 1, 0, 7));
    println("{0}", IpAddr::V4(a) < IpAddr::V6(b));
    mut m := own HashMap<SocketAddr, i32>::new();
    m.insert(s, 5);
    println("{0}", m.get(SocketAddr::parse("[2001:db8::1]:8080").unwrap()));
    match ("nothing".toSocketAddrs()) { Ok(_) => { } Err(e) => { println("{0} ({1})", e, e.kind()); } }
    match ("host:99999".toSocketAddrs()) { Ok(_) => { } Err(e) => { println("{0}", e); } }
    foreach (x in "127.0.0.1:5".toSocketAddrs().unwrap()) { println("{0}", x); }
    mut bool found = false;
    foreach (x in "localhost:5".toSocketAddrs().unwrap()) { found = found || (x.ip().isLoopback() && x.port() == 5); }
    println("{0}", found);
}
"#,
    );
    assert_eq!(
        out,
        "192.168.1.10 true false true\nC0A8010A 1.2.3.4\n::ffff:192.168.1.10 192.168.1.10\ntrue true\n\
         2001:db8::1 [8193, 3512, 0, 0, 0, 0, 0, 1] true\n192.168.1.10:8080 192.168.1.10 8080\n[2001:db8::1]:8080 true\n\
         [2001:db8::1%7]:1\ntrue\nSome(5)\ninvalid socket address (InvalidInput)\ninvalid port value\n127.0.0.1:5\ntrue\n"
    );
}

/// Both ends in one thread: the system keeps the connection until `accept`.
#[test]
fn tcp_both_ends() {
    let out = run_both(
        r#"
use std::heap::String;
use std::io::{Error, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::time::Duration;

own Result<void, Error> fn talk() {
    l := try TcpListener::bind("127.0.0.1:0");
    addr := try l.localAddr();
    mut c := try TcpStream::connect(addr);
    mut s, from := try l.accept();
    println("{0} {1}", from == try c.localAddr(), try c.peerAddr() == addr);

    try c.writeAll("Ahoj světe".bytes());
    mut u8[4] first = [0; 4];
    println("{0}", try s.peek(mut first));
    try s.readExact(mut first);
    println("{0}", first);

    try c.setNodelay(true);
    try c.setTtl(42);
    println("{0} {1}", try c.nodelay(), try c.ttl());
    println("{0}", try s.readTimeout());
    try s.setReadTimeout(Some(Duration::fromMillis(1500)));
    println("{0}", try s.readTimeout());
    println("{0}", (try s.takeError()).isNone());

    // The end of writing: the other side reads up to it and can still answer.
    c2 := try c.tryClone();
    try c2.shutdown(Shutdown::Write);
    mut text := own String::new();
    try s.readToString(mut text);
    println("{0}", text);
    try s.writeAll("answer".bytes());
    drop(own s);
    mut back := own String::new();
    try c.readToString(mut back);
    println("{0}", back);
    return Ok();
}

void fn main() { talk().unwrap(); }
"#,
    );
    assert_eq!(out, "true true\n4\n[65, 104, 111, 106]\ntrue 42\nNone\nSome(1.5s)\ntrue\n světe\nanswer\n");
}

#[test]
fn errors_have_kinds() {
    let out = run_both(
        r#"
use std::io::{Error, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::Duration;

void fn show<T>(string what, own Result<T, Error> r) {
    match (r) { Ok(_) => { println("{0}: ok", what); } Err(e) => { println("{0}: {1}", what, e.kind()); } }
}

void fn main() {
    l := own TcpListener::bind("127.0.0.1:0").unwrap();
    addr := l.localAddr().unwrap();
    show("in use", own TcpListener::bind(addr));
    l.setNonblocking(true).unwrap();
    show("nobody waits", own l.accept());
    c := own TcpStream::connect(addr).unwrap();
    c.setNonblocking(true).unwrap();
    mut u8[8] buf = [0; 8];
    show("nothing sent", own c.read(mut buf));
    show("zero timeout", own c.setReadTimeout(Some(Duration::fromSecs(0))));
    show("zero connect", own TcpStream::connectTimeout(addr, Duration::fromSecs(0)));
    drop(own l);
    show("refused", own TcpStream::connect(addr));
    show("refused in time", own TcpStream::connectTimeout(addr, Duration::fromSecs(5)));
    show("foreign address", own TcpListener::bind("192.0.2.1:0"));
    u := own UdpSocket::bind("127.0.0.1:0").unwrap();
    show("not connected", own u.peerAddr());
    SocketAddr[1] list = [addr];
    show("list", own TcpStream::connect(list[0..<0]));
    match ("no-such-name.invalid:80".toSocketAddrs()) {
        Ok(_) => { println("found"); }
        Err(e) => { println("{0}", e.kind() == ErrorKind::Other); }
    }
}
"#,
    );
    assert_eq!(
        out,
        "in use: AddrInUse\nnobody waits: WouldBlock\nnothing sent: WouldBlock\nzero timeout: InvalidInput\nzero connect: InvalidInput\n\
         refused: ConnectionRefused\nrefused in time: ConnectionRefused\nforeign address: AddrNotAvailable\nnot connected: NotConnected\nlist: InvalidInput\ntrue\n"
    );
}

/// Writing to a connection the other side closed is an error, not the end of the program.
#[test]
fn writing_to_a_closed_connection_is_an_error() {
    let out = run_both(
        r#"
use std::io::{ErrorKind, Write};
use std::net::{TcpListener, TcpStream};
void fn main() {
    l := own TcpListener::bind("127.0.0.1:0").unwrap();
    mut c := own TcpStream::connect(l.localAddr().unwrap()).unwrap();
    { s, _ := own l.accept().unwrap(); }
    mut i32 tries = 0;
    while (tries < 1000) {
        match (c.writeAll("data".bytes())) {
            Ok(_) => { tries += 1; }
            Err(e) => {
                k := e.kind();
                println("{0}", k == ErrorKind::BrokenPipe || k == ErrorKind::ConnectionReset || k == ErrorKind::ConnectionAborted);
                return;
            }
        }
    }
    println("never");
}
"#,
    );
    assert_eq!(out, "true\n");
}

#[test]
fn udp_packets() {
    let out = run_both(
        r#"
use std::io::ErrorKind;
use std::net::{Ipv4Addr, UdpSocket};
use std::time::Duration;
void fn main() {
    a := own UdpSocket::bind("127.0.0.1:0").unwrap();
    b := own UdpSocket::bind("127.0.0.1:0").unwrap();
    println("{0}", a.sendTo("hello".bytes(), b.localAddr().unwrap()).unwrap());
    mut u8[16] buf = [0; 16];
    n0, _ := b.peekFrom(mut buf).unwrap();
    n, from := b.recvFrom(mut buf).unwrap();
    println("{0} {1} {2} {3}", n0, n, from == a.localAddr().unwrap(), buf[0..<n]);
    b.connect(from).unwrap();
    a.connect(b.localAddr().unwrap()).unwrap();
    println("{0} {1}", b.send("yes".bytes()).unwrap(), b.peerAddr().unwrap() == from);
    println("{0}", a.recv(mut buf).unwrap());
    println("{0}", a.send("".bytes()).unwrap());
    println("{0}", b.recv(mut buf).unwrap());
    a.setBroadcast(true).unwrap();
    a.setMulticastTtlV4(3).unwrap();
    a.setMulticastLoopV4(false).unwrap();
    println("{0} {1} {2}", a.broadcast().unwrap(), a.multicastTtlV4().unwrap(), a.multicastLoopV4().unwrap());
    a.setReadTimeout(Some(Duration::fromMillis(20))).unwrap();
    match (a.recv(mut buf)) {
        Ok(_) => { println("a packet?"); }
        Err(e) => { println("{0}", e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut); }
    }
}
"#,
    );
    assert_eq!(out, "5\n5 5 true [104, 101, 108, 108, 111]\n3 true\n3\n0\n0\ntrue 3 false\ntrue\n");
}

/// A Flint server with `incoming()` and a client written in Rust.
#[test]
fn server_with_incoming() {
    let src = r#"
use std::fs;
use std::heap::String;
use std::io::{Read, Write};
use std::net::TcpListener;
void fn main() {
    l := own TcpListener::bind("127.0.0.1:0").unwrap();
    fs::write("PORT.new", l.localAddr().unwrap().port().toString()).unwrap();
    fs::rename("PORT.new", "PORT").unwrap();
    mut i32 n = 0;
    foreach (item in l.incoming()) {
        mut client := own item.unwrap();
        mut text := own String::new();
        client.readToString(mut text).unwrap();
        client.writeAll(string::format("{0}: {1}", n, text).bytes()).unwrap();
        n += 1;
        if (n == 3) { break; }
    }
    println("done");
}
"#;
    for cmd in ["run --interp", "run"] {
        if cmd == "run" && !has_clang() {
            continue;
        }
        let file = std::env::temp_dir().join(format!("flint_net_port_{}_{}", std::process::id(), cmd.len()));
        let _ = std::fs::remove_file(&file);
        let src = src.replace("PORT", &file.to_string_lossy().replace('\\', "/"));
        let server = std::thread::spawn(move || flint(cmd, &src));
        let mut port = None;
        for _ in 0..1200 {
            if let Ok(t) = std::fs::read_to_string(&file) {
                port = Some(t.parse::<u16>().unwrap());
                break;
            }
            assert!(!server.is_finished(), "the server ended: {:?}", server.join());
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        for i in 0..3 {
            let mut s = std::net::TcpStream::connect(("127.0.0.1", port.expect("the server did not start"))).unwrap();
            s.write_all(b"ping").unwrap();
            s.shutdown(std::net::Shutdown::Write).unwrap();
            let mut t = String::new();
            s.read_to_string(&mut t).unwrap();
            assert_eq!(t, format!("{i}: ping"));
        }
        let (ok, out, err) = server.join().unwrap();
        let _ = std::fs::remove_file(&file);
        assert!(ok, "{cmd}: {err}");
        assert_eq!(out, "done\n");
    }
}

/// The server in its own thread (native programs only).
#[test]
fn server_in_a_thread() {
    if !has_clang() {
        return;
    }
    let out = run_native(
        r#"
use std::heap::String;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::OnceLock;
use std::thread;

static OnceLock<TcpListener> SERVER = own OnceLock::new();
own TcpListener fn listen() { return TcpListener::bind("127.0.0.1:0").unwrap(); }

void fn serve() {
    mut c, _ := own SERVER.get().accept().unwrap();
    mut text := own String::new();
    c.readToString(mut text).unwrap();
    c.writeAll(text.asStr().toAsciiUppercase().asStr().bytes()).unwrap();
}

void fn main() {
    addr := SERVER.getOrInit(listen).localAddr().unwrap();
    h := own thread::spawn(serve);
    mut c := own TcpStream::connect(addr).unwrap();
    c.writeAll("quiet".bytes()).unwrap();
    c.shutdown(Shutdown::Write).unwrap();
    mut text := own String::new();
    c.readToString(mut text).unwrap();
    h.join().unwrap();
    println("{0}", text);
}
"#.replace("SocketAddr, TcpL", "Shutdown, TcpL").as_str(),
    );
    assert_eq!(out, "QUIET\n");
}

#[test]
fn own_types_can_be_addresses_and_connections() {
    // Nothing in std::net is reserved for it: an own type as an address, and
    // generic code over any `Read` + `Write`.
    let out = run_both(
        r#"
use std::heap::List;
use std::io::{Error, Read, Write};
use std::net::{SocketAddr, SocketAddrs, TcpListener, TcpStream, ToSocketAddrs};

struct Service { u16 port; }
impl ToSocketAddrs for Service {
    own Result<SocketAddrs, Error> fn toSocketAddrs(this) {
        mut l := own List<SocketAddr>::new();
        l.push(SocketAddr::parse("127.0.0.1:1").unwrap());
        mut a := SocketAddr::parse("127.0.0.1:0").unwrap();
        a.setPort(this.port);
        l.push(a);
        return Ok(own SocketAddrs::of(own l));
    }
}

own Result<void, Error> fn greet<W>(mut W out) where W : Write { return out.writeAll("hi".bytes()); }

void fn main() {
    l := own TcpListener::bind("127.0.0.1:0").unwrap();
    // port 1 refuses, the second address works
    mut c := own TcpStream::connect(Service { port = l.localAddr().unwrap().port() }).unwrap();
    greet(mut c).unwrap();
    mut s, _ := own l.accept().unwrap();
    mut u8[2] b = [0; 2];
    s.readExact(mut b).unwrap();
    println("{0}", b);
}
"#,
    );
    assert_eq!(out, "[104, 105]\n");
}

/// `(host, port)`: the host is a text or an IP address (like Rust).
#[test]
fn host_and_port_as_a_tuple() {
    let src = r#"
use std::net::{TcpListener, TcpStream, ToSocketAddrs, IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket, SocketAddr};
use std::heap::String;
void fn show<A>(A a) where A : ToSocketAddrs {
    match (a.toSocketAddrs()) {
        Ok(l) => { mut m := own l; foreach (x in m) { println("{0}", x); } }
        Err(e) => { println("error {0}", e); }
    }
}
void fn main() {
    show((Ipv4Addr::new(10, 0, 0, 1), 80));
    show((Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 1), 81));
    show((IpAddr::V4(Ipv4Addr::new(1, 2, 3, 4)), 82));
    show(("127.0.0.1", 83));
    show(("::1", 84));
    show((own String::from("127.0.0.2"), 85));
    port := 86;
    show(("127.0.0.1", port));
    l := own TcpListener::bind(("127.0.0.1", 0)).unwrap();
    a := l.localAddr().unwrap();
    s := own TcpStream::connect(("127.0.0.1", a.port())).unwrap();
    println("{0}", s.peerAddr().unwrap() == a);
    u := own UdpSocket::bind((Ipv4Addr::localhost(), 0)).unwrap();
    println("{0}", u.localAddr().unwrap().ip());
}
"#;
    let want = "\
10.0.0.1:80
[::1]:81
1.2.3.4:82
127.0.0.1:83
[::1]:84
127.0.0.2:85
127.0.0.1:86
true
127.0.0.1
";
    assert_eq!(run_both(src), want);
}

#[test]
fn needs_the_heap() {
    let (ok, _, err) = flint("check --no-heap", "use std::net::TcpStream;\nvoid fn main() { }\n");
    assert!(!ok);
    assert!(err.contains("heap"), "{err}");
}
