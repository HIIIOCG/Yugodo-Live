//! Runs an [`Engine`] on its own thread with the real clock and publishes
//! the latest [`Snapshot`] for other threads (the render thread only reads).

use crate::engine::Engine;
use crate::input::InputEvent;
use crate::{FlowError, ParamEdit, Snapshot};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Longest sleep between checks for commands. Clock ticks are scheduled on
/// absolute deadlines, so this only bounds the delay of button presses,
/// edits and stop. `std::thread::sleep` uses a high-resolution timer on
/// Windows 10 1803 and later.
const MAX_IDLE: Duration = Duration::from_millis(2);

enum Command {
    Press(String, Sender<Result<(), FlowError>>),
    Edit(ParamEdit, Sender<Result<(), FlowError>>),
    NodeTiming(bool),
    Input(InputEvent),
    TimingWindow(usize),
    Stop,
}

/// Cheap, cloneable, read-only access to the latest snapshot.
#[derive(Clone)]
pub struct SnapshotReader {
    shared: Arc<RwLock<Arc<Snapshot>>>,
}

impl SnapshotReader {
    /// The most recently published snapshot. Never blocks for long: the
    /// writer only swaps a pointer.
    pub fn latest(&self) -> Arc<Snapshot> {
        match self.shared.read() {
            Ok(g) => g.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

pub struct Runtime {
    tx: Sender<Command>,
    reader: SnapshotReader,
    thread: Option<JoinHandle<Engine>>,
}

impl Runtime {
    /// Start the workflow thread. Engine time 0 is now.
    pub fn start(engine: Engine) -> Runtime {
        let shared = Arc::new(RwLock::new(Arc::new(engine.snapshot())));
        let reader = SnapshotReader { shared: shared.clone() };
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("flow".into())
            .spawn(move || run(engine, rx, shared))
            .expect("spawn workflow thread");
        Runtime { tx, reader, thread: Some(thread) }
    }

    pub fn reader(&self) -> SnapshotReader {
        self.reader.clone()
    }

    pub fn latest(&self) -> Arc<Snapshot> {
        self.reader.latest()
    }

    /// Press a trigger node (for example the UI's button). Waits for the pulse to finish.
    pub fn press(&self, node: &str) -> Result<(), FlowError> {
        self.request(|reply| Command::Press(node.into(), reply))
    }

    /// Change a parameter while running (see [`Engine::apply_edit`]).
    pub fn edit(&self, edit: ParamEdit) -> Result<(), FlowError> {
        self.request(|reply| Command::Edit(edit, reply))
    }

    /// Send a keyboard / focus event from the window. Does not wait, so
    /// the window thread never blocks on the workflow.
    pub fn input(&self, event: InputEvent) {
        let _ = self.tx.send(Command::Input(event));
    }

    /// Switch per-node timing on or off (off by default). The snapshot is
    /// published again right after the change.
    pub fn set_node_timing(&self, on: bool) {
        let _ = self.tx.send(Command::NodeTiming(on));
    }

    /// Number of recent pulses for the averages and maxima (default 120).
    pub fn set_timing_window(&self, pulses: usize) {
        let _ = self.tx.send(Command::TimingWindow(pulses));
    }

    fn request(&self, make: impl FnOnce(Sender<Result<(), FlowError>>) -> Command) -> Result<(), FlowError> {
        let (reply, answer) = mpsc::channel();
        self.tx.send(make(reply)).map_err(|_| FlowError::general("the workflow thread has ended"))?;
        answer.recv().map_err(|_| FlowError::general("the workflow thread has ended"))?
    }

    /// Stop the workflow (outputs are restored and published) and get the
    /// engine back, for example to inspect statistics.
    pub fn stop(mut self) -> Engine {
        self.shutdown().expect("workflow thread")
    }

    fn shutdown(&mut self) -> Option<Engine> {
        let thread = self.thread.take()?;
        let _ = self.tx.send(Command::Stop);
        thread.join().ok()
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn publish(engine: &Engine, shared: &RwLock<Arc<Snapshot>>) {
    let snap = Arc::new(engine.snapshot());
    match shared.write() {
        Ok(mut g) => *g = snap,
        Err(poisoned) => *poisoned.into_inner() = snap,
    }
}

fn run(mut engine: Engine, rx: Receiver<Command>, shared: Arc<RwLock<Arc<Snapshot>>>) -> Engine {
    let start = Instant::now();
    let now = || start.elapsed().as_secs_f64();
    loop {
        // Commands first, so a stop is never delayed by clock work.
        loop {
            match rx.try_recv() {
                Ok(Command::Stop) | Err(TryRecvError::Disconnected) => {
                    engine.advance_realtime(now());
                    engine.stop();
                    publish(&engine, &shared);
                    return engine;
                }
                Ok(Command::Press(node, reply)) => {
                    engine.advance_realtime(now());
                    let r = engine.press(&node);
                    publish(&engine, &shared);
                    let _ = reply.send(r);
                }
                Ok(Command::Edit(edit, reply)) => {
                    engine.advance_realtime(now());
                    let r = engine.apply_edit(&edit);
                    publish(&engine, &shared);
                    let _ = reply.send(r);
                }
                Ok(Command::Input(event)) => {
                    engine.advance_realtime(now());
                    let _ = engine.input(event);
                    publish(&engine, &shared);
                }
                Ok(Command::NodeTiming(on)) => {
                    engine.set_node_timing(on);
                    publish(&engine, &shared);
                }
                Ok(Command::TimingWindow(n)) => {
                    engine.set_timing_window(n);
                    publish(&engine, &shared);
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        if engine.advance_realtime(now()) > 0 {
            publish(&engine, &shared);
        }
        let wait = match engine.next_deadline() {
            Some(d) => Duration::from_secs_f64((d - now()).max(0.0)).min(MAX_IDLE),
            None => MAX_IDLE,
        };
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
    }
}
