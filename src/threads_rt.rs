//! The threads of a program in the interpreter (`flint_thread_*`, `flint_capture_*`, and the
//! threads of `flint test --interp`). Native programs get the same functions from the C
//! runtime (`flint_rt.c` in native.rs).
//!
//! Every thread of the program is a thread of the system with an `Interpreter` of its own,
//! but only one runs at a time: the one whose turn it is (`Turn`). The turn goes on after
//! a number of statements, and while a thread waits (`Threads::away`). So the values, which
//! are counted by `Rc` and not by `Arc`, need no locks.
//!
//! What makes this sound: a value of the program is touched only by the thread that has the
//! turn, and taking the turn sees everything the threads before did (the locks in `Turn`).
//! When the program ends, the turn is never given on again: the threads that are left stay
//! where they are and touch nothing any more, not even the program they run.

use super::fs_rt::{num, write_values};
use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// After this many statements another thread gets its turn.
const TURN: u32 = 500;

/// What the program needs from the one who runs it.
#[derive(Clone, Copy)]
pub struct Host<'a> {
    /// Shows the message of a panic, or adds it to a text.
    pub report: &'a (dyn Fn(&Diag, Option<&mut Vec<u8>>) + Sync),
    /// An error in another thread than the first one ends the whole program; the text is
    /// what was captured there. When this returns, the program stands still for good.
    pub end: &'a (dyn Fn(&Diag, Vec<u8>) + Sync),
}

// ----- whose turn it is ------------------------------------------------------

/// A place where one thread waits for one message.
struct Spot<T> {
    message: Mutex<Option<T>>,
    came: Condvar,
}

impl<T> Spot<T> {
    fn new() -> Arc<Spot<T>> {
        Arc::new(Spot { message: Mutex::new(None), came: Condvar::new() })
    }

    fn send(&self, m: T) {
        *self.message.lock().unwrap() = Some(m);
        self.came.notify_one();
    }

    /// Waits for the message, at most until `end`.
    fn wait(&self, end: Option<Instant>) -> Option<T> {
        let mut m = self.message.lock().unwrap();
        while m.is_none() {
            m = match end {
                None => self.came.wait(m).unwrap(),
                Some(end) => match end.checked_duration_since(Instant::now()) {
                    Some(left) if !left.is_zero() => self.came.wait_timeout(m, left).unwrap().0,
                    _ => break,
                },
            };
        }
        m.take()
    }
}

/// The turn: a lock that goes to the threads in the order they asked for it.
struct Turn {
    /// Whether a thread has it, and those that wait for it.
    queue: Mutex<(bool, VecDeque<Arc<Spot<()>>>)>,
    wanted: AtomicUsize,
}

impl Turn {
    fn take(&self) {
        let spot = {
            let mut q = self.queue.lock().unwrap();
            if !q.0 {
                q.0 = true;
                return;
            }
            let spot = Spot::new();
            q.1.push_back(spot.clone());
            self.wanted.store(q.1.len(), Relaxed);
            spot
        };
        spot.wait(None);
    }

    fn give(&self) {
        let mut q = self.queue.lock().unwrap();
        match q.1.pop_front() {
            // (it stays taken: the next one has it now)
            Some(next) => next.send(()),
            None => q.0 = false,
        }
        self.wanted.store(q.1.len(), Relaxed);
    }
}

// ----- the threads of one program --------------------------------------------

/// What a thread waits for.
#[derive(PartialEq, Clone)]
enum Event {
    /// `flint_thread_wake` with this place: the address of the slot, and the path in it.
    Wake(usize, Vec<usize>),
    /// The end of a thread.
    End(u64),
}

struct Waiting {
    event: Event,
    /// Without a limit of time.
    forever: bool,
    spot: Arc<Spot<Woken>>,
}

#[derive(PartialEq)]
enum Woken {
    Yes,
    /// The time ran out.
    Late,
    /// Every thread waits, so nobody can end this.
    Never,
}

/// A handle of `flint_thread_spawn` that was not given back yet.
#[derive(Default)]
struct Handle {
    ended: bool,
    detached: bool,
}

struct State {
    /// Threads that run or wait.
    live: usize,
    /// Those of them that wait without a limit of time.
    asleep: usize,
    waiting: Vec<Waiting>,
    handles: HashMap<u64, Handle>,
    next: u64,
    captures: HashMap<u64, Capture>,
}

pub(super) struct Threads {
    turn: Arc<Turn>,
    state: RefCell<State>,
}

impl Threads {
    /// A program with one thread, whose turn it is.
    pub fn new() -> Threads {
        Threads {
            turn: Arc::new(Turn { queue: Mutex::new((true, VecDeque::new())), wanted: AtomicUsize::new(0) }),
            state: RefCell::new(State { live: 1, asleep: 0, waiting: Vec::new(), handles: HashMap::default(), next: 2, captures: HashMap::default() }),
        }
    }

    /// Whether no other thread runs.
    pub fn alone(&self) -> bool {
        self.state.borrow().live == 1
    }

    /// Does something that may take long; the other threads run meanwhile. (`f` cannot
    /// touch values of the program: they are not `Send`.)
    pub fn away<R: Send>(&self, f: impl FnOnce() -> R + Send) -> R {
        self.turn.give();
        let r = f();
        self.turn.take();
        r
    }

    fn wait(&self, event: Event, limit: Option<Duration>) -> Woken {
        let spot = Spot::new();
        {
            let mut s = self.state.borrow_mut();
            if limit.is_none() {
                if s.asleep + 1 == s.live {
                    return Woken::Never;
                }
                s.asleep += 1;
            }
            s.waiting.push(Waiting { event, forever: limit.is_none(), spot: spot.clone() });
        }
        // (a limit beyond the clock is none)
        let end = limit.and_then(|d| Instant::now().checked_add(d));
        let came = self.away(|| spot.wait(end));
        // It may have come after the time ran out, before this thread got its turn.
        let came = came.or_else(|| spot.message.lock().unwrap().take());
        came.unwrap_or_else(|| {
            self.state.borrow_mut().waiting.retain(|w| !Arc::ptr_eq(&w.spot, &spot));
            Woken::Late
        })
    }

    fn wake(&self, event: &Event, all: bool) {
        while let Some(i) = { let s = self.state.borrow(); s.waiting.iter().position(|w| w.event == *event) } {
            self.wake_one(i, Woken::Yes);
            if !all {
                break;
            }
        }
    }

    fn wake_one(&self, i: usize, how: Woken) {
        let mut s = self.state.borrow_mut();
        let w = s.waiting.remove(i);
        s.asleep -= w.forever as usize;
        w.spot.send(how);
    }

    /// Another thread will start; its number.
    fn add(&self) -> u64 {
        let mut s = self.state.borrow_mut();
        let id = s.next;
        s.next += 1;
        s.live += 1;
        s.handles.insert(id, Handle::default());
        id
    }

    /// The thread ended (or could not start).
    fn ended(&self, id: u64) {
        {
            let mut s = self.state.borrow_mut();
            s.live -= 1;
            if let Some(h) = s.handles.get_mut(&id) {
                h.ended = true;
                if h.detached {
                    s.handles.remove(&id);
                }
            }
        }
        self.wake(&Event::End(id), true);
        // When all the others wait, one of them hears that it is for ever.
        let stuck = {
            let s = self.state.borrow();
            let find = |join: bool| s.waiting.iter().position(|w| w.forever && matches!(w.event, Event::End(_)) == join);
            (s.live > 0 && s.asleep == s.live).then(|| find(false).or_else(|| find(true))).flatten()
        };
        if let Some(i) = stuck {
            self.wake_one(i, Woken::Never);
        }
    }

    /// Waits for the end of a thread; `false`: that would be for ever.
    fn join(&self, id: u64) -> bool {
        while self.state.borrow().handles.get(&id).is_some_and(|h| !h.ended) {
            if self.wait(Event::End(id), None) == Woken::Never {
                return false;
            }
        }
        self.state.borrow_mut().handles.remove(&id);
        true
    }
}

/// Where the text of a thread goes instead of the output: the number of the capture (what
/// the program has as its address), and the text.
#[derive(Clone)]
pub(super) struct Capture {
    id: u64,
    text: Rc<RefCell<Vec<u8>>>,
}

/// Values for a new thread. SAFETY: the one who makes it has the turn, and the new thread
/// opens it only when it has the turn.
struct Parcel<T>(T);
unsafe impl<T> Send for Parcel<T> {}

impl<T> Parcel<T> {
    fn open(self) -> T {
        self.0
    }
}

/// A new thread of the program, and what it does.
struct Start<'a> {
    it: Interpreter<'a>,
    job: Job<'a>,
}

enum Job<'a> {
    /// `flint_thread_spawn(f, arg)`
    Call(FnRef, Value),
    /// Tests of `flint test`, as long as there are some.
    Tests(Rc<Tests<'a>>),
}

impl<'a> Interpreter<'a> {
    /// Called for every statement: gives the turn on when it is time.
    #[inline]
    pub(super) fn tick(&mut self) {
        self.ticks += 1;
        if self.ticks >= TURN {
            self.ticks = 0;
            if self.threads.turn.wanted.load(Relaxed) > 0 {
                self.threads.away(|| ());
            }
        }
    }

    /// Shows a panic that the program catches.
    pub(super) fn report(&self, d: &Diag) {
        if let Some(host) = &self.host {
            match &self.capture {
                Some(c) => (host.report)(d, Some(&mut c.text.borrow_mut())),
                None => (host.report)(d, None),
            }
        }
    }

    /// Writes a text of the program to the standard output or error, or into the capture.
    pub(super) fn write_out(&self, text: &str, to_err: bool) {
        match &self.capture {
            Some(c) => c.text.borrow_mut().extend_from_slice(text.as_bytes()),
            None if to_err => eprint!("{text}"),
            None => print!("{text}"),
        }
    }

    /// An error in this thread ends the whole program. The turn stays here, so nothing of
    /// the program runs any more.
    fn end_program(&self, d: &Diag) -> ! {
        rt::stop_terminal();
        match &self.host {
            Some(host) => (host.end)(d, self.capture.as_ref().map(|c| c.text.take()).unwrap_or_default()),
            None => {
                eprintln!("runtime error: {}", d.msg);
                std::process::exit(1);
            }
        }
        loop {
            std::thread::park();
        }
    }

    /// An interpreter for another thread of the same program.
    fn another(&self, thread: u64) -> Interpreter<'a> {
        Interpreter {
            funcs: self.funcs.clone(),
            lambdas: self.lambdas.clone(),
            struct_fields: self.struct_fields.clone(),
            copy_structs: self.copy_structs.clone(),
            enums: self.enums.clone(),
            receivers: self.receivers.clone(),
            info: self.info,
            scopes: Vec::new(),
            heap: self.heap.clone(),
            temps: Vec::new(),
            drop_types: self.drop_types.clone(),
            no_drop: self.no_drop.clone(),
            clone_types: self.clone_types.clone(),
            own_receivers: self.own_receivers.clone(),
            trait_params: self.trait_params.clone(),
            depth: 0,
            propagating: None,
            jump: None,
            arm_value: None,
            ended: false,
            panicking: false,
            host: self.host,
            dollars: Vec::new(),
            globals: self.globals.clone(),
            genv: vec![HashMap::default()],
            default_env: self.default_env.clone(),
            more_types: self.more_types.clone(),
            packs: vec![None],
            pack_type: vec![None],
            next_env: None,
            next_captures: Vec::new(),
            failed: self.failed.clone(),
            global_args: None,
            program: self.program,
            has_traits: self.has_traits.clone(),
            known_sizes: self.known_sizes.clone(),
            pack_item: None,
            known: Vec::new(),
            lacks: None,
            sizes: std::cell::OnceCell::new(),
            threads: self.threads.clone(),
            thread,
            ticks: 0,
            // (as in the C runtime: it writes where the thread that starts it does)
            capture: self.capture.clone(),
        }
    }

    /// Starts a thread; its number, or `None` when the system cannot start one.
    fn start(&self, job: Job<'a>) -> Option<u64> {
        let id = self.threads.add();
        let start = Start { it: self.another(id), job };
        // SAFETY: only the lifetime changes. The program outlives the last turn, and
        // without a turn the thread touches nothing (see the top of this file).
        let parcel = Parcel(unsafe { std::mem::transmute::<Start<'a>, Start<'static>>(start) });
        let turn = self.threads.turn.clone();
        let run = move || {
            turn.take();
            guard(|| {
                let Start { mut it, job } = parcel.open();
                it.run_job(job);
                let threads = it.threads.clone();
                drop(it);
                threads.ended(id);
            });
            turn.give();
        };
        match std::thread::Builder::new().stack_size(crate::INTERPRETER_STACK).spawn(run) {
            Ok(_) => Some(id),
            Err(_) => {
                self.threads.ended(id);
                self.threads.state.borrow_mut().handles.remove(&id);
                None
            }
        }
    }

    fn run_job(&mut self, job: Job<'a>) {
        match job {
            Job::Call(target, arg) => {
                let f = self.func_of(&target);
                if let Err(mut e) = self.call_func(f, None, vec![arg], &f.name.1) {
                    if !self.ended {
                        e.help("a panic cannot leave an `extern \"C\"` function, so it ends the whole program");
                    }
                    self.end_program(&e);
                }
            }
            Job::Tests(tests) => self.run_some(&tests),
        }
    }

    /// The runtime functions of threads; `None`: it is another function.
    pub(super) fn thread_fn(&mut self, name: &str, args: &[Value], span: &Span) -> RResult<Option<Value>> {
        let address = |c: Option<&Capture>| Value::Ptr(Ptr::Addr(c.map_or(0, |c| c.id as u128), 1));
        let capture = |i: usize| match deref(args[i].clone()) {
            Value::Ptr(Ptr::Addr(a, _)) => self.threads.state.borrow().captures.get(&(a as u64)).cloned(),
            _ => None,
        };
        let forever = || {
            let mut d = runtime_error(span, "the program would wait forever (a deadlock): no other thread can end this waiting");
            d.help("every thread of the program waits, or has ended; a native program would hang here");
            d
        };
        Ok(Some(match name {
            "flint_thread_spawn" => {
                let (Value::Func(f), arg) = (deref(args[0].clone()), deref(args[1].clone())) else { unreachable!("checker guarantees a function") };
                Value::UInt(self.start(Job::Call(f, arg)).unwrap_or(0) as u128, Type::U64)
            }
            "flint_thread_join" => {
                if !self.threads.join(num(&args[0]) as u64) {
                    return Err(forever());
                }
                Value::Void
            }
            "flint_thread_detach" => {
                let id = num(&args[0]) as u64;
                let mut s = self.threads.state.borrow_mut();
                match s.handles.get_mut(&id) {
                    Some(h) if !h.ended => h.detached = true,
                    _ => drop(s.handles.remove(&id)),
                }
                Value::Void
            }
            "flint_thread_yield" => {
                self.ticks = 0;
                self.threads.away(std::thread::yield_now);
                Value::Void
            }
            "flint_thread_id" => Value::UInt(self.thread as u128, Type::U64),
            "flint_thread_panicking" => Value::Bool(self.panicking),
            "flint_thread_wait" => {
                let (s, path) = self.ptr_target(args[0].clone(), span)?;
                let (expected, ms) = (num(&args[1]), num(&args[2]));
                if heap::int(deref(at(&s.borrow(), &path).clone())) != expected {
                    return Ok(Some(Value::Bool(true)));
                }
                let event = Event::Wake(Rc::as_ptr(&s) as usize, path);
                drop(s);
                match self.threads.wait(event, (ms >= 0).then(|| Duration::from_millis(ms as u64))) {
                    Woken::Yes => Value::Bool(true),
                    Woken::Late => Value::Bool(false),
                    Woken::Never => return Err(forever()),
                }
            }
            "flint_thread_wake" => {
                let (s, path) = self.ptr_target(args[0].clone(), span)?;
                self.threads.wake(&Event::Wake(Rc::as_ptr(&s) as usize, path), num(&args[1]) != 0);
                Value::Void
            }
            "flint_capture_new" => {
                let mut s = self.threads.state.borrow_mut();
                // (an address like any other, never 0)
                let c = Capture { id: s.next * 16, text: Rc::default() };
                s.next += 1;
                s.captures.insert(c.id, c.clone());
                address(Some(&c))
            }
            "flint_capture_set" => {
                let new = capture(0);
                let before = std::mem::replace(&mut self.capture, new);
                address(before.as_ref().filter(|c| c.id != 0))
            }
            "flint_capture_text" => {
                let Some(c) = capture(0) else { return Ok(Some(Value::Int(0, Type::I64))) };
                let text = c.text.borrow();
                let n = text.len().min(num(&args[2]).max(0) as usize);
                write_values(&args[1], &text[..n].iter().map(|b| *b as i128).collect::<Vec<_>>(), Type::U8);
                Value::Int(text.len() as i128, Type::I64)
            }
            "flint_capture_free" => {
                if let Some(c) = capture(0) {
                    self.threads.state.borrow_mut().captures.remove(&c.id);
                }
                Value::Void
            }
            _ => return Ok(None),
        }))
    }
}

/// A mistake in the interpreter itself, in a thread nobody joins: the turn would never
/// come back, so `flint` ends.
fn guard(f: impl FnOnce()) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err() {
        eprintln!("internal error: the interpreter crashed");
        std::process::exit(101);
    }
}

// ----- `flint test --interp` -------------------------------------------------

pub enum TestEvent {
    Start(usize),
    /// How it ended, with its exit code or the panic, and what it printed.
    Done(usize, Result<i32, Diag>, Vec<u8>),
    /// This error ended the program, and what was printed before it.
    Lost(Diag, Vec<u8>),
}

struct Tests<'a> {
    names: &'a [String],
    next: AtomicUsize,
    /// Whether what they print is captured.
    hide: bool,
    on: &'a (dyn Fn(TestEvent) + Sync),
}

/// Runs the functions in one program, `threads` at once, so they share its `static`s (as in
/// the native program). An event tells how each of them started and ended.
#[allow(clippy::too_many_arguments)]
pub fn run_tests(program: &Program, info: &Info, options: HeapOptions, names: &[String], threads: usize, hide: bool, report: &(dyn Fn(&Diag, Option<&mut Vec<u8>>) + Sync), on: &mut dyn FnMut(TestEvent)) {
    let (send, events) = std::sync::mpsc::channel::<Option<TestEvent>>();
    let tell = |e: TestEvent| drop(send.send(Some(e)));
    let end = |d: &Diag, text: Vec<u8>| tell(TestEvent::Lost(d.clone(), text));
    let host = Host { report, end: &end };
    let first = || {
        guard(|| match interpreter(program, info, options, false) {
            Err(d) => tell(TestEvent::Lost(d, Vec::new())),
            Ok(mut it) => {
                it.host = Some(host);
                let tests = Rc::new(Tests { names, next: AtomicUsize::new(0), hide, on: &tell });
                let more: Vec<u64> = (1..threads.min(names.len())).map_while(|_| it.start(Job::Tests(tests.clone()))).collect();
                it.run_some(&tests);
                for id in more {
                    it.threads.join(id);
                }
            }
        });
        let _ = send.send(None);
    };
    // SAFETY: only the lifetime changes. This function returns when the thread is done, or
    // after `Lost`: then the turn is never given on, and no thread touches anything of this.
    let first: Box<dyn FnOnce() + Send> = Box::new(first);
    let first = unsafe { std::mem::transmute::<Box<dyn FnOnce() + Send + '_>, Box<dyn FnOnce() + Send + 'static>>(first) };
    let thread = std::thread::Builder::new().stack_size(crate::INTERPRETER_STACK).spawn(first).expect("failed to start the interpreter thread");
    while let Ok(Some(e)) = events.recv() {
        let lost = matches!(e, TestEvent::Lost(..));
        on(e);
        if lost {
            return;
        }
    }
    let _ = thread.join();
}

impl Interpreter<'_> {
    fn run_some(&mut self, tests: &Tests) {
        loop {
            let k = tests.next.fetch_add(1, Relaxed);
            let Some(name) = tests.names.get(k) else { return };
            let f = self.funcs[name.as_str()];
            (tests.on)(TestEvent::Start(k));
            self.capture = tests.hide.then(|| Capture { id: 0, text: Rc::default() });
            let state = self.state();
            let result = match self.call_func(f, None, Vec::new(), &f.name.1) {
                Ok(Value::Int(code, _)) => Ok(code as i32),
                Ok(_) => Ok(0),
                Err(e) if self.ended => self.end_program(&e),
                Err(e) => {
                    self.go_on(state);
                    self.report(&e);
                    Err(e)
                }
            };
            rt::stop_terminal();
            let text = self.capture.take().map(|c| c.text.take()).unwrap_or_default();
            (tests.on)(TestEvent::Done(k, result, text));
        }
    }
}
