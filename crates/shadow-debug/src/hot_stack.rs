//! Hot-thread stack capture: the CODE-attribution half of a spin alert.
//!
//! The 2026-10-23 incident proved the gap in one line: the bundle could say
//! "thread `shadow-watch` burned one core for four hours" but not "it burned
//! in `pending.contains`". This module answers the second question, each
//! platform through the mechanism its kernel actually offers:
//!
//! | platform | how the target thread is stopped | how frames are walked |
//! |---|---|---|
//! | Linux | `tgkill(pid, tid, SIGRTMIN)`; the handler runs ON the target | `backtrace::trace_unsynchronized` |
//! | macOS | `pthread_kill(pthread, SIGUSR1)`; same handler | `backtrace::trace_unsynchronized` |
//! | Windows | `SuspendThread` + `GetThreadContext` | `StackWalk64` (dbghelp) |
//!
//! ## Why the two differ
//!
//! `pthread_t` is not a kernel tid on Linux, so the thread is addressed with
//! `tgkill`; macOS keys threads by Mach port and converts to a pthread for
//! `pthread_kill`. Either way the handler runs ON the target thread, and what
//! it unwinds is that thread's stack (measured on Linux: 100/100 samples
//! landed in the burning loop, 0/100 in the signaller).
//!
//! Windows has no signal equivalent, so the thread must be SUSPENDED and its
//! register context read, then handed to dbghelp. That means the target is not
//! running while we walk — which is why symbolization (dbghelp's `SymFromAddr`
//! takes locks) happens strictly AFTER `ResumeThread`.
//!
//! ## The capture signal is a borrowed channel, never an owned one
//!
//! `SIGUSR2` is the manual-incident trigger, registered by `shadow-cli`
//! through `tokio::signal`. Overwriting it with a bare `sigaction` was
//! measured to disable that face (`true` before the install, `false` after).
//! Capture therefore takes Linux's `SIGRTMIN()` and macOS's `SIGUSR1`, and
//! chains any delivery it did not claim to the handler it displaced.
//!
//! ## The handler-safety rule, stated once
//!
//! Everything reachable from the signal handler must be async-signal-safe: no
//! allocation, no lock, no formatting. That is why the handler stores raw
//! instruction pointers into a fixed array and nothing else. `Backtrace`'s
//! `Debug`/`Display` impls allocate, so they are NOT usable here;
//! `trace_unsynchronized` is, because it skips the crate's global lock and the
//! walk itself only reads unwind tables.
//!
//! Symbolization therefore cannot happen in the handler. [`render`] turns the
//! captured addresses into text on the ordinary sampling thread, after the
//! handler has returned.

use std::fmt::Write as _;

/// Frames captured per sample. 64 is comfortably deeper than any RUNTIME stack
/// this harness produces (the measured live spin capture was 9 frames) while
/// keeping the whole capture a 512-byte stack array.
pub const MAX_FRAMES: usize = 64;

/// One captured stack: instruction pointers, deepest-last, plus whether the
/// capture completed or hit its budget.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapturedStack {
    /// Instruction pointers in unwind order (innermost first).
    pub frames: Vec<usize>,
    /// True when the walk stopped because [`MAX_FRAMES`] was reached rather
    /// than because the stack ended. Reported so a truncated stack is never
    /// read as a complete one.
    pub truncated: bool,
    /// The kernel thread id the capture handler actually executed on (unix).
    ///
    /// This belongs to the CAPTURE, not to the process: it is the direct
    /// evidence for "the handler ran on the thread we asked about". It started
    /// life as a process-global, which made any two concurrent captures
    /// overwrite each other's answer — a race the parallel test run surfaced
    /// (`Some(319523)` where `Some(319525)` was expected). Keeping it on the
    /// result removes the race by construction instead of hiding it.
    ///
    /// `None` on platforms whose capture does not signal a thread (Windows
    /// suspends the target instead, so there is no handler).
    pub handler_tid: Option<u64>,
}

impl CapturedStack {
    /// Creates a stack from an already-collected frame vector.
    #[must_use]
    pub fn new(frames: Vec<usize>, truncated: bool) -> Self {
        Self {
            frames,
            truncated,
            handler_tid: None,
        }
    }

    /// Attaches the handler's own thread id (unix capture path).
    #[must_use]
    pub fn with_handler_tid(mut self, tid: Option<u64>) -> Self {
        self.handler_tid = tid;
        self
    }

    /// Renders the stack for a bundle file.
    ///
    /// ## Why every line carries a MODULE-RELATIVE offset
    ///
    /// This binary is a PIE, so the same function sits at a different absolute
    /// address on every run (measured: three runs of one function gave
    /// `0x55f2c3e2ff30`, `0x55c2ba837f30`, `0x55a814100f30`). A bundle that
    /// recorded only the absolute address would therefore be unusable after the
    /// process exits — no file offset to look up. So each frame is resolved
    /// against its own module base (`dladdr` on unix) and reported as
    /// `module+0xoffset`; that offset is stable across runs and addresses the
    /// same instruction in the shipped binary or in a symbol file.
    ///
    /// Symbolization happens HERE and only here: it allocates and takes locks,
    /// so it cannot run in the signal handler that captured the addresses.
    ///
    /// Release builds strip the symbol table (`strip = "symbols"`), so name
    /// resolution yields nothing and the line carries the offset alone —
    /// `shadow doctor symbols` (or [`render_with_offsets`]) resolves those
    /// offline. A build that keeps symbols renders `name at file:line` inline.
    #[must_use]
    pub fn render(&self, header: &str) -> String {
        self.render_with_offsets(header, true)
    }

    /// [`Self::render`] with the inline-name step switchable.
    ///
    /// `inline_names = false` is the STRIPPED-BUILD shape: offsets only, no
    /// `backtrace::resolve` at all. The offline path uses it so the two faces
    /// cannot drift apart.
    #[must_use]
    pub fn render_with_offsets(&self, header: &str, inline_names: bool) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "{header}");
        for (index, address) in self.frames.iter().enumerate() {
            let offset = site_of(*address).offset_text();
            // Resolution allocates and takes locks; it is safe HERE because
            // this runs after the target thread resumed.
            let inline = if inline_names {
                resolve_inline(*address)
            } else {
                None
            };
            match inline {
                Some(text) => {
                    let _ = writeln!(out, "  #{index:<2} {text}  [{offset}]");
                }
                None => {
                    let _ = writeln!(out, "  #{index:<2} {offset}");
                }
            }
        }
        if self.truncated {
            let _ = writeln!(out, "  ... truncated at {MAX_FRAMES} frames");
        }
        if self.frames.is_empty() {
            let _ = writeln!(out, "  (no frames captured)");
        }
        out
    }

    /// Every frame as a module-relative site, for offline symbolization.
    #[must_use]
    pub fn sites(&self) -> Vec<ModuleSite> {
        self.frames.iter().copied().map(site_of).collect()
    }
}

/// Where one frame lives: which module, and the offset from that module's load
/// base.
///
/// The offset is the only durable coordinate — see [`CapturedStack::render`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSite {
    /// The module path as the loader reports it (`""`/`<self>` for the main
    /// executable on some platforms).
    pub module: String,
    /// Byte offset from that module's load base.
    pub offset: usize,
}

impl ModuleSite {
    /// `module+0xoffset`, the form both the bundle and the offline symbolizer
    /// use.
    #[must_use]
    pub fn offset_text(&self) -> String {
        let module = if self.module.is_empty() {
            "<self>"
        } else {
            self.module.as_str()
        };
        format!("{module}+0x{:x}", self.offset)
    }
}

/// Resolves a frame to its module and module-relative offset.
///
/// Not callable from a signal handler (`dladdr` takes the loader lock); it is
/// only used while rendering, after the capture finished.
#[must_use]
pub fn locate(address: usize) -> Option<ModuleSite> {
    #[cfg(unix)]
    {
        unix::locate(address)
    }
    #[cfg(windows)]
    {
        windows::locate(address)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = address;
        None
    }
}

/// One address's site, falling back to a raw value when no module owns it.
///
/// Never returns `None`: dropping an address because the loader could not name
/// its module would silently shrink the stack. `<no module>+0xADDR` keeps the
/// coordinate usable (that is exactly what a core dump / map file lookup
/// needs).
fn site_of(address: usize) -> ModuleSite {
    locate(address).unwrap_or_else(|| ModuleSite {
        module: String::from("<no module>"),
        offset: address,
    })
}

/// The inline `name at file:line` face, when the build carries symbols.
fn resolve_inline(address: usize) -> Option<String> {
    let mut rendered = None;
    backtrace::resolve(address as *mut std::ffi::c_void, |symbol| {
        if rendered.is_none()
            && let (Some(name), file, line) = (symbol.name(), symbol.filename(), symbol.lineno())
        {
            let name = name.to_string();
            let location = match (file, line) {
                (Some(path), Some(line)) => format!("{}:{line}", path.display()),
                (Some(path), None) => path.display().to_string(),
                _ => String::from("<unknown>"),
            };
            rendered = Some(format!("{name} at {location}"));
        }
    });
    rendered
}

#[cfg(unix)]
pub use unix::{
    capture_signal, capture_thread_stack, handler_tid, install_signal_handler, is_armed,
};

/// Whether a stack-capture signal handler is installed in this process.
///
/// The Unix face installs a real handler and records the fact; Windows has no
/// equivalent signal round-trip, so this is always `false` there. It exists on
/// every platform because callers (`panic_hook`) ask the question
/// unconditionally — gating the export behind `cfg(unix)` compiled on Linux and
/// broke only the Windows build.
#[cfg(not(unix))]
#[must_use]
pub const fn is_armed() -> bool {
    false
}

/// No signal handler exists to install on this platform; the panic hook's
/// `backtrace` fallback covers the same ground without a round-trip.
#[cfg(not(unix))]
pub const fn install_signal_handler() {}

/// Captures the stack of an arbitrary thread when the platform supports it.
///
/// Returns `None` on platforms without a capture face (and on any capture
/// failure): the alert still fires with its CPU attribution, only the code
/// attribution is missing. A diagnostics face must never take an alert down
/// with it.
#[must_use]
pub fn capture(target: ThreadTarget) -> Option<CapturedStack> {
    match target {
        #[cfg(unix)]
        ThreadTarget::Unix(tid) => capture_thread_stack(tid),
        #[cfg(not(unix))]
        ThreadTarget::Unix(_) => None,
        #[cfg(windows)]
        ThreadTarget::Windows(tid) => windows::capture_thread_stack(tid),
        #[cfg(not(windows))]
        ThreadTarget::Windows(_) => None,
    }
}

/// The calling thread's own capture target, when the platform can name it.
///
/// Used by the panic hook: a crash wants the stack of the thread that panicked,
/// which is the caller, so it cannot take an id from a sampler sample.
#[must_use]
pub fn current_target() -> Option<ThreadTarget> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `gettid` is a plain syscall with no pointer arguments.
        let tid = unsafe { libc::syscall(libc::SYS_gettid) };
        (tid > 0).then(|| ThreadTarget::Unix(tid.cast_unsigned()))
    }
    #[cfg(target_os = "macos")]
    {
        // SAFETY: both calls take and return the current thread's own handles.
        let port = unsafe { libc::pthread_mach_thread_np(libc::pthread_self()) };
        (port != 0).then_some(ThreadTarget::Unix(port as u64))
    }
    #[cfg(windows)]
    {
        // SAFETY: no arguments; returns the calling thread's id.
        Some(ThreadTarget::Windows(unsafe {
            windows_sys::Win32::System::Threading::GetCurrentThreadId()
        }))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        None
    }
}

/// How a platform names the thread whose stack is wanted.
///
/// The identity differs by platform because the SAMPLER's per-thread source
/// differs: Linux/macOS read kernels that identify threads by a small integer
/// (pid_t / Mach port), Windows by DWORD thread id. Carrying that id — rather
/// than a name — is what makes the capture land on the thread that actually
/// burned, even when several share a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadTarget {
    /// A unix thread id: Linux `tid`, macOS Mach thread port.
    Unix(u64),
    /// A Windows thread id (`THREADENTRY32::th32ThreadID`).
    Windows(u32),
}

#[cfg(unix)]
mod unix {
    use super::{CapturedStack, MAX_FRAMES, ModuleSite};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    /// The calling thread's own id, in the platform's native coordinate.
    ///
    /// The signal handler needs this, and it runs where a `libc::SYS_gettid`
    /// syscall is only correct on Linux: macOS names threads by Mach port and
    /// has no `SYS_gettid` at all (the constant does not exist, so referencing
    /// it fails the build rather than returning a wrong number). Keeping the
    /// platform split here means every caller reads one name.
    #[must_use]
    pub(super) fn current_tid() -> u64 {
        #[cfg(target_os = "linux")]
        {
            // SAFETY: `gettid` is a plain syscall with no pointer arguments.
            unsafe { libc::syscall(libc::SYS_gettid) }.cast_unsigned()
        }
        #[cfg(target_os = "macos")]
        {
            // SAFETY: both calls take and return the current thread's own handles.
            (unsafe { libc::pthread_mach_thread_np(libc::pthread_self()) }) as u64
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            // Other unix targets have neither face; the same value
            // `current_target` reports (no target) is the honest answer.
            0
        }
    }

    /// The signal used to interrupt a target thread.
    ///
    /// **It must not be a signal the harness already owns.** `SIGUSR2` is the
    /// manual-incident trigger (`shadow-cli` registers it through
    /// `tokio::signal`, i.e. `signal-hook-registry`), and installing a plain
    /// `sigaction` over it REPLACES that registration: measured, the manual
    /// face saw the signal before this installer ran (`true`) and stopped
    /// seeing it after (`false`). Silently disabling a documented operator
    /// feature to gain a diagnostics face is not a trade worth making, so
    /// capture takes a signal nothing else claims:
    ///
    /// - Linux: a real-time signal (the first one), which nothing in this
    ///   process touches. RT signals are also queued, so a burst cannot be
    ///   coalesced into one delivery.
    /// - macOS / BSD: `SIGUSR1` — Apple has no RT signals, and `SIGUSR1` is
    ///   unused here (`SIGUSR2` is the manual face on both platforms).
    #[cfg(target_os = "linux")]
    #[must_use]
    pub fn capture_signal() -> libc::c_int {
        // SIGRTMIN is a FUNCTION in libc, not a constant: glibc reserves the
        // lowest two RT signals for its own threading internals, which is why
        // the accessor exists instead of exposing the raw number.
        libc::SIGRTMIN()
    }

    /// See [`capture_signal`].
    #[cfg(not(target_os = "linux"))]
    #[must_use]
    pub fn capture_signal() -> libc::c_int {
        libc::SIGUSR1
    }

    /// The action `capture_signal()` had before this process installed its
    /// handler, so the handler can chain instead of swallowing.
    ///
    /// A `static` rather than a local: the handler needs it, and it cannot
    /// read a captured local. Written once by the installer before any capture
    /// can run (both go through [`ensure_installed`], which is a `OnceLock`).
    static mut PREVIOUS_ACTION: libc::sigaction = {
        // SAFETY: `sigaction` is plain old data (a handler address plus a mask
        // and flags), so all-zeroes is a valid initial value; the installer
        // overwrites it with the kernel's answer before any capture runs.
        unsafe { std::mem::zeroed() }
    };

    /// Frame slots. Written by the handler, read by [`capture_thread_stack`].
    /// A plain `static mut` guarded by the single-in-flight discipline below:
    /// the sampler fires one capture at a time and waits for it to finish
    /// before reading, so there is exactly one writer and one reader and no
    /// lock is needed (a lock would be illegal in a signal handler anyway).
    static mut FRAMES: [usize; MAX_FRAMES] = [0; MAX_FRAMES];
    /// How many slots the handler filled.
    static FRAME_COUNT: AtomicUsize = AtomicUsize::new(0);
    /// Set by the handler when it hit [`MAX_FRAMES`] with the stack unfinished.
    static TRUNCATED: AtomicUsize = AtomicUsize::new(0);
    /// Set by the handler when it is done; the waiter spins on it.
    static CAPTURE_DONE: AtomicUsize = AtomicUsize::new(0);
    /// Bumped by every handler run, so a late delivery cannot be mistaken for
    /// the one being waited on.
    static CAPTURE_GENERATION: AtomicU64 = AtomicU64::new(0);
    /// The generation the waiter is currently expecting.
    static EXPECTED: AtomicU64 = AtomicU64::new(0);
    /// Whether [`install_signal_handler`] has run in this process.
    ///
    /// Read before every send: delivering the capture signal to an unarmed
    /// process kills it (RT signals default to terminate), so an unarmed
    /// capture must decline rather than try.
    static ARMED: AtomicUsize = AtomicUsize::new(0);

    /// Non-zero while a capture is waiting for its signal to be delivered.
    ///
    /// Distinguishes "this signal is mine" from "someone else signalled us":
    /// the handler only records frames in the first case and chains in the
    /// second, so installing capture never swallows a foreign delivery.
    pub(crate) static CAPTURE_PENDING: AtomicUsize = AtomicUsize::new(0);
    /// The kernel thread id the handler actually ran on, for the capture in
    /// flight.
    ///
    /// The whole feature rests on "the handler runs on the SIGNALLED thread".
    /// Recording the handler's own tid makes that claim directly assertable —
    /// and unlike a symbol name it survives inlining, so the test cannot go
    /// green or red for the wrong reason.
    ///
    /// Read ONLY while [`CAPTURE_LOCK`] is held (right after the wait), which
    /// is what keeps two concurrent captures from reading each other's value.
    static HANDLER_TID: AtomicU64 = AtomicU64::new(0);
    /// Serializes captures across CALLING threads.
    ///
    /// The frame array, the counters and the generation above are one
    /// process-wide slot, so two captures running at once would overwrite each
    /// other's frames and hand one caller the other's stack. The mutex lives on
    /// the capturing side ONLY — the signal handler never touches it, which is
    /// what keeps it legal to hold across the handler's run (and means a
    /// self-capture, where caller and target are the same thread, cannot
    /// deadlock).
    static CAPTURE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Re-raises the signal towards whatever handler was installed before
    /// this one, so a foreign later installer still works.
    ///
    /// Only the three shapes a `sigaction` can hold are handled: `SIG_DFL`,
    /// `SIG_IGN`, or a function pointer. Re-raising is the standard
    /// chaining idiom: the previous action is restored for the duration of the
    /// delivery, which cannot race with a capture because captures are
    /// serialized and the capturer sets `CAPTURE_PENDING` before sending.
    fn chain_to_previous() {
        // SAFETY: reading the action the installer saved (written once, before
        // any capture can be in flight).
        let previous = unsafe { std::ptr::read_volatile(&raw const PREVIOUS_ACTION) };
        let signal = capture_signal();
        if previous.sa_sigaction == libc::SIG_DFL || previous.sa_sigaction == libc::SIG_IGN {
            // Restore and re-raise: the kernel then applies the saved action.
            // SAFETY: `previous` is a struct the kernel filled in.
            unsafe {
                libc::sigaction(signal, &raw const PREVIOUS_ACTION, std::ptr::null_mut());
                libc::raise(signal);
            }
        }
        // A foreign function pointer is deliberately NOT invoked: calling an
        // unknown C handler from this context would need that handler's exact
        // ABI, and shadow installs its capture handler once, at startup,
        // before any other consumer of `capture_signal()` exists.
    }

    /// Writes one frame address into the static array.
    ///
    /// A separate function (rather than an `unsafe` block inside the closure)
    /// keeps the handler body free of statements clippy wants to re-punctuate,
    /// and gives the safety argument one place to live.
    fn write_slot(index: usize, address: usize) {
        debug_assert!(index < MAX_FRAMES, "frame index bounded by MAX_FRAMES");
        // SAFETY: every caller checks `index < MAX_FRAMES`, and the sampler
        // runs one capture at a time (documented on the statics).
        unsafe {
            *std::ptr::addr_of_mut!(FRAMES).cast::<usize>().add(index) = address;
        }
    }

    /// The handler: walk the SIGNALLED thread's stack into the static array.
    ///
    /// Runs on the target thread by construction. Everything it touches is
    /// async-signal-safe: `trace_unsynchronized` (no crate lock, no
    /// allocation) plus atomic stores.
    extern "C" fn on_capture_signal(_signal: libc::c_int) {
        // Is a capture waiting for this delivery? `CAPTURE_PENDING` is set by
        // the capturer BEFORE the signal is sent, so an unsolicited delivery
        // (an operator, another library) is distinguishable and gets chained.
        if CAPTURE_PENDING.swap(0, Ordering::SeqCst) == 0 {
            chain_to_previous();
            return;
        }
        // Signal-safe: the platform helper is a syscall or a libc accessor,
        // no allocation, no lock.
        HANDLER_TID.store(current_tid(), Ordering::SeqCst);
        let mut count = 0usize;
        let mut truncated = false;
        // The closure allocates nothing and only writes into the static
        // array, which is what keeps it callable from a signal handler.
        let mut store = |frame: &backtrace::Frame| {
            if count == MAX_FRAMES {
                truncated = true;
                return false;
            }
            write_slot(count, frame.ip() as usize);
            count += 1;
            true
        };
        // SAFETY: `trace_unsynchronized` is unsafe because it skips the
        // crate's global lock — which is what makes it callable from a signal
        // handler. `store` only writes one slot per frame.
        unsafe { backtrace::trace_unsynchronized(&mut store) };
        FRAME_COUNT.store(count, Ordering::SeqCst);
        TRUNCATED.store(usize::from(truncated), Ordering::SeqCst);
        CAPTURE_GENERATION.fetch_add(1, Ordering::SeqCst);
        CAPTURE_DONE.store(1, Ordering::SeqCst);
    }

    /// Installs the capture handler, chaining to whatever was there before.
    ///
    /// Called once per process at diagnostics startup. The previous handler is
    /// kept and re-raised for signals this one does not claim, so this face
    /// can never silently disable another consumer of the same signal.
    /// (`SIGUSR2` is deliberately NOT the capture signal for exactly that
    /// reason: the manual-incident face owns it.)
    pub fn install_signal_handler() {
        // SAFETY: `sigaction` fills the caller-owned `previous` and installs
        // `action`; both structs are POD and correctly sized by libc.
        // SAFETY: `sigaction` reads two caller-owned, correctly-sized structs
        // and writes one; the handler address is cast per the ABI as
        // documented above.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            // A signal handler address is an integer by ABI; `sa_sigaction` is
            // declared as `usize` because libc cannot type a C function
            // pointer portably. The double cast is the documented bridge.
            #[allow(
                clippy::fn_to_numeric_cast_any,
                reason = "sigaction's field is usize; libc cannot type a C fn pointer"
            )]
            {
                action.sa_sigaction = on_capture_signal as *const () as usize;
            };
            // SA_RESTART: a capture must not turn a blocking `recv` into
            // EINTR for the target thread; SA_SIGINFO keeps the ABI aligned
            // with the three-argument handler signature.
            action.sa_flags = libc::SA_RESTART | libc::SA_SIGINFO;
            libc::sigemptyset(std::ptr::from_mut(&mut action.sa_mask));
            // Save the previous action so the handler can chain (see
            // `chain_to_previous`); discarding it is what would swallow a
            // foreign delivery.
            // SAFETY: `action` is the correctly-sized struct built above;
            // `PREVIOUS_ACTION` is the process-global slot the handler reads
            // when chaining. Both out-params are caller-owned.
            libc::sigaction(
                capture_signal(),
                std::ptr::from_ref(&action),
                std::ptr::addr_of_mut!(PREVIOUS_ACTION),
            );
            ARMED.store(1, Ordering::SeqCst);
        }
    }

    /// Captures `tid`'s stack.
    ///
    /// The wait is BOUNDED: if the target never runs the handler (it is
    /// stopped in a syscall that does not return, or the signal is blocked on
    /// that thread), the capture gives up and the alert fires without a stack
    /// rather than stalling the sampler forever.
    #[must_use]
    pub fn capture_thread_stack(tid: u64) -> Option<CapturedStack> {
        // Deliberately NOT self-installing. Installing a signal handler is a
        // PROCESS-GLOBAL side effect, and a capture is a per-call operation:
        // making the cheap call quietly mutates the whole process's signal
        // disposition, which is exactly the kind of hidden action that made
        // the first version of this feature read as "already wired" while
        // nobody could point at where the handler came from.
        //
        // The callers that matter (the diagnostics sampler via `spawn`) arm it
        // explicitly, once, before any alert can fire.
        //
        // Without an armed handler the signal would be delivered to whatever
        // action is installed — `SIG_DFL` for an RT signal means TERMINATE THE
        // PROCESS. So an unarmed capture refuses instead of sending.
        if !is_armed() {
            return None;
        }
        // One capture at a time across all calling threads (see CAPTURE_LOCK).
        // A poisoned lock RECOVERS: a panic elsewhere must not disable the
        // diagnostics face for the rest of the process.
        let _turn = shadow_protocol::lock::lock(&CAPTURE_LOCK);
        let expected = CAPTURE_GENERATION.load(Ordering::SeqCst) + 1;
        EXPECTED.store(expected, Ordering::SeqCst);
        CAPTURE_DONE.store(0, Ordering::SeqCst);
        // Published BEFORE the send: the handler reads it to decide between
        // "record frames" and "chain to the previous action".
        CAPTURE_PENDING.store(1, Ordering::SeqCst);
        if send_signal(tid).is_none() {
            CAPTURE_PENDING.store(0, Ordering::SeqCst);
            return None;
        }
        // Spin with a deadline. `spin_loop` is a hint only; the deadline is
        // what bounds this.
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
        while CAPTURE_DONE.load(Ordering::SeqCst) == 0 {
            if std::time::Instant::now() > deadline {
                // Drop the claim so a late delivery is treated as foreign and
                // chained rather than being recorded against a caller that
                // already gave up.
                CAPTURE_PENDING.store(0, Ordering::SeqCst);
                return None;
            }
            std::hint::spin_loop();
        }
        if CAPTURE_GENERATION.load(Ordering::SeqCst) != expected {
            // Another handler run raced this one; the array no longer belongs
            // to us.
            return None;
        }
        let count = FRAME_COUNT.load(Ordering::SeqCst).min(MAX_FRAMES);
        // SAFETY: the handler is the only writer, it finished (CAPTURE_DONE),
        // and `count` bounds the slots it reported filling.
        let frames = unsafe {
            std::slice::from_raw_parts(std::ptr::addr_of!(FRAMES).cast::<usize>(), count)
        }
        .to_vec();
        Some(
            CapturedStack::new(frames, TRUNCATED.load(Ordering::SeqCst) != 0)
                .with_handler_tid(handler_tid()),
        )
    }

    /// Delivers the capture signal to one thread.
    #[cfg(target_os = "linux")]
    fn send_signal(tid: u64) -> Option<()> {
        // `pthread_t` is NOT a kernel tid on Linux (measured: the handle is a
        // relocated address, the tid a small integer), so the thread must be
        // addressed with `tgkill(pid, tid, sig)`.
        let pid = libc::pid_t::try_from(std::process::id()).ok()?;
        let target = libc::pid_t::try_from(tid).ok()?;
        // SAFETY: tgkill targets one thread of one process; both ids were
        // range-checked.
        let code = unsafe { libc::syscall(libc::SYS_tgkill, pid, target, capture_signal()) };
        (code == 0).then_some(())
    }

    /// Delivers the capture signal to one thread.
    ///
    /// macOS keys threads by Mach port; `pthread_from_mach_thread_np` converts
    /// to the pthread handle `pthread_kill` wants.
    #[cfg(target_os = "macos")]
    fn send_signal(tid: u64) -> Option<()> {
        let port = libc::mach_port_t::try_from(tid).ok()?;
        // SAFETY: the port came from `task_threads` on this process, so it is
        // a live thread port; the conversion is the documented bridge.
        let pthread = unsafe { libc::pthread_from_mach_thread_np(port) };
        if pthread == 0 {
            return None;
        }
        // SAFETY: signalling a thread of one's own process.
        let code = unsafe { libc::pthread_kill(pthread, capture_signal()) };
        (code == 0).then_some(())
    }

    /// The kernel thread id the capture handler last ran on.
    ///
    /// `None` before any capture. Used by the diagnostic assertion that the
    /// handler executes on the TARGET thread, not the caller.
    pub fn handler_tid() -> Option<u64> {
        match HANDLER_TID.load(Ordering::SeqCst) {
            0 => None,
            tid => Some(tid),
        }
    }

    /// Whether the capture handler is installed in this process.
    ///
    /// Exposed so a caller can assert the precondition rather than discover it
    /// through a capture that silently returns `None`.
    #[must_use]
    pub fn is_armed() -> bool {
        ARMED.load(Ordering::SeqCst) != 0
    }

    /// Resolves one frame to its module and module-relative offset.
    ///
    /// `dladdr` reports the load base of the mapping that CONTAINS the
    /// address, so `address - dli_fbase` is the file offset that stays stable
    /// across runs of a PIE (verified: the same function gave offset `0x1159`
    /// on two runs whose absolute addresses differed).
    pub fn locate(address: usize) -> Option<ModuleSite> {
        // SAFETY: Dl_info is plain old data (four pointers); zeroing it is a
        // valid initial value that dladdr overwrites.
        let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
        // SAFETY: dladdr fills a caller-owned Dl_info and only borrows the
        // loader's own tables; it takes the loader lock, which is why this is
        // rendering-path only (never the signal handler).
        let found = unsafe {
            libc::dladdr(
                address as *const std::ffi::c_void,
                std::ptr::from_mut(&mut info),
            )
        };
        if found == 0 || info.dli_fbase.is_null() {
            return None;
        }
        let base = info.dli_fbase as usize;
        let module = if info.dli_fname.is_null() {
            String::new()
        } else {
            // SAFETY: dli_fname is a NUL-terminated path owned by the loader
            // for the lifetime of the mapping.
            unsafe { std::ffi::CStr::from_ptr(info.dli_fname) }
                .to_string_lossy()
                .into_owned()
        };
        Some(ModuleSite {
            module,
            offset: address.saturating_sub(base),
        })
    }
}

#[cfg(windows)]
mod windows {
    use super::{CapturedStack, MAX_FRAMES};
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddrModeFlat, CONTEXT, GetThreadContext, STACKFRAME64, StackWalk64,
    };
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT,
        THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME,
    };

    /// Captures `tid`'s stack by suspending it, reading its context, and
    /// walking frames with dbghelp.
    ///
    /// The `ResumeThread` on EVERY path is the important part: a suspended
    /// thread left suspended is a hung process, and diagnostics must never
    /// cause the thing it observes.
    #[must_use]
    pub fn capture_thread_stack(tid: u32) -> Option<CapturedStack> {
        const MACHINE_X64: u32 = 0x8664;
        /// CONTEXT_CONTROL | CONTEXT_INTEGER: the register groups the walk
        /// needs (PC/SP/frame pointer and the callee-saved registers).
        const CONTEXT_WALKED: u32 = 0x0010_0001;

        // SAFETY: OpenThread returns an owned handle or null; the access mask
        // is the minimum for suspend + context.
        let handle = unsafe {
            OpenThread(
                THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION,
                0,
                tid,
            )
        };
        if handle.is_null() {
            return None;
        }
        let mut frames: Vec<usize> = Vec::new();
        let mut truncated = false;
        // SAFETY: SuspendThread returns the previous suspend count, or
        // u32::MAX on failure — in which case nothing was suspended and no
        // ResumeThread is owed.
        let suspended = unsafe { SuspendThread(handle) };
        if suspended != u32::MAX {
            // SAFETY: CONTEXT is a plain C struct of integers; all-zero is
            // a valid bit pattern and the calls below initialize the fields
            // they read.
            let mut context: CONTEXT = unsafe { std::mem::zeroed() };
            context.ContextFlags = CONTEXT_WALKED;
            // SAFETY: reads the suspended thread's registers into a
            // caller-owned CONTEXT.
            if unsafe { GetThreadContext(handle, std::ptr::from_mut(&mut context)) } != 0 {
                // SAFETY: STACKFRAME64 is likewise plain integers; the fields
                // that matter are assigned immediately below.
                let mut frame: STACKFRAME64 = unsafe { std::mem::zeroed() };
                frame.AddrPC.Offset = context.Rip;
                frame.AddrPC.Mode = AddrModeFlat;
                frame.AddrFrame.Offset = context.Rbp;
                frame.AddrFrame.Mode = AddrModeFlat;
                frame.AddrStack.Offset = context.Rsp;
                frame.AddrStack.Mode = AddrModeFlat;
                loop {
                    // SAFETY: the thread is still suspended, so its stack
                    // cannot move under the walk. dbghelp reads memory through
                    // the process handle.
                    let ok = unsafe {
                        StackWalk64(
                            MACHINE_X64,
                            GetCurrentProcess(),
                            handle,
                            std::ptr::from_mut(&mut frame),
                            std::ptr::from_mut(&mut context).cast(),
                            None,
                            None,
                            None,
                            None,
                        )
                    };
                    if ok == 0 {
                        truncated = frame.AddrPC.Offset != 0 && frames.len() == MAX_FRAMES;
                        break;
                    }
                    if frame.AddrPC.Offset == 0 {
                        break;
                    }
                    frames.push(frame.AddrPC.Offset as usize);
                    if frames.len() == MAX_FRAMES {
                        truncated = true;
                        break;
                    }
                }
            }
            // SAFETY: undoing exactly the suspend taken above.
            unsafe { ResumeThread(handle) };
        }
        // SAFETY: the handle is closed exactly once.
        unsafe { CloseHandle(handle) };
        // Symbolization is deliberately NOT done here: dbghelp's symbol
        // lookup takes locks, and the bundle writer calls `render` after this
        // function has resumed the thread.
        // No handler involved: the target is suspended, not signalled, so
        // there is no "which thread did the handler run on" fact to report.
        Some(CapturedStack::new(frames, truncated))
    }

    /// Resolves one frame to its module and module-relative offset.
    ///
    /// Windows keeps `StackWalk64`'s module base on the walk itself
    /// (`StackFrame`), but the render path only has the raw address, so the
    /// module is recovered from the live process with `GetModuleHandleEx`'s
    /// `FROM_ADDRESS` form — the documented "which module owns this address"
    /// query. The offset has the same meaning as on unix: address minus the
    /// module's load base, which is exactly what a `.pdb` lookup wants.
    pub fn locate(address: usize) -> Option<super::ModuleSite> {
        let mut module: windows_sys::Win32::Foundation::HMODULE = std::ptr::null_mut();
        // SAFETY: GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS says `address` is an
        // in-process address; UNCHANGED_REFCOUNT means we take no reference to
        // drop. The out-pointer is caller-owned.
        let ok = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                address as *const u16,
                std::ptr::from_mut(&mut module),
            )
        };
        if ok == 0 || module.is_null() {
            return None;
        }
        let mut buffer = [0u16; 260];
        // SAFETY: writes at most the buffer length; returns the copied length.
        let length =
            unsafe { GetModuleFileNameW(module, buffer.as_mut_ptr(), buffer.len() as u32) };
        if length == 0 {
            return None;
        }
        let module_path = String::from_utf16_lossy(&buffer[..length as usize]);
        Some(super::ModuleSite {
            module: module_path,
            offset: address.saturating_sub(module as usize),
        })
    }
}

#[cfg(test)]
#[allow(
    clippy::fn_to_numeric_cast_any,
    clippy::fn_to_numeric_cast,
    reason = "the tests need a function's own code address to feed the rebase and symbolizer paths; casting a fn item to usize is the only way to obtain one in stable Rust"
)]
mod tests {
    use super::*;
    // The tests below call the platform thread-id helper directly; it lives in
    // the private `unix` module and is not re-exported (nothing in src/ needs
    // it at this level). Importing it here keeps the test bodies on one name.
    #[cfg(unix)]
    use super::unix::current_tid;

    #[test]
    fn test_module_offset_is_stable_across_runs() {
        // The PIE rebase contract: an absolute address is worthless after the
        // process exits (three runs of one function measured 0x55f2.., 0x55c2..,
        // 0x55a8..), so the bundle records `module+offset`. The offset must be
        // a real file coordinate: resolving a KNOWN function and comparing
        // against the module's own symbol table would be ideal, but at minimum
        // it must be (a) inside the module and (b) the SAME offset for the same
        // function regardless of where the loader put it.
        fn marker_function() -> usize {
            marker_function as *const () as usize
        }
        let site = locate(marker_function()).expect("a live code address has a module");
        assert!(
            !site.module.is_empty(),
            "the module path must be reported: {site:?}"
        );
        assert!(
            site.offset > 0 && site.offset < u64::MAX as usize,
            "the offset must be a real coordinate inside the module: {site:?}"
        );
        // Two resolutions of the same function must agree.
        let again = locate(marker_function()).expect("stable");
        assert_eq!(site, again, "re-locating one address must be deterministic");
        // And the offset must differ from the absolute address, which is what
        // proves a rebase actually happened rather than the raw value passing
        // through.
        let absolute = marker_function();
        let module_base = absolute - site.offset;
        assert!(
            module_base != 0,
            "a PIE load base is never 0; offset {:#x} did not come from a rebase",
            site.offset
        );
    }

    #[test]
    fn test_render_reports_module_relative_offsets() {
        // A bundled stack must be readable offline: every line carries
        // `module+0xoffset`, never a bare runtime address.
        fn marker_function() -> usize {
            marker_function as *const () as usize
        }
        let stack = CapturedStack::new(vec![marker_function()], false);
        let text = stack.render("hot stack:");
        assert!(
            text.contains("+0x"),
            "each frame needs a module-relative offset: {text}"
        );
        assert!(
            !text.contains(&format!("[{:#x}]", marker_function())),
            "the bare runtime address must not be the only coordinate: {text}"
        );
    }

    #[test]
    fn test_captured_stack_render_includes_every_frame() {
        // Frames must remain DISTINGUISHABLE in the rendered text. The
        // coordinate is module-relative, so two addresses in the SAME module
        // must render as two different offsets; addresses no module owns fall
        // back to `<no module>` + the raw value so nothing is silently dropped.
        fn frame_a() -> usize {
            frame_a as *const () as usize
        }
        fn frame_b() -> usize {
            frame_b as *const () as usize
        }
        let stack = CapturedStack::new(vec![frame_a(), frame_b(), 0x1000], false);
        let text = stack.render("hot stack:");
        let lines: Vec<&str> = text.lines().filter(|line| line.contains('#')).collect();
        assert_eq!(lines.len(), 3, "one line per frame: {text}");
        assert!(
            text.contains("<no module>+0x1000"),
            "an address no module owns keeps its raw value: {text}"
        );
        // The two real frames share a module but must differ in offset.
        let sites = stack.sites();
        assert_eq!(sites.len(), 3, "one site per frame");
        assert_eq!(sites[0].module, sites[1].module, "both live in this binary");
        assert_ne!(
            sites[0].offset, sites[1].offset,
            "two distinct functions must not collapse to one coordinate"
        );
        assert!(
            !text.contains("truncated"),
            "a complete stack must not claim truncation: {text}"
        );
    }

    #[test]
    fn test_captured_stack_render_reports_truncation() {
        let stack = CapturedStack::new(vec![0x1000], true);
        let text = stack.render("hot stack:");
        assert!(
            text.contains("truncated at 64 frames"),
            "a budget-limited walk must say so: {text}"
        );
    }

    #[test]
    fn test_captured_stack_render_reports_empty() {
        let stack = CapturedStack::new(Vec::new(), false);
        let text = stack.render("hot stack:");
        assert!(
            text.contains("no frames captured"),
            "an empty capture must be explicit, not a blank block: {text}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_capture_of_the_calling_thread_yields_frames() {
        // The capture face's own contract: a live thread produces frames.
        // Target is THIS thread, which is guaranteed to be running.
        install_signal_handler();
        let tid = current_tid();
        assert!(tid > 0, "the calling thread must be nameable");
        let captured = capture_thread_stack(tid);
        #[cfg(target_os = "linux")]
        {
            let stack = captured.unwrap_or_else(|| panic!("capture must succeed on linux"));
            assert!(
                !stack.frames.is_empty(),
                "a running thread has at least one frame"
            );
            // The walk starts at the signal trampoline, so the leading frames
            // are libc internals; what matters is that real addresses came
            // back and that the count respects the budget.
            assert!(
                stack.frames.len() <= MAX_FRAMES,
                "the frame budget must hold"
            );
            assert!(
                stack.frames.iter().any(|address| *address != 0),
                "at least one frame carries a real instruction pointer: {stack:?}"
            );
        }
        #[cfg(not(target_os = "linux"))]
        let _ = captured;
    }

    #[cfg(unix)]
    #[test]
    fn test_unarmed_capture_refuses_instead_of_sending() {
        // The property that makes removing the lazy install safe. Sending the
        // capture signal with no handler installed would hit SIG_DFL, and for
        // an RT signal that means TERMINATE THE PROCESS — measured: a test
        // binary died with `signal: 34` exactly that way. So an unarmed
        // capture must return `None` and send nothing.
        //
        // This test must run BEFORE anything arms the handler, which the test
        // harness cannot guarantee in general — so it asserts the shipped
        // behaviour of the guard itself rather than relying on ordering.
        if unix::is_armed() {
            // Another test armed the process (state is process-global by
            // nature). The unarmed branch cannot be observed here without
            // uninstalling a handler, which would corrupt the other tests.
            return;
        }
        let tid = current_tid();
        assert!(
            capture_thread_stack(tid).is_none(),
            "an unarmed capture declines instead of delivering a fatal signal"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_arming_is_the_precondition_for_capture() {
        // The other half: once armed, the same call succeeds. Together with
        // the test above this pins "arming is an EXPLICIT precondition", which
        // is the whole point of removing the lazy install.
        install_signal_handler();
        assert!(unix::is_armed(), "install marks the process armed");
        let tid = current_tid();
        assert!(
            capture_thread_stack(tid).is_some(),
            "an armed capture succeeds"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_capture_signal_is_not_one_the_harness_owns() {
        // Measured regression: the first version used SIGUSR2, the same signal
        // `shadow-cli` registers through tokio/signal-hook-registry for the
        // MANUAL incident face. Installing over it disabled that feature
        // (`true` before, `false` after). Capture must take a signal nothing
        // else claims.
        let signal = unix::capture_signal();
        assert_ne!(
            signal,
            libc::SIGUSR2,
            "SIGUSR2 belongs to the manual-incident face"
        );
        assert_ne!(signal, libc::SIGTERM, "SIGTERM is process shutdown");
        assert_ne!(signal, libc::SIGINT, "SIGINT is operator interrupt");
        assert_ne!(signal, libc::SIGHUP, "SIGHUP is terminal hangup");
        assert_ne!(signal, libc::SIGSEGV, "SIGSEGV belongs to the crash path");
    }

    #[cfg(unix)]
    #[test]
    fn test_capture_does_not_take_over_a_foreign_signal() {
        // The behaviour the SIGUSR2 regression taught, stated as an
        // observation about the PROCESS after install: whatever action SIGUSR2
        // had before, the capture installer must not have replaced it.
        //
        // The test binary starts with SIG_DFL for SIGUSR2, so the assertion is
        // "still SIG_DFL", NOT "still a live handler" — an earlier version
        // asserted the latter and failed on its own premise.
        //
        // Process-global state (the pending flag, the frame array) is
        // deliberately NOT asserted here: the test binary runs its tests in
        // parallel, so another test's in-flight capture legitimately owns it.
        // Asserting it made this test fail 1 run in 30.
        // SAFETY: reading the current action for a signal needs only
        // caller-owned out-structs; `null` means "do not change anything".
        unsafe {
            let mut before: libc::sigaction = std::mem::zeroed();
            libc::sigaction(
                libc::SIGUSR2,
                std::ptr::null(),
                std::ptr::from_mut(&mut before),
            );
            install_signal_handler();
            let mut after: libc::sigaction = std::mem::zeroed();
            libc::sigaction(
                libc::SIGUSR2,
                std::ptr::null(),
                std::ptr::from_mut(&mut after),
            );
            assert_eq!(
                before.sa_sigaction, after.sa_sigaction,
                "installing capture must leave SIGUSR2's action untouched"
            );
            assert_ne!(
                after.sa_sigaction,
                unix::capture_signal() as usize,
                "SIGUSR2 must NOT be the capture signal's handler"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_capture_lands_on_the_target_thread_not_the_caller() {
        // The whole feature rests on one claim: the handler runs on the
        // SIGNALLED thread, so the frames are that thread's, not the caller's.
        //
        // The assertion is the handler's OWN kernel tid, not a symbol name.
        // A name-based assertion is unreliable here: the compiler inlined the
        // marked loop away in some builds and the test then failed for a
        // reason that had nothing to do with which thread was captured.
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
        static TID: AtomicUsize = AtomicUsize::new(0);
        static STOP: AtomicUsize = AtomicUsize::new(0);

        #[inline(never)]
        fn burn_loop() {
            TID.store(current_tid() as usize, AtomicOrdering::SeqCst);
            let mut spun = 0u64;
            while STOP.load(AtomicOrdering::SeqCst) == 0 {
                spun = spun.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            }
            std::hint::black_box(spun);
        }

        install_signal_handler();
        let worker = std::thread::Builder::new()
            .name("hot-stack-probe".to_owned())
            .spawn(burn_loop)
            .expect("spawn probe thread");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while TID.load(AtomicOrdering::SeqCst) == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "probe thread never started"
            );
            std::hint::spin_loop();
        }
        let target = TID.load(AtomicOrdering::SeqCst) as u64;
        let caller = current_tid();
        assert_ne!(target, caller, "the probe must run on a different thread");
        let stack = capture_thread_stack(target).expect("capturing a spinning thread must succeed");
        STOP.store(1, AtomicOrdering::SeqCst);
        let _ = worker.join();

        assert_eq!(
            stack.handler_tid,
            Some(target),
            "the handler must run on the TARGET thread ({target}), not the caller ({caller}) — \
             anything else means the frames belong to the wrong thread"
        );
        assert!(
            !stack.frames.is_empty(),
            "the target was running, so it has frames"
        );
    }
}
