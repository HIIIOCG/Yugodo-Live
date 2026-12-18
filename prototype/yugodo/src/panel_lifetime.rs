//! A panel owns only the hidden renderer that MCP launched for it. Each
//! mounted document holds a separate loopback response, even in a background tab.
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::control::{Command, WindowLink};

pub const RELOAD_GRACE: Duration = Duration::from_secs(10);
const PING: Duration = Duration::from_secs(1);
const MAX_PANELS: usize = 16;

pub type Shared = Arc<Mutex<Panels>>;

#[derive(Default)]
pub struct Panels {
    pub managed: bool,
    connections: usize,
    empty_since: Option<Instant>,
}

impl Panels {
    fn attach(&mut self) -> bool {
        if !self.managed || self.connections >= MAX_PANELS {
            return false;
        }
        self.connections += 1;
        self.empty_since = None;
        true
    }

    fn detach(&mut self, now: Instant) -> bool {
        self.connections -= 1;
        if self.connections == 0 && self.managed {
            self.empty_since = Some(now);
            return true;
        }
        false
    }

    pub fn ready(&self, now: Instant) -> bool {
        self.managed && self.empty_since.is_some_and(|t| now.duration_since(t) >= RELOAD_GRACE)
    }
}

/// Register before answering the request. A reload then cancels pending
/// cleanup even while this response's writer thread is still starting.
pub struct Connection(WindowLink);

impl Connection {
    pub fn new(link: &WindowLink) -> Option<Self> {
        let mut panels = link.panels.lock().unwrap_or_else(|e| e.into_inner());
        panels.attach().then(|| Self(link.clone()))
    }

    pub fn serve(&self, mut out: Box<dyn Write + Send>, headers: String) {
        if out.write_all(headers.as_bytes()).is_err() { return; }
        // Probe the socket as well as host teardown: a crashed host runs no JS.
        while out.write_all(b"\n").and_then(|()| out.flush()).is_ok() {
            std::thread::sleep(PING);
            if !self.0.panels.lock().unwrap_or_else(|e| e.into_inner()).managed { break; }
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let last = self.0.panels.lock().unwrap_or_else(|e| e.into_inner()).detach(Instant::now());
        if last {
            let link = self.0.clone();
            let _ = std::thread::Builder::new().name("panel close grace".into()).spawn(move || {
                std::thread::sleep(RELOAD_GRACE);
                // Older panels use only the picture stream. Leave an active
                // legacy viewer alone, including during a rolling update.
                loop {
                    if !link.panels.lock().unwrap_or_else(|e| e.into_inner()).ready(Instant::now()) { return; }
                    if crate::panel_direct::hub().viewers() == 0 {
                        let _ = link.send(Command::LastPanelClosed);
                        return;
                    }
                    std::thread::sleep(PING);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_panel_of_a_managed_renderer_can_close_it() {
        let mut p = Panels::default();
        let start = Instant::now();
        assert!(!p.attach());
        p.managed = true;
        assert!(!p.ready(start + RELOAD_GRACE));
        assert!(p.attach());
        assert!(p.attach());
        assert!(!p.detach(start));
        assert!(!p.ready(start + RELOAD_GRACE));
        assert!(p.detach(start));
        assert!(!p.ready(start + RELOAD_GRACE / 2));
        assert!(p.attach()); // A page reload won the race.
        assert!(!p.ready(start + RELOAD_GRACE));
        assert!(p.detach(start + RELOAD_GRACE));
        assert!(p.ready(start + RELOAD_GRACE * 2));
        p.managed = false; // User showed the native window.
        assert!(!p.ready(start + RELOAD_GRACE * 2));
    }
}

