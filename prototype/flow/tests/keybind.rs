//! Key Bind node: every mode, modifier matching, masks and focus loss.

use flow::keybind::{BindingState, eased_value, group};
use flow::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

// ---- helpers ------------------------------------------------------------------------

/// Fixed expressions, standing in for a face-tracking or idle source.
struct Fixed;
impl NodeImpl for Fixed {
    fn compute(&mut self, _cx: &ComputeCtx) -> Result<Vec<Data>, String> {
        let expressions: BTreeMap<String, f32> =
            [("blink", 0.8), ("lookUp", 0.4), ("aa", 0.5), ("happy", 0.3)].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        Ok(vec![Data::Motion(Arc::new(Motion { expressions, ..Motion::default() }))])
    }
}

static LOG: Mutex<Vec<(String, f64)>> = Mutex::new(Vec::new());
struct Recorder(String);
impl NodeImpl for Recorder {
    fn on_event(&mut self, _port: &str, cx: &mut EventCtx) -> Result<(), String> {
        LOG.lock().unwrap().push((self.0.clone(), cx.pulse.time));
        Ok(())
    }
}

fn registry() -> Arc<Registry> {
    let mut r = Registry::builtin();
    r.register(NodeType {
        kind: "test.fixed",
        label: "fixed",
        category: "test",
        description: "",
        params: vec![],
        inputs: vec![],
        outputs: vec![PortSpec::data("motion", "motion", DataType::Motion)],
        build: |_| Ok(Box::new(Fixed)),
    })
    .unwrap();
    r.register(NodeType {
        kind: "test.recorder",
        label: "recorder",
        category: "test",
        description: "",
        params: vec![],
        inputs: vec![PortSpec::event("enter", "Enter")],
        outputs: vec![],
        build: |cx| Ok(Box::new(Recorder(cx.id.to_string()))),
    })
    .unwrap();
    Arc::new(r)
}

/// clock (30 Hz) -> apply.expression <- keybind.expressions <- fixed, plus
/// the given Key Bind nodes. Returns the engine and the bindings' indices.
fn setup(binds: &[(&str, Vec<(&str, Value)>)]) -> (Engine, Vec<usize>) {
    let mut wf = Workflow::new("keys");
    wf.node("clock", "clock", &[("hz", json!(30))])
        .node("base", "test.fixed", &[])
        .node("kb_expr", "keybind.expressions", &[])
        .node("face", "apply.expression", &[])
        .link("base.motion", "kb_expr.base")
        .link("kb_expr.motion", "face.motion")
        .link("clock.tick", "face.enter");
    let mut idx = Vec::new();
    for (id, params) in binds {
        idx.push(wf.nodes.len());
        let p: Vec<(&str, Value)> = params.clone();
        wf.node(id, "input.key_bind", &p);
    }
    let e = Engine::new(wf, registry(), std::env::temp_dir()).unwrap_or_else(|e| panic!("{e:?}"));
    (e, idx)
}

fn st(e: &Engine, i: usize) -> BindingState {
    group(e.shared()).state(i).unwrap()
}

fn out(e: &Engine, i: usize) -> f32 {
    st(e, i).output
}

fn m(ctrl: bool, shift: bool) -> Modifiers {
    Modifiers { ctrl, shift, ..Modifiers::default() }
}

fn press(e: &mut Engine, key: &str, mods: Modifiers) {
    e.input(InputEvent::Key(KeyEvent::press(key, mods))).unwrap();
}

fn release(e: &mut Engine, key: &str, mods: Modifiers) {
    e.input(InputEvent::Key(KeyEvent::release(key, mods))).unwrap();
}

/// Advance one 30 Hz tick.
fn tick(e: &mut Engine) {
    let t = e.now() + 1.0 / 30.0;
    e.advance_to(t);
}

fn binary(key: &str, mode: &str) -> Vec<(&'static str, Value)> {
    vec![("key", json!(key)), ("mode", json!(mode)), ("binary", json!(true))]
}

// ---- matching -------------------------------------------------------------------------

#[test]
fn ctrl_and_shift_must_match_exactly() {
    let mut p = binary("KeyA", "hold");
    p.push(("ctrl", json!(true)));
    let (mut e, i) = setup(&[("kb", p)]);
    e.advance_to(0.0);
    for mods in [m(false, false), m(true, true), m(false, true), Modifiers { ctrl: true, alt: true, ..Default::default() }, Modifiers { ctrl: true, logo: true, ..Default::default() }] {
        press(&mut e, "KeyA", mods);
        tick(&mut e);
        assert_eq!(out(&e, i[0]), 0.0, "{mods:?} must not match Ctrl+A");
        release(&mut e, "KeyA", mods);
    }
    press(&mut e, "keya", m(true, false)); // key names compare case-insensitively
    tick(&mut e);
    assert_eq!(out(&e, i[0]), 1.0);
    // Other keys do nothing.
    release(&mut e, "KeyB", m(false, false));
    tick(&mut e);
    assert_eq!(out(&e, i[0]), 1.0);
}

#[test]
fn unassigned_key_never_matches() {
    let (mut e, i) = setup(&[("kb", vec![("binary", json!(true))])]);
    press(&mut e, "", m(false, false));
    press(&mut e, "KeyA", m(false, false));
    tick(&mut e);
    assert_eq!(out(&e, i[0]), 0.0);
}

// ---- modes ---------------------------------------------------------------------------------

#[test]
fn hold_follows_the_key_and_ignores_repeats() {
    let mut p = binary("KeyH", "hold");
    p.push(("shift", json!(true)));
    let (mut e, i) = setup(&[("kb", p)]);
    press(&mut e, "KeyH", m(false, true));
    tick(&mut e);
    assert_eq!(out(&e, i[0]), 1.0);
    // Auto-repeat while held changes nothing.
    let mut rep = KeyEvent::press("KeyH", m(false, true));
    rep.repeat = true;
    e.input(InputEvent::Key(rep)).unwrap();
    tick(&mut e);
    assert_eq!(out(&e, i[0]), 1.0);
    // Shift went up first: the release arrives without Shift and still releases.
    release(&mut e, "KeyH", m(false, false));
    tick(&mut e);
    assert_eq!(out(&e, i[0]), 0.0);
}

#[test]
fn trigger_toggles_on_each_press() {
    let (mut e, i) = setup(&[("kb", binary("KeyT", "trigger"))]);
    press(&mut e, "KeyT", m(false, false));
    release(&mut e, "KeyT", m(false, false));
    tick(&mut e);
    assert_eq!(out(&e, i[0]), 1.0, "stays on after release");
    press(&mut e, "KeyT", m(false, false));
    tick(&mut e);
    assert_eq!(out(&e, i[0]), 0.0, "second press turns it off");
}

#[test]
fn solo_switches_and_suppresses_the_rest() {
    let (mut e, i) = setup(&[("s1", binary("Digit1", "solo")), ("s2", binary("Digit2", "solo")), ("t", binary("KeyT", "trigger"))]);
    let (s1, s2, t) = (i[0], i[1], i[2]);
    press(&mut e, "KeyT", m(false, false));
    tick(&mut e);
    assert_eq!(out(&e, t), 1.0);

    press(&mut e, "Digit1", m(false, false));
    tick(&mut e);
    assert_eq!((out(&e, s1), out(&e, s2), out(&e, t)), (1.0, 0.0, 0.0), "Solo silences the trigger");
    assert!(st(&e, t).triggered, "the suppressed toggle stays latched");

    press(&mut e, "Digit2", m(false, false));
    tick(&mut e);
    assert_eq!((out(&e, s1), out(&e, s2), out(&e, t)), (0.0, 1.0, 0.0), "another Solo takes over");

    press(&mut e, "Digit2", m(false, false));
    tick(&mut e);
    assert_eq!((out(&e, s1), out(&e, s2), out(&e, t)), (0.0, 0.0, 1.0), "Solo off: the latched toggle resumes");
}

#[test]
fn on_value_scales_the_output() {
    let mut p = binary("KeyV", "hold");
    p.push(("on_value", json!(0.6)));
    let (mut e, i) = setup(&[("kb", p)]);
    press(&mut e, "KeyV", m(false, false));
    tick(&mut e);
    assert!((out(&e, i[0]) - 0.6).abs() < 1e-6);
}

#[test]
fn smooth_eases_and_binary_jumps() {
    let smooth = vec![("key", json!("KeyS")), ("mode", json!("hold")), ("smooth", json!(0.5))];
    let (mut e, i) = setup(&[("smooth", smooth), ("bin", binary("KeyS", "hold"))]);
    e.advance_to(0.0);
    press(&mut e, "KeyS", m(false, false));
    let mut expected = 0.0f32;
    let mut last = 0.0;
    for _ in 0..10 {
        tick(&mut e);
        expected = eased_value(expected, 1.0, 0.5, 1.0 / 30.0);
        let v = out(&e, i[0]);
        assert!((v - expected).abs() < 1e-5, "{v} vs {expected}");
        assert!(v > last && v < 1.0, "rises gradually");
        last = v;
        assert_eq!(out(&e, i[1]), 1.0, "binary jumps at once");
    }
    // Long enough: reaches exactly 1, then eases back down after release.
    for _ in 0..60 {
        tick(&mut e);
    }
    assert_eq!(out(&e, i[0]), 1.0);
    release(&mut e, "KeyS", m(false, false));
    tick(&mut e);
    let v = out(&e, i[0]);
    assert!(v > 0.0 && v < 1.0, "eases out: {v}");
    assert_eq!(out(&e, i[1]), 0.0);
}

#[test]
fn first_exclusive_wins() {
    let mut x1 = binary("KeyX", "trigger");
    x1.push(("exclusive", json!(true)));
    let mut x2 = binary("KeyY", "trigger");
    x2.push(("exclusive", json!(true)));
    let (mut e, i) = setup(&[("plain", binary("KeyP", "trigger")), ("x1", x1), ("x2", x2)]);
    let (plain, x1, x2) = (i[0], i[1], i[2]);
    press(&mut e, "KeyP", m(false, false));
    press(&mut e, "KeyY", m(false, false));
    tick(&mut e);
    assert_eq!((out(&e, plain), out(&e, x1), out(&e, x2)), (0.0, 0.0, 1.0), "the active exclusive alone counts");
    press(&mut e, "KeyX", m(false, false));
    tick(&mut e);
    assert_eq!((out(&e, plain), out(&e, x1), out(&e, x2)), (0.0, 1.0, 0.0), "the first exclusive in file order wins");
    press(&mut e, "KeyX", m(false, false));
    press(&mut e, "KeyY", m(false, false));
    tick(&mut e);
    assert_eq!((out(&e, plain), out(&e, x1), out(&e, x2)), (1.0, 0.0, 0.0));
}

// ---- masks and expressions --------------------------------------------------------------

fn expressions(e: &Engine) -> BTreeMap<String, f32> {
    e.snapshot().expressions(0).cloned().unwrap()
}

#[test]
fn eyes_and_mouth_masks_on_expressions() {
    let mut smile = binary("KeyE", "trigger");
    smile.extend([("expression", json!("happy")), ("on_value", json!(0.9)), ("eyes", json!(true))]);
    let mut talk = binary("KeyM", "trigger");
    talk.extend([("expression", json!("Surprised")), ("mouth", json!(true))]);
    let mut wink = binary("KeyW", "trigger");
    wink.extend([("expression", json!("BLINK")), ("on_value", json!(0.5)), ("eyes", json!(true))]);
    let (mut e, i) = setup(&[("smile", smile), ("talk", talk), ("wink", wink)]);
    tick(&mut e);
    let base = expressions(&e);
    assert_eq!(base["blink"], 0.8);
    assert_eq!(base["happy"], 0.3);

    // Eyes mask: blink and lookUp go to 0, mouth and others stay, happy is raised.
    press(&mut e, "KeyE", m(false, false));
    tick(&mut e);
    let x = expressions(&e);
    assert_eq!((x["blink"], x["lookUp"], x["aa"]), (0.0, 0.0, 0.5));
    assert!((x["happy"] - 0.9).abs() < 1e-6);

    // Mouth mask too; an expression missing from the base is added.
    press(&mut e, "KeyM", m(false, false));
    tick(&mut e);
    let x = expressions(&e);
    assert_eq!((x["blink"], x["aa"], x["Surprised"]), (0.0, 0.0, 1.0));

    // A masked expression that a binding drives keeps the binding's value
    // (name matched loosely: "BLINK" -> "blink").
    press(&mut e, "KeyW", m(false, false));
    tick(&mut e);
    let x = expressions(&e);
    assert!((x["blink"] - 0.5).abs() < 1e-6, "{x:?}");
    assert_eq!(x["lookUp"], 0.0);

    // All off: the base comes back unchanged.
    for k in ["KeyE", "KeyM", "KeyW"] {
        press(&mut e, k, m(false, false));
    }
    tick(&mut e);
    let x = expressions(&e);
    assert_eq!((x["blink"], x["lookUp"], x["aa"], x["happy"]), (0.8, 0.4, 0.5, 0.3));
    assert_eq!(x.get("Surprised"), None);
    let _ = i;
}

#[test]
fn value_output_drives_a_blend_weight() {
    // Key Bind value as a weight: blend between base and base-with-happy=1 via expressions.
    let mut wf = Workflow::new("weight");
    wf.node("clock", "clock", &[("hz", json!(30))])
        .node("base", "test.fixed", &[])
        .node("kb", "input.key_bind", &[("key", json!("KeyQ")), ("binary", json!(true)), ("on_value", json!(0.25))])
        .node("mix", "blend.motion", &[("weight", json!(0.0))])
        .node("face", "apply.expression", &[])
        .link("base.motion", "mix.a")
        .link("kb.value", "mix.weight")
        .link("mix.motion", "face.motion")
        .link("clock.tick", "face.enter");
    let mut e = Engine::new(wf, registry(), std::env::temp_dir()).unwrap();
    e.input(InputEvent::Key(KeyEvent::press("KeyQ", Modifiers::default()))).unwrap();
    tick(&mut e);
    // Only A connected: blend passes A through; the weight is still pulled,
    // once per pulse (ticks at 0 and 1/30 s).
    assert_eq!(e.evaluations("kb"), Some(2));
    assert_eq!(group(e.shared()).state(2).unwrap().output, 0.25);
}

// ---- focus, events, stop, runtime ---------------------------------------------------------

#[test]
fn focus_loss_clears_held_keys_but_not_toggles() {
    let (mut e, i) = setup(&[("hold", binary("KeyH", "hold")), ("toggle", binary("KeyT", "trigger"))]);
    press(&mut e, "KeyH", m(false, false));
    press(&mut e, "KeyT", m(false, false));
    tick(&mut e);
    assert_eq!((out(&e, i[0]), out(&e, i[1])), (1.0, 1.0));
    e.input(InputEvent::FocusLost).unwrap();
    tick(&mut e);
    assert_eq!((out(&e, i[0]), out(&e, i[1])), (0.0, 1.0));
    assert!(!st(&e, i[0]).held);
}

#[test]
fn turning_on_fires_pressed_and_starts_a_pulse() {
    let mut wf = Workflow::new("pressed");
    wf.node("kb_ev", "input.key_bind", &[("key", json!("KeyR")), ("mode", json!("trigger"))])
        .node("kbrec", "test.recorder", &[])
        .link("kb_ev.pressed", "kbrec.enter");
    let mut e = Engine::new(wf, registry(), std::env::temp_dir()).unwrap();
    e.advance_to(0.5);
    let count = || LOG.lock().unwrap().iter().filter(|x| x.0 == "kbrec").count();
    press(&mut e, "KeyR", Modifiers::default());
    assert_eq!(count(), 1, "toggle on: one pulse");
    assert_eq!(e.pulses(), 1);
    press(&mut e, "KeyR", Modifiers::default());
    assert_eq!(count(), 1, "toggle off: no event");
    press(&mut e, "KeyZ", Modifiers::default());
    assert_eq!(e.pulses(), 1, "unmatched keys start no pulse");
}

#[test]
fn stop_resets_the_group() {
    let (mut e, i) = setup(&[("t", binary("KeyT", "trigger"))]);
    press(&mut e, "KeyT", m(false, false));
    tick(&mut e);
    assert_eq!(out(&e, i[0]), 1.0);
    e.stop();
    assert_eq!(st(&e, i[0]), BindingState::default());
    assert!(e.input(InputEvent::FocusLost).is_err());
}

#[test]
fn edit_keeps_state_and_applies_new_settings() {
    let (mut e, i) = setup(&[("t", binary("KeyT", "trigger"))]);
    press(&mut e, "KeyT", m(false, false));
    tick(&mut e);
    let reg = registry();
    let edit = e.workflow().edit_for(&reg, "t", "on_value", json!(0.4)).unwrap();
    e.apply_edit(&edit).unwrap();
    tick(&mut e);
    assert!((out(&e, i[0]) - 0.4).abs() < 1e-6, "still on, new On Value");
    let edit = e.workflow().edit_for(&reg, "t", "key", json!("KeyU")).unwrap();
    e.apply_edit(&edit).unwrap();
    press(&mut e, "KeyT", m(false, false));
    tick(&mut e);
    assert!(st(&e, i[0]).triggered, "the old key no longer toggles it");
    press(&mut e, "KeyU", m(false, false));
    tick(&mut e);
    assert!(!st(&e, i[0]).triggered);
}

#[test]
fn runtime_accepts_input_without_blocking() {
    let (e, i) = setup(&[("t", binary("KeyT", "trigger"))]);
    let rt = Runtime::start(e);
    rt.input(InputEvent::Key(KeyEvent::press("KeyT", Modifiers::default())));
    std::thread::sleep(std::time::Duration::from_millis(150));
    let snap = rt.latest();
    assert_eq!(snap.expressions(0).map(|x| x["happy"]), Some(0.3), "no expression on this binding, base passes");
    let e = rt.stop();
    assert_eq!(st(&e, i[0]), BindingState::default(), "stop reset the group");
}

#[test]
fn key_bind_settings_are_validated() {
    let mut wf = Workflow::new("bad");
    wf.node("kb", "input.key_bind", &[("mode", json!("toggle"))]);
    let err = Engine::new(wf, registry(), std::env::temp_dir()).err().unwrap();
    assert!(err[0].message.contains("does not accept"), "{err:?}");
    let mut wf = Workflow::new("bad2");
    wf.node("kb", "input.key_bind", &[("smooth", json!(2.0))]);
    assert!(Engine::new(wf, registry(), std::env::temp_dir()).is_err());
}

// ---- Alt / Meta and digit keys -------------------------------------------------------------

fn alt() -> Modifiers {
    Modifiers { alt: true, ..Modifiers::default() }
}

#[test]
fn alt_digit_hold_shortcuts() {
    // The default expression shortcuts: Alt+1 .. Alt+7, Hold.
    let binds: Vec<(String, Vec<(&str, Value)>)> = (1..=7)
        .map(|d| (format!("alt{d}"), vec![("key", json!(format!("Digit{d}"))), ("alt", json!(true)), ("binary", json!(true))]))
        .collect();
    let refs: Vec<(&str, Vec<(&str, Value)>)> = binds.iter().map(|(id, p)| (id.as_str(), p.clone())).collect();
    let (mut e, i) = setup(&refs);
    for (k, &idx) in i.iter().enumerate() {
        let key = format!("Digit{}", k + 1);
        press(&mut e, &key, alt());
        tick(&mut e);
        assert_eq!(out(&e, idx), 1.0, "Alt+{} on", k + 1);
        for (other, &j) in i.iter().enumerate() {
            if other != k {
                assert_eq!(out(&e, j), 0.0, "only Alt+{} is on", k + 1);
            }
        }
        // Alt goes up first: the digit's release arrives without Alt and still releases.
        release(&mut e, "AltLeft", Modifiers::default());
        release(&mut e, &key, Modifiers::default());
        tick(&mut e);
        assert_eq!(out(&e, idx), 0.0, "Alt+{} off after releasing Alt first", k + 1);
    }
}

#[test]
fn alt_and_meta_match_exactly() {
    let mut p_alt = binary("Digit1", "hold");
    p_alt.push(("alt", json!(true)));
    let mut p_meta = binary("Digit2", "hold");
    p_meta.push(("meta", json!(true)));
    let (mut e, i) = setup(&[("a", p_alt), ("m", p_meta), ("plain", binary("Digit3", "hold"))]);
    let (a, m, plain) = (i[0], i[1], i[2]);
    // Alt+1 needs Alt and nothing else.
    for mods in [Modifiers::default(), Modifiers { alt: true, ctrl: true, ..Default::default() }, Modifiers { alt: true, shift: true, ..Default::default() }, Modifiers { alt: true, logo: true, ..Default::default() }] {
        press(&mut e, "Digit1", mods);
        tick(&mut e);
        assert_eq!(out(&e, a), 0.0, "{mods:?} must not match Alt+1");
        release(&mut e, "Digit1", mods);
    }
    // Meta (Windows key / Command) is its own modifier.
    press(&mut e, "Digit2", alt());
    tick(&mut e);
    assert_eq!(out(&e, m), 0.0, "Alt is not Meta");
    release(&mut e, "Digit2", alt());
    press(&mut e, "Digit2", Modifiers { logo: true, ..Default::default() });
    tick(&mut e);
    assert_eq!(out(&e, m), 1.0, "Meta+2");
    release(&mut e, "Digit2", Modifiers::default());
    // A binding without modifiers ignores the key while Alt is held.
    press(&mut e, "Digit3", alt());
    tick(&mut e);
    assert_eq!(out(&e, plain), 0.0);
    press(&mut e, "Digit3", Modifiers::default());
    tick(&mut e);
    assert_eq!(out(&e, plain), 1.0);
}

#[test]
fn digit_names_and_number_pad() {
    // A binding written as "1" is the main-keyboard Digit1; events may also say "1".
    let mut short = binary("1", "hold");
    short.push(("alt", json!(true)));
    let mut long = binary("Digit2", "hold");
    long.push(("alt", json!(true)));
    let (mut e, i) = setup(&[("short", short), ("long", long), ("pad", binary("Numpad1", "hold"))]);
    press(&mut e, "Digit1", alt());
    press(&mut e, "2", alt());
    tick(&mut e);
    assert_eq!((out(&e, i[0]), out(&e, i[1])), (1.0, 1.0));
    release(&mut e, "1", Modifiers::default());
    release(&mut e, "Digit2", Modifiers::default());
    tick(&mut e);
    assert_eq!((out(&e, i[0]), out(&e, i[1])), (0.0, 0.0));
    // The number pad is a different key.
    press(&mut e, "Numpad1", alt());
    tick(&mut e);
    assert_eq!(out(&e, i[0]), 0.0, "Numpad1 is not Digit1");
    press(&mut e, "Numpad1", Modifiers::default());
    tick(&mut e);
    assert_eq!(out(&e, i[2]), 1.0);
    assert_eq!(flow::keybind::normalize_key(" KeyA "), "keya");
    assert_eq!(flow::keybind::normalize_key("a"), "keya");
    assert_eq!(flow::keybind::normalize_key("7"), "digit7");
    assert_eq!(flow::keybind::normalize_key("F1"), "f1");
}

// ---- groups (one shortcut set per character) -------------------------------------------------

/// Two characters: group 0 -> character 0, group 1 -> character 1, each with
/// its own Key Bind Expressions node over the same base.
fn two_characters(binds: &[(&str, Vec<(&str, Value)>)]) -> (Engine, Vec<usize>) {
    let mut wf = Workflow::new("two");
    wf.node("clock", "clock", &[("hz", json!(30))])
        .node("base", "test.fixed", &[])
        .node("kb0", "keybind.expressions", &[("group", json!(0))])
        .node("kb1", "keybind.expressions", &[("group", json!(1))])
        .node("face0", "apply.expression", &[("character", json!(0))])
        .node("face1", "apply.expression", &[("character", json!(1))])
        .link("base.motion", "kb0.base")
        .link("base.motion", "kb1.base")
        .link("kb0.motion", "face0.motion")
        .link("kb1.motion", "face1.motion")
        .link("clock.tick", "face0.enter")
        .link("face0.end", "face1.enter");
    let mut idx = Vec::new();
    for (id, params) in binds {
        idx.push(wf.nodes.len());
        wf.node(id, "input.key_bind", params);
    }
    (Engine::new(wf, registry(), std::env::temp_dir()).unwrap_or_else(|e| panic!("{e:?}")), idx)
}

fn with(mut p: Vec<(&'static str, Value)>, extra: &[(&'static str, Value)]) -> Vec<(&'static str, Value)> {
    p.extend(extra.iter().cloned());
    p
}

#[test]
fn solo_only_silences_its_own_group() {
    let (mut e, i) = two_characters(&[
        ("solo0", with(binary("Digit1", "solo"), &[("group", json!(0))])),
        ("solo1", with(binary("Digit2", "solo"), &[("group", json!(1))])),
        ("t0", with(binary("KeyA", "trigger"), &[("group", json!(0))])),
        ("t1", with(binary("KeyB", "trigger"), &[("group", json!(1))])),
    ]);
    let (s0, s1, t0, t1) = (i[0], i[1], i[2], i[3]);
    press(&mut e, "KeyA", m(false, false));
    press(&mut e, "KeyB", m(false, false));
    tick(&mut e);
    assert_eq!((out(&e, t0), out(&e, t1)), (1.0, 1.0));

    // Character 0's Solo mutes character 0's other shortcuts only.
    press(&mut e, "Digit1", m(false, false));
    tick(&mut e);
    assert_eq!((out(&e, s0), out(&e, t0), out(&e, s1), out(&e, t1)), (1.0, 0.0, 0.0, 1.0));

    // Character 1's Solo does not switch character 0's Solo off.
    press(&mut e, "Digit2", m(false, false));
    tick(&mut e);
    assert_eq!((out(&e, s0), out(&e, t0), out(&e, s1), out(&e, t1)), (1.0, 0.0, 1.0, 0.0));
    assert!(st(&e, s0).triggered, "a Solo in another group leaves this one on");

    press(&mut e, "Digit1", m(false, false));
    tick(&mut e);
    assert_eq!((out(&e, s0), out(&e, t0), out(&e, s1), out(&e, t1)), (0.0, 1.0, 1.0, 0.0));
}

#[test]
fn exclusive_and_masks_stay_in_their_group() {
    let (mut e, i) = two_characters(&[
        ("x0", with(binary("KeyX", "trigger"), &[("group", json!(0)), ("exclusive", json!(true)), ("eyes", json!(true)), ("expression", json!("happy"))])),
        ("p1", with(binary("KeyP", "trigger"), &[("group", json!(1)), ("expression", json!("happy")), ("on_value", json!(0.5))])),
    ]);
    press(&mut e, "KeyX", m(false, false));
    press(&mut e, "KeyP", m(false, false));
    tick(&mut e);
    assert_eq!((out(&e, i[0]), out(&e, i[1])), (1.0, 0.5), "an Exclusive in group 0 does not suppress group 1");
    let snap = e.snapshot();
    let c0 = snap.expressions(0).unwrap();
    let c1 = snap.expressions(1).unwrap();
    // Character 0: eyes locked, happy raised by its own binding.
    assert_eq!((c0["blink"], c0["lookUp"], c0["happy"]), (0.0, 0.0, 1.0));
    // Character 1: no eye lock, happy from its own binding only.
    assert_eq!((c1["blink"], c1["lookUp"], c1["happy"]), (0.8, 0.4, 0.5));
}

#[test]
fn missing_group_means_group_zero() {
    // Old workflows have no `group` anywhere: everything is group 0, as before.
    let (mut e, i) = setup(&[("s", binary("Digit1", "solo")), ("t", binary("KeyT", "trigger"))]);
    press(&mut e, "KeyT", m(false, false));
    press(&mut e, "Digit1", m(false, false));
    tick(&mut e);
    assert_eq!((out(&e, i[0]), out(&e, i[1])), (1.0, 0.0), "Solo still silences the other binding");
    assert_eq!(group(e.shared()).state(i[0]).map(|s| s.triggered), Some(true));
    // A group-1 binding next to it is not affected by the group-0 Solo.
    let (mut e, i) = setup(&[("s", binary("Digit1", "solo")), ("t", with(binary("KeyT", "trigger"), &[("group", json!(1))]))]);
    press(&mut e, "KeyT", m(false, false));
    press(&mut e, "Digit1", m(false, false));
    tick(&mut e);
    assert_eq!((out(&e, i[0]), out(&e, i[1])), (1.0, 1.0));
    // The default Key Bind Expressions node (group 0) ignores group 1's expression.
    let (mut e, _) = setup(&[("g1", with(binary("KeyE", "trigger"), &[("group", json!(1)), ("expression", json!("happy"))]))]);
    press(&mut e, "KeyE", m(false, false));
    tick(&mut e);
    assert_eq!(e.snapshot().expressions(0).unwrap()["happy"], 0.3, "base value, untouched");
}

// ---- enabled ------------------------------------------------------------------------------------

#[test]
fn disabling_a_key_bind_releases_it_and_ignores_keys() {
    let reg = registry();
    let smooth = vec![("key", json!("Digit1")), ("alt", json!(true)), ("mode", json!("hold")), ("smooth", json!(0.8))];
    let (mut e, i) = setup(&[("h", smooth), ("t", binary("KeyT", "trigger"))]);
    let (h, t) = (i[0], i[1]);
    press(&mut e, "Digit1", alt());
    press(&mut e, "KeyT", m(false, false));
    for _ in 0..5 {
        tick(&mut e);
    }
    assert!(out(&e, h) > 0.0 && out(&e, t) == 1.0);

    // Off while held: released and neutral at once (no easing out).
    for id in ["h", "t"] {
        let edit = e.workflow().edit_for(&reg, id, "enabled", json!(false)).unwrap();
        e.apply_edit(&edit).unwrap();
    }
    assert_eq!((st(&e, h), st(&e, t)), (BindingState::default(), BindingState::default()));
    tick(&mut e);
    assert_eq!((out(&e, h), out(&e, t)), (0.0, 0.0));
    // Keys do nothing while off.
    press(&mut e, "KeyT", m(false, false));
    press(&mut e, "Digit1", alt());
    tick(&mut e);
    assert_eq!((out(&e, h), out(&e, t)), (0.0, 0.0));
    assert!(!st(&e, t).triggered && !st(&e, h).held);

    // Back on: a clean start; the presses made while off are not replayed.
    for id in ["h", "t"] {
        let edit = e.workflow().edit_for(&reg, id, "enabled", json!(true)).unwrap();
        e.apply_edit(&edit).unwrap();
    }
    tick(&mut e);
    assert_eq!((out(&e, h), out(&e, t)), (0.0, 0.0));
    press(&mut e, "KeyT", m(false, false));
    tick(&mut e);
    assert_eq!(out(&e, t), 1.0, "works again");
}

#[test]
fn disabling_the_expressions_node_silences_that_characters_group() {
    let reg = registry();
    let (mut e, i) = two_characters(&[
        ("a0", with(binary("Digit1", "hold"), &[("alt", json!(true)), ("group", json!(0)), ("expression", json!("happy"))])),
        ("a1", with(binary("Digit1", "hold"), &[("alt", json!(true)), ("group", json!(1)), ("expression", json!("happy")), ("eyes", json!(true))])),
        ("s1", with(binary("Digit9", "solo"), &[("group", json!(1))])),
    ]);
    let (a0, a1, s1) = (i[0], i[1], i[2]);
    press(&mut e, "Digit1", alt());
    tick(&mut e);
    assert_eq!((out(&e, a0), out(&e, a1)), (1.0, 1.0));

    // Character 1 hidden: switch its Key Bind Expressions node off.
    let edit = e.workflow().edit_for(&reg, "kb1", "enabled", json!(false)).unwrap();
    e.apply_edit(&edit).unwrap();
    assert_eq!(st(&e, a1), BindingState::default(), "released at once");
    tick(&mut e);
    let snap = e.snapshot();
    assert_eq!(out(&e, a0), 1.0, "character 0 is untouched");
    assert_eq!(out(&e, a1), 0.0);
    let c1 = snap.expressions(1).unwrap();
    assert_eq!((c1["happy"], c1["blink"]), (0.3, 0.8), "base passes through: no expression, no eye mask");
    assert_eq!(snap.expressions(0).unwrap()["happy"], 1.0);
    // Group 1 ignores keys, including its Solo.
    press(&mut e, "Digit9", m(false, false));
    release(&mut e, "Digit1", Modifiers::default());
    press(&mut e, "Digit1", alt());
    tick(&mut e);
    assert_eq!((out(&e, a1), out(&e, s1)), (0.0, 0.0));
    assert!(!st(&e, s1).triggered);
    assert_eq!(out(&e, a0), 1.0);

    // Shown again: clean start, nothing replayed.
    let edit = e.workflow().edit_for(&reg, "kb1", "enabled", json!(true)).unwrap();
    e.apply_edit(&edit).unwrap();
    tick(&mut e);
    assert_eq!((out(&e, a1), out(&e, s1)), (0.0, 0.0));
    release(&mut e, "Digit1", Modifiers::default());
    press(&mut e, "Digit1", alt());
    tick(&mut e);
    assert_eq!((out(&e, a0), out(&e, a1)), (1.0, 1.0));
}

#[test]
fn disabled_from_the_start_and_pressed_event() {
    let mut wf = Workflow::new("off");
    wf.node("off_kb", "input.key_bind", &[("key", json!("KeyR")), ("mode", json!("trigger")), ("enabled", json!(false))])
        .node("off_rec", "test.recorder", &[])
        .link("off_kb.pressed", "off_rec.enter");
    let mut e = Engine::new(wf, registry(), std::env::temp_dir()).unwrap();
    press(&mut e, "KeyR", Modifiers::default());
    assert_eq!(e.pulses(), 0, "no pressed event, no pulse");
    assert_eq!(LOG.lock().unwrap().iter().filter(|x| x.0 == "off_rec").count(), 0);
}
