//! Schedulers, tasks and scopes.
//!
//! One thread per scheduler, and a task stays on the one it started on. Everything a scheduler owns is
//! touched only by its thread; other threads reach it through `Remote`. A wait may end without its
//! reason having come, so each wait checks again in a loop.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::arch;
use crate::net::Source;
use crate::poll::{Poller, Waker};
use crate::stack::{self, Pool, Shape};

/// The stack of the first task, and of tasks whose need nobody knows.
const ROOMY: Shape = Shape { bytes: 256 * 1024, guard: true };
/// Tasks run between two looks at the poller.
const TURN: usize = 64;
/// Operations that didn't have to wait, before a task lets others run. tokio's number.
const BUDGET: u32 = 128;
/// Where the closures and tasks at the tops of stacks move, in steps of 128 bytes: without it they all
/// share the same few sets of the caches.
const COLORS: usize = 16;

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub schedulers: usize,
    pub stack: Shape,
    pub color: bool,
    /// Record how deep stacks go. Touches every page of every stack.
    pub paint: bool,
}

/// The wait didn't happen, because the task's scope was cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

pub(crate) type TaskPtr = *mut Task;

#[derive(Clone, Copy, PartialEq)]
enum State {
    Ready,
    Running,
    Parked,
    Done,
}

/// At the top of its own stack, with the closure below it. So a task takes no other memory.
pub(crate) struct Task {
    sp: *mut u8,
    top: *mut u8,
    scope: *const Inner,
    slot: u32,
    roomy: bool,
    state: State,
}

/// Names a task from another thread. A slot that was used again has another `generation`.
#[derive(Clone, Copy)]
struct TaskRef {
    sched: u32,
    slot: u32,
    generation: u32,
}

struct Slot {
    generation: u32,
    task: TaskPtr,
}

type Start = Box<dyn FnOnce() + Send>;

enum Message {
    Spawn(Start, *const Inner),
    Wake(TaskRef),
    /// Wake every task of this scope, so that it sees the flag.
    Cancel(u64),
    Stop,
}

// SAFETY: a scope outlives its tasks, and it counts this one from before the message was sent.
unsafe impl Send for Message {}

struct Remote {
    inbox: Mutex<Vec<Message>>,
    mail: AtomicBool,
    waker: Waker,
}

struct Shared {
    remotes: Vec<Remote>,
    next: AtomicUsize,
    deepest: AtomicUsize,
}

impl Shared {
    fn send(&self, to: usize, message: Message) {
        let remote = &self.remotes[to];
        remote.inbox.lock().expect("no panic holds it").push(message);
        if !remote.mail.swap(true, Ordering::AcqRel) {
            remote.waker.wake();
        }
    }
}

pub(crate) struct Sched {
    index: usize,
    config: Config,
    shared: Arc<Shared>,
    pub(crate) poller: Poller,
    ready: RefCell<VecDeque<TaskPtr>>,
    slots: RefCell<Vec<Slot>>,
    vacant: RefCell<Vec<u32>>,
    stacks: RefCell<Pool>,
    roomy: RefCell<Pool>,
    /// The scheduler's own context, while a task runs.
    home: Cell<*mut u8>,
    current: Cell<TaskPtr>,
    budget: Cell<u32>,
    color: Cell<usize>,
    stopping: Cell<bool>,
}

thread_local! {
    static SCHED: Cell<*const Sched> = const { Cell::new(std::ptr::null()) };
}

pub(crate) fn with<T>(f: impl FnOnce(&Sched) -> T) -> T {
    let sched = SCHED.get();
    assert!(!sched.is_null(), "called outside a task");
    // SAFETY: set for as long as the scheduler runs, on its own thread.
    f(unsafe { &*sched })
}

/// Runs `main` as the first task, and returns when it, and so every task, has ended. The number is how
/// deep the deepest stack went, with `paint`.
pub fn run<T: Send>(config: Config, main: impl FnOnce() -> T + Send) -> (T, usize) {
    let pollers: Vec<_> = (0..config.schedulers).map(|_| Poller::new().expect("a poller")).collect();
    let remote = |p: &Poller| Remote { inbox: Mutex::default(), mail: AtomicBool::new(false), waker: p.waker() };
    let remotes = pollers.iter().map(remote).collect();
    let shared = Arc::new(Shared { remotes, next: AtomicUsize::new(0), deepest: AtomicUsize::new(0) });
    let mut result = None;
    let place = &mut result;
    let mut main = Some(|| {
        *place = Some(main());
        with(|s| (0..s.config.schedulers).for_each(|i| s.shared.send(i, Message::Stop)));
    });
    std::thread::scope(|threads| {
        for (index, poller) in pollers.into_iter().enumerate() {
            let main = if index == 0 { main.take() } else { None };
            let shared = Arc::clone(&shared);
            threads.spawn(move || {
                let sched = Sched::new(index, config, shared, poller);
                SCHED.set(&raw const sched);
                if let Some(main) = main {
                    // SAFETY: `run` returns only after every scheduler stopped, so `main`'s borrows live.
                    unsafe { sched.start(main, std::ptr::null(), true) };
                }
                sched.turn_until_stopped();
                SCHED.set(std::ptr::null());
            });
        }
    });
    drop(main);
    let deepest = shared.deepest.load(Ordering::Relaxed);
    (result.expect("main ran"), deepest)
}

impl Sched {
    fn new(index: usize, config: Config, shared: Arc<Shared>, poller: Poller) -> Self {
        Self {
            index,
            config,
            shared,
            poller,
            ready: RefCell::default(),
            slots: RefCell::default(),
            vacant: RefCell::default(),
            stacks: RefCell::new(Pool::new(config.stack)),
            roomy: RefCell::new(Pool::new(ROOMY)),
            home: Cell::new(std::ptr::null_mut()),
            current: Cell::new(std::ptr::null_mut()),
            budget: Cell::new(0),
            color: Cell::new(0),
            stopping: Cell::new(false),
        }
    }

    fn turn_until_stopped(&self) {
        loop {
            if self.shared.remotes[self.index].mail.swap(false, Ordering::AcqRel) {
                self.read_mail();
            }
            for _ in 0..TURN {
                let Some(task) = self.ready.borrow_mut().pop_front() else { break };
                self.resume(task);
            }
            let idle = self.ready.borrow().is_empty();
            if idle && self.stopping.get() {
                break;
            }
            let timeout = if idle { None } else { Some(Duration::ZERO) };
            // SAFETY: a token is the address of a `Source` whose socket is open. Only tasks close sockets, and
            // none runs between the system's answer and the last call of this closure.
            self.poller.wait(timeout, |event| unsafe { &*(event.token as *const Source) }.on(&event)).expect("the poller works");
        }
        assert!(self.slots.borrow().iter().all(|s| s.task.is_null()), "scopes leave no task behind");
    }

    fn read_mail(&self) {
        let mail = std::mem::take(&mut *self.shared.remotes[self.index].inbox.lock().expect("no panic holds it"));
        for message in mail {
            match message {
                // SAFETY: the scope waits for the task, which it has already counted.
                Message::Spawn(start, scope) => unsafe { self.start(start, scope, false) },
                Message::Wake(task) => self.wake(task),
                Message::Cancel(id) => {
                    for slot in self.slots.borrow().iter().filter(|s| !s.task.is_null()) {
                        // SAFETY: a task in a slot is alive, and so is its scope.
                        if unsafe { (*slot.task).scope.as_ref() }.is_some_and(|scope| scope.id == id) {
                            self.make_ready(slot.task);
                        }
                    }
                }
                Message::Stop => self.stopping.set(true),
            }
        }
    }

    /// Makes a task and lets it wait for its turn.
    ///
    /// # Safety
    /// What `f` borrows, and `scope` unless it is null, must outlive the task.
    unsafe fn start<F: FnOnce()>(&self, f: F, scope: *const Inner, roomy: bool) {
        const { assert!(align_of::<F>() <= 16) };
        let mut stacks = if roomy { &self.roomy } else { &self.stacks }.borrow_mut();
        let (top, bytes) = (stacks.take(), stacks.shape().bytes);
        drop(stacks);
        if self.config.paint && !roomy {
            // SAFETY: a stack from the pool is unused.
            unsafe { stack::paint(top, bytes) };
        }
        let color = if self.config.color { self.color.replace((self.color.get() + 1) % COLORS) * 128 } else { 0 };
        let task_at = color + size_of::<Task>().next_multiple_of(16);
        let closure_at = task_at + size_of::<F>().next_multiple_of(16);
        assert!(closure_at + arch::SAVED < bytes, "a closure of {} bytes on a stack of {bytes}", size_of::<F>());
        let slot = self.vacant.borrow_mut().pop().unwrap_or_else(|| {
            let mut slots = self.slots.borrow_mut();
            slots.push(Slot { generation: 0, task: std::ptr::null_mut() });
            u32::try_from(slots.len() - 1).expect("fewer than 4 billion tasks")
        });
        // SAFETY: the assertion says that all of it fits. Both places are aligned to 16.
        unsafe {
            let task = top.sub(task_at).cast::<Task>();
            let closure = top.sub(closure_at);
            closure.cast::<F>().write(f);
            let sp = arch::prepare(closure, body::<F>, closure);
            task.write(Task { sp, top, scope, slot, roomy, state: State::Ready });
            self.slots.borrow_mut()[slot as usize].task = task;
            self.ready.borrow_mut().push_back(task);
        }
    }

    fn resume(&self, task: TaskPtr) {
        self.current.set(task);
        self.budget.set(BUDGET);
        // SAFETY: a task in the ready list is alive and parked by `switch` or `prepare`. No `RefCell` of the
        // scheduler is borrowed here, so the task may use them all.
        unsafe {
            (*task).state = State::Running;
            arch::switch(self.home.as_ptr(), (*task).sp);
            if (*task).state == State::Done {
                self.end(task);
            }
        }
    }

    /// Leaves the running task with `state`, and returns when it is resumed.
    fn leave(&self, state: State) {
        let task = self.current.get();
        if state == State::Ready {
            self.ready.borrow_mut().push_back(task);
        }
        // SAFETY: called on the task's stack, and `home` is the scheduler parked in `resume`.
        unsafe {
            (*task).state = state;
            arch::switch(&raw mut (*task).sp, self.home.get());
        }
    }

    /// On the scheduler's stack, so the task's can be used again. The scope is told last: from then on what
    /// the task borrowed may be gone.
    ///
    /// # Safety
    /// `task` must be done, and not used after.
    unsafe fn end(&self, task: TaskPtr) {
        // SAFETY: its memory stays mapped, and nothing uses it before `give`.
        let Task { top, scope, slot, roomy, .. } = unsafe { task.read() };
        if self.config.paint && !roomy {
            // SAFETY: the task is done.
            let depth = unsafe { stack::depth(top, self.config.stack.bytes) };
            self.shared.deepest.fetch_max(depth, Ordering::Relaxed);
        }
        {
            let slot = &mut self.slots.borrow_mut()[slot as usize];
            slot.task = std::ptr::null_mut();
            slot.generation = slot.generation.wrapping_add(1);
        }
        self.vacant.borrow_mut().push(slot);
        if roomy { &self.roomy } else { &self.stacks }.borrow_mut().give(top);
        // SAFETY: the scope waits until its count is 0, and its owner is copied before that.
        if let Some(scope) = unsafe { scope.as_ref() } {
            let owner = scope.owner;
            if scope.running.fetch_sub(1, Ordering::AcqRel) == 1 {
                self.wake(owner);
            }
        }
    }

    fn wake(&self, task: TaskRef) {
        if task.sched as usize != self.index {
            return self.shared.send(task.sched as usize, Message::Wake(task));
        }
        let slots = self.slots.borrow();
        let slot = &slots[task.slot as usize];
        if slot.generation == task.generation {
            self.make_ready(slot.task);
        }
    }

    /// Does nothing to a task that isn't parked: it looks at its reason again before it parks.
    fn make_ready(&self, task: TaskPtr) {
        // SAFETY: callers pass a task that is alive, on its own scheduler.
        unsafe {
            if (*task).state == State::Parked {
                (*task).state = State::Ready;
                self.ready.borrow_mut().push_back(task);
            }
        }
    }

    fn myself(&self) -> TaskRef {
        // SAFETY: a task is running, so it is alive.
        let slot = unsafe { (*self.current.get()).slot };
        let generation = self.slots.borrow()[slot as usize].generation;
        TaskRef { sched: u32::try_from(self.index).expect("a few schedulers"), slot, generation }
    }

    fn cancelled(&self) -> bool {
        // SAFETY: the running task's scope outlives it.
        unsafe { (*self.current.get()).scope.as_ref() }.is_some_and(|s| s.cancelled.load(Ordering::Acquire))
    }
}

/// A task's outermost function. A panic can't leave it: that ends the program.
unsafe extern "C" fn body<F: FnOnce()>(closure: *mut u8) -> ! {
    // SAFETY: `start` wrote it there for this one call. It is moved out, so it is dropped before the task ends.
    let task = unsafe { closure.cast::<F>().read() };
    task();
    with(|s| s.leave(State::Done));
    unreachable!("a task that is done isn't resumed")
}

pub(crate) fn wake_local(task: TaskPtr) {
    with(|s| s.make_ready(task));
}

pub(crate) fn current() -> TaskPtr {
    with(|s| s.current.get())
}

/// Waits until something wakes the task, or its scope is cancelled.
pub(crate) fn park() -> Result<(), Cancelled> {
    checkpoint()?;
    with(|s| s.leave(State::Parked));
    checkpoint()
}

/// Counts an operation that didn't wait, and lets others run after `BUDGET` of them.
pub(crate) fn spend() -> Result<(), Cancelled> {
    with(|s| match s.budget.get() {
        0 => s.leave(State::Ready),
        left => s.budget.set(left - 1),
    });
    checkpoint()
}

/// Lets every other ready task run first.
pub fn yield_now() {
    with(|s| s.leave(State::Ready));
}

/// Whether the task should stop. Code that computes for long without waiting calls it.
pub fn checkpoint() -> Result<(), Cancelled> {
    if with(Sched::cancelled) { Err(Cancelled) } else { Ok(()) }
}

/// The return addresses of the tasks that wait on this scheduler, as a sampler or debugger would find them.
pub fn parked_backtraces() -> Vec<Vec<usize>> {
    with(|s| {
        let slots = s.slots.borrow();
        // SAFETY: a parked task on this thread stays parked while this runs.
        let parked = slots.iter().filter(|s| !s.task.is_null() && unsafe { (*s.task).state } == State::Parked);
        // SAFETY: the same.
        parked.map(|s| unsafe { arch::backtrace((*s.task).sp) }).collect()
    })
}

struct Inner {
    id: u64,
    running: AtomicUsize,
    cancelled: AtomicBool,
    owner: TaskRef,
}

/// Tasks that end before `scope` returns, so they may borrow what lives outside it.
pub struct Scope<'scope, 'env: 'scope> {
    inner: Inner,
    scope: PhantomData<&'scope mut &'scope ()>,
    env: PhantomData<&'env mut &'env ()>,
}

/// Runs `f`, then waits for every task it started. When the caller's own scope is cancelled, so is this one.
pub fn scope<'env, T>(f: impl for<'scope> FnOnce(&'scope Scope<'scope, 'env>) -> T) -> T {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let inner = Inner {
        id: NEXT.fetch_add(1, Ordering::Relaxed),
        running: AtomicUsize::new(0),
        cancelled: AtomicBool::new(false),
        owner: with(Sched::myself),
    };
    let scope = Scope { inner, scope: PhantomData, env: PhantomData };
    // Unwinding out of here would free what tasks still borrow.
    let bomb = Bomb;
    let result = f(&scope);
    while scope.inner.running.load(Ordering::Acquire) > 0 {
        if with(Sched::cancelled) {
            scope.cancel();
        }
        with(|s| s.leave(State::Parked));
    }
    std::mem::forget(bomb);
    result
}

struct Bomb;

impl Drop for Bomb {
    fn drop(&mut self) {
        std::process::abort();
    }
}

impl<'scope> Scope<'scope, '_> {
    /// Starts a task on this scheduler.
    ///
    /// `Send` is the owner's rule against data races: a task gets its own data, data that nobody changes, or
    /// data behind a lock. It holds here too, where no other thread is involved, so that where a task runs
    /// stays the runtime's choice.
    ///
    /// ```compile_fail,E0277
    /// # use rok_task_spike::scope;
    /// let sum = std::cell::Cell::new(0);
    /// scope(|s| s.spawn(|| sum.set(1)));
    /// ```
    ///
    /// ```no_run
    /// # use rok_task_spike::scope;
    /// let sum = std::sync::Mutex::new(0);
    /// scope(|s| s.spawn(|| *sum.lock().unwrap() = 1));
    /// ```
    pub fn spawn(&'scope self, f: impl FnOnce() + Send + 'scope) {
        self.inner.running.fetch_add(1, Ordering::Relaxed);
        // SAFETY: `scope` returns only after the count is 0 again.
        with(|s| unsafe { s.start(f, &raw const self.inner, false) });
    }

    /// Starts a task on this scheduler with a stack of 256 KiB, whatever the others have.
    pub fn spawn_roomy(&'scope self, f: impl FnOnce() + Send + 'scope) {
        self.inner.running.fetch_add(1, Ordering::Relaxed);
        // SAFETY: as in `spawn`.
        with(|s| unsafe { s.start(f, &raw const self.inner, true) });
    }

    /// Starts a task on the next scheduler in turn.
    pub fn spawn_anywhere(&'scope self, f: impl FnOnce() + Send + 'scope) {
        self.inner.running.fetch_add(1, Ordering::Relaxed);
        let f: Box<dyn FnOnce() + Send + 'scope> = Box::new(f);
        // SAFETY: only forgets `'scope`, which outlives the task as in `spawn`.
        let f = unsafe { std::mem::transmute::<Box<dyn FnOnce() + Send + 'scope>, Start>(f) };
        with(|s| {
            let to = s.shared.next.fetch_add(1, Ordering::Relaxed) % s.config.schedulers;
            s.shared.send(to, Message::Spawn(f, &raw const self.inner));
        });
    }

    /// Every wait of the scope's tasks, now and later, returns `Cancelled`.
    pub fn cancel(&self) {
        if !self.inner.cancelled.swap(true, Ordering::AcqRel) {
            with(|s| (0..s.config.schedulers).for_each(|i| s.shared.send(i, Message::Cancel(self.inner.id))));
        }
    }
}
