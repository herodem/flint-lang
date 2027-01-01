//! The runtime functions of `std::net` in the interpreter (`flint_net_*`).
//! Native programs get the same functions from the C runtime (`flint_rt.c` in
//! native.rs). An address comes as 28 bytes (see std/net.fl), results as
//! numbers: >= 0, or minus the system's error code.

use super::fs_rt::{code, int, num, read_bytes, table, write_values};
use super::threads_rt::Threads;
use super::*;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, SocketAddrV6, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicI64;
use std::sync::{Arc, Mutex};
use std::time::Duration;

enum Sock {
    Stream(TcpStream),
    Listener(TcpListener),
    Udp(UdpSocket),
}

/// Calls the same method on whichever socket it is.
macro_rules! any {
    ($s:expr, $x:ident => $e:expr) => {
        match $s {
            Sock::Stream($x) => $e,
            Sock::Listener($x) => $e,
            Sock::Udp($x) => $e,
        }
    };
}

// Open sockets and lists of found addresses by their handles; every thread of the program
// may use them.
static SOCKETS: Mutex<BTreeMap<i64, Arc<Sock>>> = Mutex::new(BTreeMap::new());
static FOUND: Mutex<BTreeMap<i64, std::vec::IntoIter<SocketAddr>>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicI64 = AtomicI64::new(1);

thread_local! {
    static LOOKUP_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

fn new_handle() -> i64 {
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn add(s: Sock) -> i64 {
    let h = new_handle();
    table(&SOCKETS).insert(h, Arc::new(s));
    h
}

/// "Not a socket" and "the socket cannot do this", as the system says them.
fn system_error(windows: i32, macos: i32, linux: i32) -> std::io::Error {
    std::io::Error::from_raw_os_error(if cfg!(windows) { windows } else if cfg!(target_vendor = "apple") { macos } else { linux })
}

fn unsupported() -> std::io::Error {
    system_error(10042, 42, 92)
}

/// Does something with a socket; other threads run meanwhile, as it may wait.
fn with_socket<R: Send>(threads: &Threads, h: &Value, f: impl FnOnce(&Sock) -> std::io::Result<R> + Send) -> std::io::Result<R> {
    let found = table(&SOCKETS).get(&(num(h) as i64)).cloned();
    match found {
        Some(s) => threads.away(|| f(&s)),
        None => Err(system_error(10038, 9, 9)),
    }
}

fn unpack(p: &Value) -> Option<SocketAddr> {
    let b = read_bytes(p, 28)?;
    let port = u16::from_be_bytes([b[2], b[3]]);
    if b[0] == 6 {
        let ip: [u8; 16] = b[4..20].try_into().ok()?;
        let n = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        return Some(SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::from(ip), port, n(20), n(24))));
    }
    Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::new(b[4], b[5], b[6], b[7])), port))
}

fn pack(p: &Value, a: SocketAddr) {
    let mut b = [0u8; 28];
    b[2..4].copy_from_slice(&a.port().to_be_bytes());
    match a {
        SocketAddr::V4(a) => {
            b[0] = 4;
            b[4..8].copy_from_slice(&a.ip().octets());
        }
        SocketAddr::V6(a) => {
            b[0] = 6;
            b[4..20].copy_from_slice(&a.ip().octets());
            b[20..24].copy_from_slice(&a.flowinfo().to_be_bytes());
            b[24..28].copy_from_slice(&a.scope_id().to_be_bytes());
        }
    }
    write_bytes(p, &b);
}

fn write_bytes(p: &Value, b: &[u8]) {
    let vals: Vec<i128> = b.iter().map(|x| *x as i128).collect();
    write_values(p, &vals, Type::U8);
}

fn wait(us: i64) -> Option<Duration> {
    (us != 0).then(|| Duration::from_micros(us as u64))
}

fn micros(d: Option<Duration>) -> i64 {
    d.map_or(0, |d| d.as_micros() as i64)
}

/// The options of std/net.fl.
fn set(s: &Sock, option: i128, v: i64) -> std::io::Result<()> {
    match (option, s) {
        (1, s) => any!(s, x => x.set_nonblocking(v != 0)),
        (2, Sock::Stream(x)) => x.set_nodelay(v != 0),
        (3, s) => any!(s, x => x.set_ttl(v as u32)),
        (4, Sock::Udp(x)) => x.set_broadcast(v != 0),
        (5, Sock::Stream(x)) => x.set_read_timeout(wait(v)),
        (5, Sock::Udp(x)) => x.set_read_timeout(wait(v)),
        (6, Sock::Stream(x)) => x.set_write_timeout(wait(v)),
        (6, Sock::Udp(x)) => x.set_write_timeout(wait(v)),
        (8, Sock::Udp(x)) => x.set_multicast_loop_v4(v != 0),
        (9, Sock::Udp(x)) => x.set_multicast_ttl_v4(v as u32),
        (10, Sock::Udp(x)) => x.set_multicast_loop_v6(v != 0),
        _ => Err(unsupported()),
    }
}

fn get(s: &Sock, option: i128) -> std::io::Result<i64> {
    Ok(match (option, s) {
        (2, Sock::Stream(x)) => x.nodelay()? as i64,
        (3, s) => any!(s, x => x.ttl())? as i64,
        (4, Sock::Udp(x)) => x.broadcast()? as i64,
        (5, Sock::Stream(x)) => micros(x.read_timeout()?),
        (5, Sock::Udp(x)) => micros(x.read_timeout()?),
        (6, Sock::Stream(x)) => micros(x.write_timeout()?),
        (6, Sock::Udp(x)) => micros(x.write_timeout()?),
        (7, s) => any!(s, x => x.take_error())?.map_or(0, |e| code(&e)),
        (8, Sock::Udp(x)) => x.multicast_loop_v4()? as i64,
        (9, Sock::Udp(x)) => x.multicast_ttl_v4()? as i64,
        (10, Sock::Udp(x)) => x.multicast_loop_v6()? as i64,
        _ => return Err(unsupported()),
    })
}

/// Calls the network runtime function `name`, or `None` when there is none.
pub(super) fn net_fn(threads: &Threads, name: &str, args: &[Value]) -> Option<Value> {
    let r64 = |r: std::io::Result<i64>| int(r.unwrap_or_else(|e| -code(&e)), Type::I64);
    let r32 = |r: std::io::Result<()>| int(r.map(|_| 0).unwrap_or_else(|e| code(&e)), Type::I32);
    let at = |i: usize| num(&args[i]);
    // What waits in the output is shown before the program may wait for the network.
    let _ = std::io::stdout().flush();
    Some(match name {
        "flint_net_lookup" => {
            let host = String::from_utf8(read_bytes(&args[0], at(1) as usize)?).ok()?;
            match threads.away(|| (host.as_str(), 0u16).to_socket_addrs()) {
                Ok(list) => {
                    let h = new_handle();
                    table(&FOUND).insert(h, list);
                    int(h, Type::I64)
                }
                Err(e) => match e.raw_os_error() {
                    Some(c) => int(-(c as i64), Type::I64),
                    None => {
                        let text = e.to_string();
                        let text = text.strip_prefix("failed to lookup address information: ").unwrap_or(&text);
                        LOOKUP_ERROR.with(|t| *t.borrow_mut() = text.to_string());
                        int(0, Type::I64)
                    }
                },
            }
        }
        "flint_net_lookup_next" => {
            let next = table(&FOUND).get_mut(&(at(0) as i64)).and_then(|l| l.next());
            if let Some(a) = next {
                pack(&args[1], a);
            }
            int(next.is_some() as i64, Type::I32)
        }
        "flint_net_lookup_end" => {
            table(&FOUND).remove(&(at(0) as i64));
            Value::Void
        }
        "flint_net_lookup_error" => {
            let text = LOOKUP_ERROR.with(|t| t.borrow().clone());
            let mut end = text.len().min(at(1) as usize);
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            write_bytes(&args[0], &text.as_bytes()[..end]);
            int(end as i64, Type::I64)
        }
        "flint_net_connect" => {
            let a = unpack(&args[0])?;
            let us = at(1);
            let s = threads.away(|| match us {
                0 => TcpStream::connect(a),
                us => TcpStream::connect_timeout(&a, Duration::from_micros(us as u64)),
            });
            r64(s.map(|s| add(Sock::Stream(s))).map_err(|e| {
                // Rust's own error of a timeout has no number.
                if e.kind() == std::io::ErrorKind::TimedOut { system_error(10060, 60, 110) } else { e }
            }))
        }
        "flint_net_listen" => r64(TcpListener::bind(unpack(&args[0])?).map(|l| add(Sock::Listener(l)))),
        "flint_net_udp" => r64(UdpSocket::bind(unpack(&args[0])?).map(|u| add(Sock::Udp(u)))),
        "flint_net_accept" => {
            let r = with_socket(threads, &args[0], |s| match s {
                Sock::Listener(l) => l.accept(),
                _ => Err(unsupported()),
            });
            r64(r.map(|(s, a)| {
                pack(&args[1], a);
                add(Sock::Stream(s))
            }))
        }
        "flint_net_udp_connect" => {
            let a = unpack(&args[1])?;
            r32(with_socket(threads, &args[0], |s| match s {
                Sock::Udp(u) => u.connect(a),
                _ => Err(unsupported()),
            }))
        }
        "flint_net_recv" => {
            let mut buf = vec![0u8; at(2) as usize];
            let peek = at(3) != 0;
            let r = with_socket(threads, &args[0], |s| match s {
                Sock::Stream(s) if peek => s.peek(&mut buf),
                Sock::Stream(s) => (&*s).read(&mut buf),
                Sock::Udp(s) if peek => s.peek(&mut buf),
                Sock::Udp(s) => s.recv(&mut buf),
                Sock::Listener(_) => Err(unsupported()),
            });
            r64(r.map(|n| {
                write_bytes(&args[1], &buf[..n]);
                n as i64
            }))
        }
        "flint_net_send" => {
            let buf = read_bytes(&args[1], at(2) as usize)?;
            r64(with_socket(threads, &args[0], |s| match s {
                Sock::Stream(s) => (&*s).write(&buf),
                Sock::Udp(s) => s.send(&buf),
                Sock::Listener(_) => Err(unsupported()),
            })
            .map(|n| n as i64))
        }
        "flint_net_recv_from" => {
            let mut buf = vec![0u8; at(2) as usize];
            let peek = at(3) != 0;
            let r = with_socket(threads, &args[0], |s| match s {
                Sock::Udp(s) if peek => s.peek_from(&mut buf),
                Sock::Udp(s) => s.recv_from(&mut buf),
                _ => Err(unsupported()),
            });
            r64(r.map(|(n, a)| {
                write_bytes(&args[1], &buf[..n]);
                pack(&args[4], a);
                n as i64
            }))
        }
        "flint_net_send_to" => {
            let buf = read_bytes(&args[1], at(2) as usize)?;
            let a = unpack(&args[3])?;
            r64(with_socket(threads, &args[0], |s| match s {
                Sock::Udp(s) => s.send_to(&buf, a),
                _ => Err(unsupported()),
            })
            .map(|n| n as i64))
        }
        "flint_net_addr" => {
            let peer = at(1) != 0;
            let r = with_socket(threads, &args[0], |s| match s {
                Sock::Stream(s) if peer => s.peer_addr(),
                Sock::Udp(s) if peer => s.peer_addr(),
                Sock::Listener(_) if peer => Err(unsupported()),
                s => any!(s, x => x.local_addr()),
            });
            r32(r.map(|a| pack(&args[2], a)))
        }
        "flint_net_shutdown" => {
            let how = match at(1) {
                0 => Shutdown::Read,
                1 => Shutdown::Write,
                _ => Shutdown::Both,
            };
            r32(with_socket(threads, &args[0], |s| match s {
                Sock::Stream(s) => s.shutdown(how),
                _ => Err(unsupported()),
            }))
        }
        "flint_net_clone" => {
            let r = with_socket(threads, &args[0], |s| {
                Ok(match s {
                    Sock::Stream(s) => Sock::Stream(s.try_clone()?),
                    Sock::Listener(s) => Sock::Listener(s.try_clone()?),
                    Sock::Udp(s) => Sock::Udp(s.try_clone()?),
                })
            });
            r64(r.map(add))
        }
        "flint_net_close" => {
            table(&SOCKETS).remove(&(at(0) as i64));
            int(0, Type::I32)
        }
        "flint_net_set" => {
            let (option, v) = (at(1), at(2) as i64);
            r32(with_socket(threads, &args[0], |s| set(s, option, v)))
        }
        "flint_net_get" => {
            let option = at(1);
            r32(with_socket(threads, &args[0], |s| get(s, option)).map(|v| {
                write_values(&args[2], &[v as i128], Type::I64);
            }))
        }
        "flint_net_multicast" => {
            let join = at(1) != 0;
            let group = unpack(&args[2])?.ip();
            let iface = at(3) as u32;
            r32(with_socket(threads, &args[0], |s| match (s, group) {
                (Sock::Udp(s), IpAddr::V4(g)) if join => s.join_multicast_v4(&g, &Ipv4Addr::from(iface)),
                (Sock::Udp(s), IpAddr::V4(g)) => s.leave_multicast_v4(&g, &Ipv4Addr::from(iface)),
                (Sock::Udp(s), IpAddr::V6(g)) if join => s.join_multicast_v6(&g, iface),
                (Sock::Udp(s), IpAddr::V6(g)) => s.leave_multicast_v6(&g, iface),
                _ => Err(unsupported()),
            }))
        }
        _ => return None,
    })
}
