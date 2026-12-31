//! The runtime functions of `std::fs` and of the system clock in the
//! interpreter (`flint_fs_*`, `flint_time_system`). Native programs get the
//! same functions from the C runtime (`flint_rt.c` in native.rs). Paths and
//! data come as pointers to bytes of an array, results as numbers: >= 0, or
//! minus the system's error code.

use super::*;
use std::io::{Read, Seek, SeekFrom, Write};

thread_local! {
    static FILES: RefCell<HashMap<i64, std::fs::File>> = RefCell::new(HashMap::default());
    static DIRS: RefCell<HashMap<i64, std::fs::ReadDir>> = RefCell::new(HashMap::default());
    static NEXT: RefCell<i64> = const { RefCell::new(3) };
}

fn new_handle() -> i64 {
    NEXT.with(|n| {
        let mut n = n.borrow_mut();
        *n += 1;
        *n
    })
}

/// The system's error code of an error (`EINVAL` when there is none).
pub(super) fn code(e: &std::io::Error) -> i64 {
    e.raw_os_error().map(|c| c as i64).unwrap_or(if cfg!(windows) { 87 } else { 22 })
}

/// The array element a pointer points to: the array's slot, its path and the index.
fn target(p: &Value) -> Option<(Slot, Vec<usize>, usize)> {
    let Value::Ptr(Ptr::Var { slot, path, index, off, .. }) = deref(p.clone()) else { return None };
    let s = slot.upgrade()?;
    let i = index.unwrap_or(0) + off;
    Some((s, path, usize::try_from(i).ok()?))
}

/// `n` bytes from where `p` points.
pub(super) fn read_bytes(p: &Value, n: usize) -> Option<Vec<u8>> {
    if n == 0 {
        return Some(Vec::new());
    }
    let (s, path, i) = target(p)?;
    let data = s.borrow();
    let Value::Array(items) = at(&data, &path) else { return None };
    items.get(i..i + n)?.iter().map(|v| match v {
        Value::UInt(b, _) => Some(*b as u8),
        Value::Int(b, _) => Some(*b as u8),
        _ => None,
    }).collect()
}

/// Puts numbers of type `t` where `p` points (bytes, or `i64` results).
pub(super) fn write_values(p: &Value, vals: &[i128], t: Type) -> bool {
    if vals.is_empty() {
        return true;
    }
    let Some((s, path, i)) = target(p) else { return false };
    let mut data = s.borrow_mut();
    let place = at_mut(&mut data, &path);
    let make = |v: i128| if t.is_signed_int() { Value::Int(v, t.clone()) } else { Value::UInt(v as u128, t.clone()) };
    // a pointer to one number (`&mut kind`), not into an array
    if !matches!(place, Value::Array(_)) {
        if vals.len() != 1 || i != 0 {
            return false;
        }
        *place = make(vals[0]);
        return true;
    }
    let Value::Array(items) = place else { return false };
    if i + vals.len() > items.len() {
        return false;
    }
    for (k, v) in vals.iter().enumerate() {
        items[i + k] = make(*v);
    }
    true
}

/// The path given as bytes and their length.
fn path_arg(args: &[Value], i: usize) -> Option<std::path::PathBuf> {
    let n = num(&args[i + 1]) as usize;
    let b = read_bytes(&args[i], n)?;
    if b.contains(&0) {
        return None;
    }
    String::from_utf8(b).ok().map(std::path::PathBuf::from)
}

pub(super) fn num(v: &Value) -> i128 {
    match deref(v.clone()) {
        Value::Int(v, _) => v,
        Value::UInt(v, _) => v as i128,
        Value::Bool(b) => b as i128,
        _ => 0,
    }
}

pub(super) fn int(v: i64, t: Type) -> Value {
    Value::Int(v as i128, t)
}

/// [kind, length, seconds, nanoseconds + 2^32 * read-only] of a file.
fn stat_values(m: &std::fs::Metadata) -> [i128; 4] {
    let ft = m.file_type();
    let kind = if ft.is_symlink() { 2 } else if ft.is_dir() { 1 } else if ft.is_file() { 0 } else { 3 };
    let (secs, nanos) = m.modified().map(time_parts).unwrap_or((0, 0));
    let ro = if m.permissions().readonly() { 1i128 << 32 } else { 0 };
    [kind, m.len() as i128, secs as i128, nanos as i128 + ro]
}

/// The arguments of the program that runs in the interpreter, its file first.
pub static PROGRAM_ARGS: std::sync::Mutex<Vec<std::ffi::OsString>> = std::sync::Mutex::new(Vec::new());

/// Text of the system as UTF-8; what is not Unicode is not valid UTF-8 here either.
fn os_bytes(s: &std::ffi::OsStr) -> Vec<u8> {
    match s.to_str() {
        Some(t) => t.as_bytes().to_vec(),
        None => vec![0xFF],
    }
}

/// Puts `bytes` where `p` points if they fit into `cap`; their number.
fn answer(p: &Value, cap: i128, bytes: &[u8]) -> Value {
    if bytes.len() as i128 <= cap {
        let vals: Vec<i128> = bytes.iter().map(|x| *x as i128).collect();
        write_values(p, &vals, Type::U8);
    }
    int(bytes.len() as i64, Type::I64)
}

/// Seconds and nanoseconds since 1970-01-01 (also before it).
fn time_parts(t: std::time::SystemTime) -> (i64, i64) {
    match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos() as i64),
        Err(e) => {
            let d = e.duration();
            let (mut s, mut n) = (-(d.as_secs() as i64), -(d.subsec_nanos() as i64));
            if n < 0 {
                s -= 1;
                n += 1_000_000_000;
            }
            (s, n)
        }
    }
}

/// The kind of an error (the order of `std::io::ErrorKind` in std/io.fl).
fn kind_index(k: std::io::ErrorKind) -> i32 {
    use std::io::ErrorKind as K;
    match k {
        K::NotFound => 0,
        K::PermissionDenied => 1,
        K::AlreadyExists => 2,
        K::NotADirectory => 3,
        K::IsADirectory => 4,
        K::DirectoryNotEmpty => 5,
        K::ReadOnlyFilesystem => 6,
        K::StorageFull => 7,
        K::InvalidInput | K::InvalidFilename => 8,
        K::Interrupted => 12,
        K::Unsupported => 13,
        K::ConnectionRefused => 15,
        K::ConnectionReset => 16,
        K::HostUnreachable => 17,
        K::NetworkUnreachable => 18,
        K::ConnectionAborted => 19,
        K::NotConnected => 20,
        K::AddrInUse => 21,
        K::AddrNotAvailable => 22,
        K::NetworkDown => 23,
        K::BrokenPipe => 24,
        K::WouldBlock => 25,
        K::TimedOut => 26,
        _ => 14,
    }
}

impl Interpreter<'_> {
    /// Calls the file runtime function `name`, or `None` when there is none.
    pub(super) fn fs_fn(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        let ok32 = |r: std::io::Result<()>| int(r.map(|_| 0).unwrap_or_else(|e| code(&e)), Type::I32);
        Some(match name {
            "flint_os_windows" => int(cfg!(windows) as i64, Type::I32),
            "flint_time_system" => {
                let (s, n) = time_parts(std::time::SystemTime::now());
                write_values(&args[0], &[s as i128, n as i128], Type::I64);
                Value::Void
            }
            "flint_fs_open" => {
                let Some(p) = path_arg(args, 0) else { return Some(int(-code(&std::io::Error::from(std::io::ErrorKind::InvalidInput)), Type::I64)) };
                let f = num(&args[2]);
                let mut o = std::fs::OpenOptions::new();
                o.read(f & 1 != 0).write(f & 2 != 0).append(f & 4 != 0).truncate(f & 8 != 0).create(f & 16 != 0).create_new(f & 32 != 0);
                int(
                    match o.open(p) {
                        Ok(file) => {
                            let h = new_handle();
                            FILES.with(|t| t.borrow_mut().insert(h, file));
                            h
                        }
                        Err(e) => -code(&e),
                    },
                    Type::I64,
                )
            }
            "flint_fs_read" => {
                let (h, n) = (num(&args[0]) as i64, num(&args[2]) as usize);
                let mut buf = vec![0u8; n];
                let r = FILES.with(|t| t.borrow_mut().get_mut(&h).map(|f| f.read(&mut buf)));
                int(
                    match r {
                        Some(Ok(k)) => {
                            let vals: Vec<i128> = buf[..k].iter().map(|b| *b as i128).collect();
                            write_values(&args[1], &vals, Type::U8);
                            k as i64
                        }
                        Some(Err(e)) => -code(&e),
                        None => -9,
                    },
                    Type::I64,
                )
            }
            "flint_fs_write" => {
                let (h, n) = (num(&args[0]) as i64, num(&args[2]) as usize);
                let Some(buf) = read_bytes(&args[1], n) else { return Some(int(-14, Type::I64)) };
                let r = FILES.with(|t| t.borrow_mut().get_mut(&h).map(|f| f.write(&buf)));
                int(
                    match r {
                        Some(Ok(k)) => k as i64,
                        Some(Err(e)) => -code(&e),
                        None => -9,
                    },
                    Type::I64,
                )
            }
            "flint_fs_seek" => {
                let (h, off, w) = (num(&args[0]) as i64, num(&args[1]) as i64, num(&args[2]));
                let pos = match w {
                    0 => SeekFrom::Start(off as u64),
                    1 => SeekFrom::Current(off),
                    _ => SeekFrom::End(off),
                };
                let r = FILES.with(|t| t.borrow_mut().get_mut(&h).map(|f| f.seek(pos)));
                int(
                    match r {
                        Some(Ok(p)) => p as i64,
                        Some(Err(e)) => -code(&e),
                        None => -9,
                    },
                    Type::I64,
                )
            }
            "flint_fs_close" => {
                let h = num(&args[0]) as i64;
                FILES.with(|t| t.borrow_mut().remove(&h));
                int(0, Type::I32)
            }
            "flint_fs_sync" => {
                let h = num(&args[0]) as i64;
                ok32(FILES.with(|t| t.borrow_mut().get_mut(&h).map(|f| f.sync_all())).unwrap_or(Ok(())))
            }
            "flint_fs_set_len" => {
                let (h, n) = (num(&args[0]) as i64, num(&args[1]) as u64);
                ok32(FILES.with(|t| t.borrow_mut().get_mut(&h).map(|f| f.set_len(n))).unwrap_or(Ok(())))
            }
            "flint_fs_fstat" => {
                let h = num(&args[0]) as i64;
                match FILES.with(|t| t.borrow().get(&h).map(|f| f.metadata())) {
                    Some(Ok(m)) => {
                        write_values(&args[1], &stat_values(&m), Type::I64);
                        int(0, Type::I32)
                    }
                    Some(Err(e)) => int(code(&e), Type::I32),
                    None => int(9, Type::I32),
                }
            }
            "flint_fs_stat" => {
                let Some(p) = path_arg(args, 0) else { return Some(int(if cfg!(windows) { 123 } else { 22 }, Type::I32)) };
                let m = if num(&args[2]) != 0 { std::fs::metadata(p) } else { std::fs::symlink_metadata(p) };
                match m {
                    Ok(m) => {
                        write_values(&args[3], &stat_values(&m), Type::I64);
                        int(0, Type::I32)
                    }
                    Err(e) => int(code(&e), Type::I32),
                }
            }
            "flint_fs_mkdir" | "flint_fs_rmdir" | "flint_fs_unlink" => {
                let Some(p) = path_arg(args, 0) else { return Some(int(if cfg!(windows) { 123 } else { 22 }, Type::I32)) };
                ok32(match name {
                    "flint_fs_mkdir" => std::fs::create_dir(p),
                    "flint_fs_rmdir" => std::fs::remove_dir(p),
                    _ => std::fs::remove_file(p),
                })
            }
            "flint_fs_rename" => {
                let (Some(a), Some(b)) = (path_arg(args, 0), path_arg(args, 2)) else { return Some(int(if cfg!(windows) { 123 } else { 22 }, Type::I32)) };
                ok32(std::fs::rename(a, b))
            }
            "flint_fs_opendir" => {
                let Some(p) = path_arg(args, 0) else { return Some(int(-(if cfg!(windows) { 123 } else { 22 }), Type::I64)) };
                int(
                    match std::fs::read_dir(p) {
                        Ok(d) => {
                            let h = new_handle();
                            DIRS.with(|t| t.borrow_mut().insert(h, d));
                            h
                        }
                        Err(e) => -code(&e),
                    },
                    Type::I64,
                )
            }
            "flint_fs_readdir" => {
                let (h, cap) = (num(&args[0]) as i64, num(&args[2]) as usize);
                let next = DIRS.with(|t| t.borrow_mut().get_mut(&h).and_then(|d| d.next()));
                int(
                    match next {
                        None => 0,
                        Some(Err(e)) => -code(&e),
                        Some(Ok(e)) => {
                            let name = e.file_name().to_string_lossy().into_owned();
                            let kind = match e.file_type() {
                                Ok(t) if t.is_symlink() => 2,
                                Ok(t) if t.is_dir() => 1,
                                Ok(t) if t.is_file() => 0,
                                _ => 3,
                            };
                            if name.len() > cap {
                                -(if cfg!(windows) { 206 } else { 36 })
                            } else {
                                let vals: Vec<i128> = name.bytes().map(|b| b as i128).collect();
                                write_values(&args[1], &vals, Type::U8);
                                write_values(&args[3], &[kind], Type::I64);
                                name.len() as i64
                            }
                        }
                    },
                    Type::I64,
                )
            }
            "flint_fs_closedir" => {
                let h = num(&args[0]) as i64;
                DIRS.with(|t| t.borrow_mut().remove(&h));
                Value::Void
            }
            "flint_fs_kind" => int(kind_index(std::io::Error::from_raw_os_error(num(&args[0]) as i32).kind()) as i64, Type::I32),
            "flint_fs_error_text" => {
                let text = std::io::Error::from_raw_os_error(num(&args[0]) as i32).to_string();
                let text = match text.rfind(" (os error") {
                    Some(i) => text[..i].to_string(),
                    None => text,
                };
                let cap = num(&args[2]) as usize;
                let mut end = text.len().min(cap);
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                let b = &text.as_bytes()[..end];
                let vals: Vec<i128> = b.iter().map(|x| *x as i128).collect();
                write_values(&args[1], &vals, Type::U8);
                int(b.len() as i64, Type::I64)
            }
            "flint_env_arg" => {
                let list = PROGRAM_ARGS.lock().map(|a| a.clone()).unwrap_or_default();
                match list.get(num(&args[0]) as usize) {
                    Some(a) => answer(&args[1], num(&args[2]), &os_bytes(a)),
                    None => int(-1, Type::I64),
                }
            }
            "flint_env_var" => {
                let name = read_bytes(&args[0], num(&args[1]) as usize).unwrap_or_default();
                match std::env::var_os(String::from_utf8_lossy(&name).as_ref()) {
                    Some(v) => answer(&args[2], num(&args[3]), &os_bytes(&v)),
                    None => int(-1, Type::I64),
                }
            }
            "flint_env_all" => {
                let mut all = Vec::new();
                for (k, v) in std::env::vars_os() {
                    all.extend(os_bytes(&k));
                    all.push(b'=');
                    all.extend(os_bytes(&v));
                    all.push(0);
                }
                answer(&args[0], num(&args[1]), &all)
            }
            "flint_env_set" | "flint_env_remove" => {
                let text = |p: usize| String::from_utf8_lossy(&read_bytes(&args[p], num(&args[p + 1]) as usize).unwrap_or_default()).to_string();
                // SAFETY: the interpreter runs the program in one thread, and nothing else
                // of `flint` reads the environment while a program runs.
                unsafe {
                    if name == "flint_env_set" {
                        std::env::set_var(text(0), text(2));
                    } else {
                        std::env::remove_var(text(0));
                    }
                }
                int(0, Type::I32)
            }
            _ => return net_rt::net_fn(name, args),
        })
    }
}
