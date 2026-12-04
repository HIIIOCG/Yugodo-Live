//! Input events sent into a workflow from the window (keyboard, focus), and
//! a per-workflow store nodes can use to share state (for example one
//! shortcut group for all Key Bind nodes).

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Something the window reports to the workflow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    Key(KeyEvent),
    /// The window lost keyboard focus. Keys held at that moment will never
    /// report their release, so nodes clear them.
    FocusLost,
}

/// One keyboard event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEvent {
    /// Physical key as a W3C UI Events `code` value: `"KeyA"`, `"Digit1"`,
    /// `"F1"`, `"Space"`, `"ArrowLeft"`, `"Numpad1"`, ... These are the names
    /// of winit's `KeyCode` variants (`format!("{code:?}")`), so they do not
    /// depend on the keyboard layout. Compared case-insensitively.
    pub key: String,
    pub state: KeyState,
    /// Auto-repeat while held (`winit::event::KeyEvent::repeat`).
    pub repeat: bool,
    /// Modifier keys held when the event happened.
    pub modifiers: Modifiers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState {
    Pressed,
    Released,
}

/// Modifier state. `ctrl` should also be set for Command on macOS when the
/// interface treats Command as Ctrl (yugodo does).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// Windows key / Command (when not mapped to `ctrl`).
    pub logo: bool,
}

impl KeyEvent {
    pub fn press(key: &str, modifiers: Modifiers) -> Self {
        KeyEvent { key: key.into(), state: KeyState::Pressed, repeat: false, modifiers }
    }
    pub fn release(key: &str, modifiers: Modifiers) -> Self {
        KeyEvent { key: key.into(), state: KeyState::Released, repeat: false, modifiers }
    }
}

/// State shared by the nodes of one workflow (one engine). Each type `T`
/// gets one instance, created on first use. Rebuilding a node after a
/// parameter edit keeps the same store.
#[derive(Default)]
pub struct Shared {
    map: Mutex<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
}

impl Shared {
    /// The shared `T` of this workflow.
    pub fn get<T: Any + Send + Sync + Default>(&self) -> Arc<T> {
        let mut map = self.map.lock().unwrap_or_else(|p| p.into_inner());
        let entry = map.entry(TypeId::of::<T>()).or_insert_with(|| Arc::new(T::default()));
        entry.clone().downcast::<T>().expect("type id matches")
    }
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Shared")
    }
}
