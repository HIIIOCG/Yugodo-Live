//! Local handoff from a native text bubble to a chat-capable panel.
//! A draft belongs to the one live panel the user handed it to. The panel
//! asks the user to send it and acknowledges adoption for that ticket only.
use serde::Serialize;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

const HEARTBEAT: Duration = Duration::from_secs(12);

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Draft {
    pub id: u64,
    pub text: String,
}

#[derive(Default)]
pub(crate) struct Bridge {
    panels: BTreeMap<String, Instant>,
    pending: Option<(String, Draft)>,
    sequence: u64,
}

pub(crate) type Shared = Arc<Mutex<Bridge>>;

pub(crate) fn lock(shared: &Shared) -> MutexGuard<'_, Bridge> {
    shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Bridge {
    fn expire(&mut self, now: Instant) {
        self.panels
            .retain(|_, seen| now.duration_since(*seen) < HEARTBEAT);
        if self
            .pending
            .as_ref()
            .is_some_and(|(ticket, _)| !self.panels.contains_key(ticket))
        {
            self.pending = None;
        }
    }

    pub(crate) fn poll(&mut self, ticket: &str, now: Instant) -> Option<Draft> {
        self.expire(now);
        self.panels.insert(ticket.to_string(), now);
        self.pending
            .as_ref()
            .filter(|(owner, _)| owner == ticket)
            .map(|(_, draft)| draft.clone())
    }

    pub(crate) fn available(&mut self, now: Instant) -> bool {
        self.expire(now);
        self.panels.len() == 1 && self.pending.is_none()
    }

    pub(crate) fn offer(&mut self, text: &str, now: Instant) -> Result<(), &'static str> {
        let text = text.trim();
        if text.is_empty() || text.chars().count() > 1200 {
            return Err("enter 1 to 1200 characters");
        }
        if !self.available(now) {
            return Err("open a single chat-capable Yugodo panel and finish its pending draft");
        }
        let ticket = self.panels.keys().next().expect("one active panel").clone();
        self.sequence += 1;
        self.pending = Some((
            ticket,
            Draft {
                id: self.sequence,
                text: text.to_string(),
            },
        ));
        Ok(())
    }

    pub(crate) fn ack(&mut self, ticket: &str, id: u64) {
        if self
            .pending
            .as_ref()
            .is_some_and(|(owner, draft)| owner == ticket && draft.id == id)
        {
            self.pending = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binds_drafts_to_the_only_active_chat_and_expires_them() {
        let mut bridge = Bridge::default();
        let now = Instant::now();
        bridge.poll("a", now);
        bridge.offer("hi", now).unwrap();
        assert!(bridge.poll("b", now).is_none());
        let id = bridge.poll("a", now).unwrap().id;
        bridge.ack("b", id);
        assert!(bridge.poll("a", now).is_some());
        bridge.ack("a", id);
        assert!(bridge.offer("ambiguous", now).is_err());
        let later = now + HEARTBEAT;
        assert!(bridge.poll("b", later).is_none());
        assert!(bridge.offer("new", later).is_ok());
        assert!(bridge.poll("b", later + HEARTBEAT).is_none());
    }
}
