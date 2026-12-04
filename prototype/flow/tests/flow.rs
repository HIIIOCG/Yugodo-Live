use flow::*;
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use vrma::{HumanBone, math};

// ---- helpers ------------------------------------------------------------------

fn assets() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../motion-assets")
}

fn idle_available() -> bool {
    let ok = assets().join("chatvrm-idle-loop/idle_loop.vrma").exists();
    if !ok {
        eprintln!("skipped: motion-assets/chatvrm-idle-loop/idle_loop.vrma not found");
    }
    ok
}

/// (node id, event port, pulse time). Node ids are unique per test, so tests
/// running in parallel do not mix their entries.
static LOG: Mutex<Vec<(String, String, f64)>> = Mutex::new(Vec::new());

fn log_of(prefix: &str) -> Vec<(String, String, f64)> {
    LOG.lock().unwrap().iter().filter(|e| e.0.starts_with(prefix)).cloned().collect()
}

struct Recorder {
    id: String,
}

impl NodeImpl for Recorder {
    fn on_event(&mut self, port: &str, cx: &mut EventCtx) -> Result<(), String> {
        LOG.lock().unwrap().push((self.id.clone(), port.to_string(), cx.pulse.time));
        cx.fire("end");
        Ok(())
    }
    fn on_stop(&mut self) {
        LOG.lock().unwrap().push((self.id.clone(), "stop".into(), -1.0));
    }
}

/// Built-in nodes plus a test node, registered from outside the crate: adding
/// a node type needs no change in the engine.
fn registry() -> Arc<Registry> {
    let mut r = Registry::builtin();
    r.register(NodeType {
        kind: "test.recorder",
        label: "recorder",
        category: "test",
        description: "logs every event and passes it on",
        params: vec![],
        inputs: vec![PortSpec::event("enter", "Enter")],
        outputs: vec![PortSpec::event("end", "End")],
        build: |cx| Ok(Box::new(Recorder { id: cx.id.to_string() })),
    })
    .unwrap();
    r.register(NodeType {
        kind: "test.slow",
        label: "slow",
        category: "test",
        description: "sleeps `ms` milliseconds on Enter (only in pulse 0 when `first_only`), then passes the event on",
        params: vec![ParamSpec::float("ms", "ms", 0.0, 100.0, 3.0), ParamSpec::boolean("first_only", "first only", false)],
        inputs: vec![PortSpec::event("enter", "Enter")],
        outputs: vec![PortSpec::event("end", "End")],
        build: |cx| Ok(Box::new(Slow { ms: cx.params.f64("ms"), first_only: cx.params.bool("first_only") })),
    })
    .unwrap();
    Arc::new(r)
}

struct Slow {
    ms: f64,
    first_only: bool,
}

impl NodeImpl for Slow {
    fn on_event(&mut self, _port: &str, cx: &mut EventCtx) -> Result<(), String> {
        if !self.first_only || cx.pulse.index == 0 {
            std::thread::sleep(std::time::Duration::from_secs_f64(self.ms / 1000.0));
        }
        cx.fire("end");
        Ok(())
    }
}

fn engine(wf: Workflow) -> Engine {
    Engine::new(wf, registry(), assets()).unwrap_or_else(|e| panic!("workflow should compile: {e:?}"))
}

fn errors(wf: Workflow) -> String {
    match Engine::new(wf, registry(), assets()) {
        Ok(_) => panic!("workflow should be rejected"),
        Err(e) => e.iter().map(|e| e.to_string()).collect::<Vec<_>>().join("\n"),
    }
}

const IDLE: &str = "chatvrm-idle-loop/idle_loop.vrma";

/// clock -> pose apply and expression apply, both pulling the same blend of
/// the idle clip, so shared work is visible in the evaluation counters.
fn idle_workflow(hz: u32) -> Workflow {
    let mut wf = Workflow::new("idle");
    wf.node("clock", "clock", &[("hz", json!(hz))])
        .node("idle", "source.vrma", &[("path", json!(IDLE))])
        .node("w", "value.float", &[("value", json!(0.25))])
        .node("mix", "blend.motion", &[])
        .node("pose", "apply.pose", &[("character", json!(1))])
        .node("face", "apply.expression", &[("character", json!(1))])
        .link("idle.motion", "mix.a")
        .link("idle.motion", "mix.b")
        .link("w.value", "mix.weight")
        .link("mix.motion", "pose.motion")
        .link("mix.motion", "face.motion")
        .link("clock.tick", "pose.enter")
        .link("pose.end", "face.enter");
    wf
}

// ---- clock ----------------------------------------------------------------------

#[test]
fn clock_rates_are_exact_in_virtual_time() {
    for hz in [8u32, 12, 24, 30, 60] {
        let p = format!("rate{hz}_");
        let mut wf = Workflow::new("clock");
        wf.node(&format!("{p}clock"), "clock", &[("hz", json!(hz))])
            .node(&format!("{p}rec"), "test.recorder", &[])
            .link(&format!("{p}clock.tick"), &format!("{p}rec.enter"));
        let mut e = engine(wf);
        assert_eq!(e.advance_to(10.0), (10 * hz + 1) as usize, "{hz} Hz over 10 s, ticks at 0..=10");
        assert_eq!(e.ticks(&format!("{p}clock")), Some((10 * hz + 1) as u64));
        let times: Vec<f64> = log_of(&p).iter().map(|x| x.2).collect();
        for (k, t) in times.iter().enumerate() {
            assert!((t - k as f64 / hz as f64).abs() < 1e-9, "{hz} Hz tick {k} at {t}");
        }
    }
}

#[test]
fn two_clocks_interleave_in_time_order() {
    let mut wf = Workflow::new("two");
    wf.node("tc_fast", "clock", &[("hz", json!(24))])
        .node("tc_slow", "clock", &[("hz", json!(8))])
        .node("tc_a", "test.recorder", &[])
        .node("tc_b", "test.recorder", &[])
        .link("tc_fast.tick", "tc_a.enter")
        .link("tc_slow.tick", "tc_b.enter");
    let mut e = engine(wf);
    e.advance_to(1.0);
    let log = log_of("tc_");
    assert_eq!(log.iter().filter(|x| x.0 == "tc_a").count(), 25);
    assert_eq!(log.iter().filter(|x| x.0 == "tc_b").count(), 9);
    assert!(log.windows(2).all(|w| w[0].2 <= w[1].2), "pulses must run in time order");
}

#[test]
fn realtime_clock_rate_on_thread() {
    let mut wf = Workflow::new("rt");
    wf.node("rt_c60", "clock", &[("hz", json!(60))])
        .node("rt_c24", "clock", &[("hz", json!(24))])
        .node("rt_a", "test.recorder", &[])
        .node("rt_b", "test.recorder", &[])
        .link("rt_c60.tick", "rt_a.enter")
        .link("rt_c24.tick", "rt_b.enter");
    let rt = Runtime::start(engine(wf));
    std::thread::sleep(std::time::Duration::from_millis(1000));
    let e = rt.stop();
    let (n60, n24) = (e.ticks("rt_c60").unwrap(), e.ticks("rt_c24").unwrap());
    eprintln!("real time over ~1 s: 60 Hz -> {n60} ticks, 24 Hz -> {n24} ticks, skipped {}", e.skipped_ticks());
    // Ticks are scheduled on absolute deadlines; allow for thread start-up and a loaded test machine.
    assert!((57..=64).contains(&n60), "60 Hz gave {n60}");
    assert!((23..=27).contains(&n24), "24 Hz gave {n24}");
}

// ---- pulling ----------------------------------------------------------------------

#[test]
fn shared_dependencies_are_computed_once_per_pulse() {
    if !idle_available() {
        return;
    }
    let mut e = engine(idle_workflow(24));
    e.advance_to(1.0);
    assert_eq!(e.pulses(), 25);
    // Two apply nodes and two links into the blend, still one evaluation each per pulse.
    for node in ["idle", "w", "mix"] {
        assert_eq!(e.evaluations(node), Some(25), "{node}");
    }
    let snap = e.snapshot();
    let (bones, hips) = snap.pose(1).expect("pose written for character 1");
    assert_eq!(bones.len(), 22);
    assert!(hips.is_some());
    assert!(snap.expressions(1).is_some_and(|x| x.is_empty()), "the idle clip has no expressions");
    assert!(snap.errors.is_empty(), "{:?}", snap.errors);
}

#[test]
fn idle_source_matches_vrma_sampling() {
    if !idle_available() {
        return;
    }
    let mut wf = Workflow::new("direct");
    wf.node("clock", "clock", &[("hz", json!(30))])
        .node("idle", "source.vrma", &[("path", json!(IDLE)), ("speed", json!(1.0))])
        .node("pose", "apply.pose", &[])
        .link("idle.motion", "pose.motion")
        .link("clock.tick", "pose.enter");
    let mut e = engine(wf);
    e.advance_to(12.0); // past the clip end: looped
    let clip = vrma::Clip::load(&std::fs::read(assets().join(IDLE)).unwrap()).unwrap();
    let expected = clip.sample(12.0, vrma::Wrap::Loop);
    let snap = e.snapshot();
    let (bones, _) = snap.pose(0).unwrap();
    for (b, q) in &expected.bones {
        assert!(math::angle_between(*q, bones[b]) < 1e-5, "{b}");
    }
}

#[test]
fn blend_weight_input_overrides_parameter() {
    if !idle_available() {
        return;
    }
    // A = idle at t, B = idle shifted by 3 s; weight 0 must give exactly A, weight 1 exactly B.
    for (w, use_b) in [(0.0, false), (1.0, true)] {
        let mut wf = Workflow::new("blend");
        wf.node("clock", "clock", &[("hz", json!(8))])
            .node("a", "source.vrma", &[("path", json!(IDLE))])
            .node("b", "source.vrma", &[("path", json!(IDLE)), ("offset", json!(3.0))])
            .node("w", "value.float", &[("value", json!(w))])
            .node("mix", "blend.motion", &[("weight", json!(0.5))])
            .node("pose", "apply.pose", &[])
            .link("a.motion", "mix.a")
            .link("b.motion", "mix.b")
            .link("w.value", "mix.weight")
            .link("mix.motion", "pose.motion")
            .link("clock.tick", "pose.enter");
        let mut e = engine(wf);
        e.advance_to(1.0);
        let clip = vrma::Clip::load(&std::fs::read(assets().join(IDLE)).unwrap()).unwrap();
        let expected = clip.sample(if use_b { 4.0 } else { 1.0 }, vrma::Wrap::Loop);
        let snap = e.snapshot();
        let (bones, _) = snap.pose(0).unwrap();
        let q = bones[&HumanBone::Head];
        assert!(math::angle_between(q, expected.bones[&HumanBone::Head]) < 1e-5, "weight {w}");
    }
}

// ---- End ordering -------------------------------------------------------------------

#[test]
fn end_chains_run_depth_first_in_link_order() {
    let mut wf = Workflow::new("order");
    wf.node("ord_clock", "clock", &[("hz", json!(8))])
        .node("ord_a", "test.recorder", &[])
        .node("ord_b", "test.recorder", &[])
        .node("ord_c", "test.recorder", &[])
        .link("ord_clock.tick", "ord_a.enter")
        .link("ord_clock.tick", "ord_c.enter")
        .link("ord_a.end", "ord_b.enter");
    let mut e = engine(wf);
    e.advance_to(0.0);
    let order: Vec<String> = log_of("ord_").into_iter().map(|x| x.0).collect();
    // A's End reaches B before the clock's second link reaches C.
    assert_eq!(order, ["ord_a", "ord_b", "ord_c"]);
}

#[test]
fn apply_end_orders_writes_and_failure_blocks_end() {
    if !idle_available() {
        return;
    }
    let mut e = engine(idle_workflow(12));
    e.advance_to(0.5);
    let snap = e.snapshot();
    let pose = &snap.slots[&Slot { character: 1, channel: Channel::Pose }];
    let face = &snap.slots[&Slot { character: 1, channel: Channel::Expressions }];
    assert_eq!(pose.pulse, face.pulse, "same pulse");
    assert!(pose.seq < face.seq, "the expression apply runs after the pose apply's End");

    // Pose apply without a motion input fails: no write, no End, so the
    // expression apply behind it does not run either. The error is reported.
    let mut wf = Workflow::new("broken-branch");
    wf.node("clock", "clock", &[("hz", json!(8))])
        .node("idle", "source.vrma", &[("path", json!(IDLE))])
        .node("pose", "apply.pose", &[])
        .node("face", "apply.expression", &[])
        .link("idle.motion", "face.motion")
        .link("clock.tick", "pose.enter")
        .link("pose.end", "face.enter");
    let mut e = engine(wf);
    e.advance_to(1.0);
    let snap = e.snapshot();
    assert!(snap.slots.is_empty());
    assert!(snap.errors["pose"].contains("not connected"), "{:?}", snap.errors);
    assert_eq!(e.evaluations("idle"), Some(0), "nothing downstream ran, so nothing was pulled");
}

#[test]
fn disabled_apply_pulls_nothing_and_writes_nothing() {
    if !idle_available() {
        return;
    }
    let mut wf = idle_workflow(24);
    wf.nodes.iter_mut().find(|n| n.id == "pose").unwrap().params.insert("enabled".into(), json!(false));
    let mut e = engine(wf);
    e.advance_to(1.0);
    assert_eq!(e.evaluations("idle"), Some(0));
    assert!(e.snapshot().slots.is_empty());
}

// ---- stop and restore ------------------------------------------------------------------

#[test]
fn stop_restores_outputs_and_notifies_nodes() {
    if !idle_available() {
        return;
    }
    let mut wf = idle_workflow(30);
    wf.node("stop_rec", "test.recorder", &[]).link("face.end", "stop_rec.enter");
    let mut e = engine(wf);
    e.advance_to(0.5);
    assert_eq!(e.snapshot().slots.len(), 2);
    e.stop();
    let snap = e.snapshot();
    assert!(!snap.running);
    assert!(snap.slots.is_empty(), "the workflow wrote into empty slots, so stop empties them");
    assert!(log_of("stop_rec").iter().any(|x| x.1 == "stop"), "nodes are told about the stop");
    // Stopped engines do not run again.
    assert_eq!(e.advance_to(5.0), 0);
    assert!(e.press("clock").is_err());
}

#[test]
fn disabling_one_apply_restores_the_value_before_it() {
    if !idle_available() {
        return;
    }
    // Two pose applies for the same character: first from A (offset 0), then B (offset 3).
    let mut wf = Workflow::new("layers");
    wf.node("clock", "clock", &[("hz", json!(8))])
        .node("a", "source.vrma", &[("path", json!(IDLE))])
        .node("b", "source.vrma", &[("path", json!(IDLE)), ("offset", json!(3.0))])
        .node("first", "apply.pose", &[])
        .node("second", "apply.pose", &[])
        .link("a.motion", "first.motion")
        .link("b.motion", "second.motion")
        .link("clock.tick", "first.enter")
        .link("first.end", "second.enter");
    let reg = registry();
    let mut e = Engine::new(wf.clone(), reg.clone(), assets()).unwrap();
    e.advance_to(1.0);
    assert_eq!(e.snapshot().slots[&Slot { character: 0, channel: Channel::Pose }].writer, "second");

    let edit = e.workflow().edit_for(&reg, "second", "enabled", json!(false)).unwrap();
    e.apply_edit(&edit).unwrap();
    let snap = e.snapshot();
    let entry = &snap.slots[&Slot { character: 0, channel: Channel::Pose }];
    assert_eq!(entry.writer, "first", "the value under the disabled apply comes back at once");

    e.advance_to(2.0);
    assert_eq!(e.snapshot().slots[&Slot { character: 0, channel: Channel::Pose }].writer, "first");
    e.stop();
    assert!(e.snapshot().slots.is_empty());
}

// ---- runtime thread -------------------------------------------------------------------------

#[test]
fn runtime_button_edit_and_snapshot_readers() {
    if !idle_available() {
        return;
    }
    let mut wf = Workflow::new("button");
    wf.node("btn", "trigger.button", &[])
        .node("idle", "source.vrma", &[("path", json!(IDLE))])
        .node("pose", "apply.pose", &[("character", json!(2))])
        .node("clock", "clock", &[("hz", json!(8))])
        .node("face", "apply.expression", &[("character", json!(2))])
        .link("btn.trigger", "pose.enter")
        .link("idle.motion", "pose.motion")
        .link("idle.motion", "face.motion")
        .link("clock.tick", "face.enter");
    let reg = registry();
    let rt = Runtime::start(Engine::new(wf.clone(), reg.clone(), assets()).unwrap());

    // A render thread only reads snapshots while the workflow runs.
    let reader = rt.reader();
    let render = std::thread::spawn(move || {
        let mut last = 0;
        for _ in 0..50 {
            let s = reader.latest();
            assert!(s.pulse >= last, "snapshots never go backwards");
            last = s.pulse;
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        last
    });

    assert!(rt.latest().pose(2).is_none(), "nothing until the button is pressed");
    rt.press("btn").unwrap();
    assert!(rt.latest().pose(2).is_some());
    assert!(rt.press("idle").is_err(), "a source is not a trigger");
    assert!(rt.press("nope").is_err());

    // Live edit: disable the button; presses do nothing.
    let edit = wf.edit_for(&reg, "btn", "enabled", json!(false)).unwrap();
    rt.edit(edit.clone()).unwrap();
    let before = rt.latest().slots[&Slot { character: 2, channel: Channel::Pose }].seq;
    rt.press("btn").unwrap();
    assert_eq!(rt.latest().slots[&Slot { character: 2, channel: Channel::Pose }].seq, before);
    // A stale edit (old value no longer matches) is refused.
    assert!(rt.edit(edit).is_err());
    // An out-of-range value is refused and nothing changes.
    let bad = ParamEdit { node: "clock".into(), param: "hz".into(), old: json!(8), new: json!(25) };
    assert!(rt.edit(bad).is_err());

    assert!(render.join().unwrap() > 0);
    let e = rt.stop();
    assert!(e.snapshot().slots.is_empty());
    assert!(!e.snapshot().running);
}

#[test]
fn live_clock_rate_change() {
    let mut wf = Workflow::new("hz");
    wf.node("hz_clock", "clock", &[("hz", json!(8))])
        .node("hz_rec", "test.recorder", &[])
        .link("hz_clock.tick", "hz_rec.enter");
    let reg = registry();
    let mut e = Engine::new(wf, reg.clone(), assets()).unwrap();
    e.advance_to(1.0); // 9 ticks (0 .. 1.0)
    let edit = e.workflow().edit_for(&reg, "hz_clock", "hz", json!(60)).unwrap();
    e.apply_edit(&edit).unwrap();
    e.advance_to(2.0); // 60 more (1 + 1/60 .. 2.0)
    assert_eq!(e.ticks("hz_clock"), Some(9 + 60));
}

// ---- JSON and edits ------------------------------------------------------------------------

#[test]
fn json_round_trip_and_files() {
    let mut wf = idle_workflow(24);
    wf.nodes[0].ui = json!({ "x": 120, "y": -40, "collapsed": false });
    let text = wf.to_json();
    let back = Workflow::from_json(&text).unwrap();
    assert_eq!(back, wf);
    assert_eq!(back.to_json(), text, "stable output");

    let dir = std::env::temp_dir().join(format!("flow-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("idle.flow.json");
    wf.save(&path).unwrap();
    assert_eq!(Workflow::load(&path).unwrap(), wf);
    assert!(!path.with_extension("json.tmp").exists());
    std::fs::remove_dir_all(&dir).unwrap();

    // Only explicitly set parameters are stored.
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["format"], "connect-flow");
    assert!(v["nodes"].as_array().unwrap().iter().any(|n| n["type"] == "blend.motion" && n.get("params").is_none()));
}

#[test]
fn param_edits_undo_and_redo() {
    let reg = registry();
    let original = idle_workflow(24);
    let mut wf = original.clone();
    let e1 = wf.edit_for(&reg, "mix", "weight", json!(0.9)).unwrap();
    assert_eq!(e1.old, json!(0.5), "old value is the default when unset");
    wf.apply_edit(&reg, &e1).unwrap();
    let e2 = wf.edit_for(&reg, "clock", "hz", json!(60)).unwrap();
    wf.apply_edit(&reg, &e2).unwrap();
    let edited = wf.clone();
    // Undo both (newest first), redo both.
    wf.apply_edit(&reg, &e2.inverse()).unwrap();
    wf.apply_edit(&reg, &e1.inverse()).unwrap();
    assert_eq!(wf.param_value(&reg, "mix", "weight").unwrap(), json!(0.5));
    assert_eq!(wf.param_value(&reg, "clock", "hz").unwrap(), json!(24));
    wf.apply_edit(&reg, &e1).unwrap();
    wf.apply_edit(&reg, &e2).unwrap();
    assert_eq!(wf, edited);
    // Refused edits leave the workflow unchanged.
    let snapshot = wf.clone();
    assert!(wf.apply_edit(&reg, &e1).is_err(), "old value no longer matches");
    assert!(wf.apply_edit(&reg, &ParamEdit { node: "mix".into(), param: "weight".into(), old: json!(0.9), new: json!(2.0) }).is_err());
    assert!(wf.apply_edit(&reg, &ParamEdit { node: "mix".into(), param: "nope".into(), old: json!(0), new: json!(1) }).is_err());
    assert!(wf.apply_edit(&reg, &ParamEdit { node: "ghost".into(), param: "weight".into(), old: json!(0), new: json!(1) }).is_err());
    assert_eq!(wf, snapshot);
    let _ = original;
}

// ---- broken workflows --------------------------------------------------------------------

#[test]
fn broken_workflows_are_reported_not_run() {
    let base = || {
        let mut wf = Workflow::new("broken");
        wf.node("clock", "clock", &[]).node("rec", "test.recorder", &[]).node("w", "value.float", &[]);
        wf
    };

    // Data cycle through two blends.
    let mut wf = base();
    wf.node("m1", "blend.motion", &[]).node("m2", "blend.motion", &[]).link("m1.motion", "m2.a").link("m2.motion", "m1.a");
    assert!(errors(wf).contains("data links form a cycle"));

    // Event cycle: End feeds back into Enter.
    let mut wf = base();
    wf.node("r2", "test.recorder", &[]).link("rec.end", "r2.enter").link("r2.end", "rec.enter");
    assert!(errors(wf).contains("event links form a cycle"));

    // Self loop.
    let mut wf = base();
    wf.link("rec.end", "rec.enter");
    assert!(errors(wf).contains("cycle"));

    let mut wf = base();
    wf.link("ghost.tick", "rec.enter");
    assert!(errors(wf).contains("does not exist"));

    let mut wf = base();
    wf.node("x", "does.not.exist", &[]);
    assert!(errors(wf).contains("unknown node type"));

    let mut wf = base();
    wf.link("clock.tock", "rec.enter");
    assert!(errors(wf).contains("no such output or input port"));

    let mut wf = base();
    wf.node("p", "apply.pose", &[]).link("w.value", "p.motion");
    assert!(errors(wf).contains("cannot connect"));

    let mut wf = base();
    wf.link("clock.tick", "w.value");
    assert!(errors(wf).contains("no such output or input port"), "an output is not an input");

    let mut wf = base();
    wf.node("clock", "clock", &[]);
    assert!(errors(wf).contains("duplicate node id"));

    let mut wf = base();
    wf.node("w2", "value.float", &[]).node("m", "blend.motion", &[]).link("w.value", "m.weight").link("w2.value", "m.weight");
    assert!(errors(wf).contains("already has a link"));

    let mut wf = base();
    wf.nodes[0].params.insert("hz".into(), json!(25));
    assert!(errors(wf).contains("does not accept"));

    let mut wf = base();
    wf.nodes[0].params.insert("speed".into(), json!(1));
    assert!(errors(wf).contains("unknown parameter"));

    let mut wf = base();
    wf.node("idle", "source.vrma", &[("path", json!("no/such/file.vrma"))]);
    assert!(errors(wf).contains("cannot read"));

    let mut wf = base();
    wf.node("idle", "source.vrma", &[]);
    assert!(errors(wf).contains("no .vrma file"));

    // Several problems are all reported at once.
    let mut wf = base();
    wf.node("x", "nope", &[]).link("ghost.a", "rec.enter").nodes[0].params.insert("hz".into(), json!(1));
    let all = errors(wf);
    assert!(all.contains("unknown node type") && all.contains("does not exist") && all.contains("does not accept"), "{all}");

    // Files that are not workflows.
    assert!(Workflow::from_json("{ not json").is_err());
    assert!(Workflow::from_json(r#"{"format":"other","version":1,"nodes":[]}"#).is_err());
    assert!(Workflow::from_json(r#"{"format":"connect-flow","version":99,"nodes":[]}"#).is_err());
    assert!(Workflow::from_json(r#"{"format":"connect-flow","version":1}"#).is_err());
}

#[test]
fn a_failing_source_is_isolated_per_pulse() {
    // value.float cannot fail, so use a blend with nothing connected: its error
    // is recorded every pulse, the apply behind it reports the failed input,
    // and the engine keeps running.
    let mut wf = Workflow::new("fail");
    wf.node("clock", "clock", &[("hz", json!(8))])
        .node("m", "blend.motion", &[])
        .node("p", "apply.pose", &[])
        .link("m.motion", "p.motion")
        .link("clock.tick", "p.enter");
    let mut e = engine(wf);
    assert_eq!(e.advance_to(1.0), 9);
    let snap = e.snapshot();
    assert!(snap.errors["m"].contains("neither A nor B"));
    assert!(snap.errors["p"].contains("input from m failed"));
    assert!(snap.slots.is_empty());
}

#[test]
fn example_file_runs() {
    if !idle_available() {
        return;
    }
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples");
    let wf = Workflow::load(&dir.join("idle.flow.json")).unwrap();
    let mut e = Engine::new(wf, Arc::new(Registry::builtin()), &dir).unwrap();
    assert_eq!(e.advance_to(1.0), 31);
    let snap = e.snapshot();
    assert_eq!(snap.pose(0).unwrap().0.len(), 22);
    assert!(snap.errors.is_empty(), "{:?}", snap.errors);
}

// ---- timing ----------------------------------------------------------------------------

#[test]
fn pulse_timing_window_average_and_max() {
    use std::time::Duration;
    let mut wf = Workflow::new("timing");
    wf.node("clock", "clock", &[("hz", json!(60))])
        .node("slow", "test.slow", &[("ms", json!(3.0)), ("first_only", json!(true))])
        .link("clock.tick", "slow.enter");
    let mut e = engine(wf);
    let t = e.snapshot().timing;
    assert_eq!((t.samples, t.window, t.last), (0, 120, Duration::ZERO), "nothing measured before the first pulse");
    e.set_timing_window(4);
    e.advance_to(0.0); // pulse 0 sleeps 3 ms
    let t = e.snapshot().timing;
    assert_eq!((t.samples, t.window), (1, 4));
    assert!(t.last >= Duration::from_millis(3), "{:?}", t.last);
    assert_eq!(t.max, t.last);
    assert_eq!(t.average, t.last);
    e.advance_to(9.0 / 60.0); // 9 more fast pulses
    let t = e.snapshot().timing;
    assert_eq!(e.pulses(), 10);
    assert_eq!(t.samples, 4, "only the last N pulses count");
    assert!(t.max < Duration::from_millis(3), "the slow pulse left the window: {:?}", t.max);
    assert!(t.average <= t.max && t.last <= t.max);
    assert!(!t.node_timing && t.nodes.is_empty(), "per-node timing is off by default");
}

#[test]
fn per_node_timing_is_optional() {
    use std::time::Duration;
    if !idle_available() {
        return;
    }
    let mut wf = idle_workflow(30);
    wf.node("slow", "test.slow", &[("ms", json!(2.0))]).link("face.end", "slow.enter");
    let mut e = engine(wf);
    e.advance_to(0.1);
    assert!(e.snapshot().timing.nodes.is_empty());

    e.set_node_timing(true);
    e.advance_to(0.2);
    let t = e.snapshot().timing;
    assert!(t.node_timing);
    let slow = &t.nodes["slow"];
    assert!(slow.last >= Duration::from_millis(2), "{:?}", slow.last);
    assert_eq!(slow.calls, 1);
    assert_eq!(slow.samples, 3, "pulses at 0.1333, 0.1667, 0.2 since switching on");
    for id in ["clock", "idle", "w", "mix", "pose", "face"] {
        let n = &t.nodes[id];
        assert_eq!(n.calls, 1, "{id} runs once per pulse");
        assert!(n.last < Duration::from_millis(2), "{id}: {:?}", n.last);
    }
    // Self time only: the nodes together never exceed the pulse.
    let sum: Duration = t.nodes.values().map(|n| n.last).sum();
    assert!(sum <= t.last, "{sum:?} > {:?}", t.last);

    e.set_node_timing(false);
    e.advance_to(0.3);
    let t = e.snapshot().timing;
    assert!(!t.node_timing && t.nodes.is_empty());
    assert!(t.samples > 0, "pulse timing keeps running");
}

#[test]
fn runtime_publishes_timing() {
    let mut wf = Workflow::new("rt-timing");
    wf.node("clock", "clock", &[("hz", json!(60))])
        .node("slow", "test.slow", &[("ms", json!(1.0))])
        .link("clock.tick", "slow.enter");
    let rt = Runtime::start(engine(wf));
    let reader = rt.reader();
    rt.set_timing_window(10);
    rt.set_node_timing(true);
    std::thread::sleep(std::time::Duration::from_millis(300));
    let t = reader.latest().timing.clone();
    assert_eq!(t.window, 10);
    assert_eq!(t.samples, 10);
    assert!(t.average >= std::time::Duration::from_millis(1));
    assert!(t.nodes.contains_key("slow") && t.nodes.contains_key("clock"));
    rt.set_node_timing(false);
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(reader.latest().timing.nodes.is_empty());
    drop(rt);
}

#[test]
fn node_timing_overhead_is_small() {
    if !idle_available() {
        return;
    }
    // Same workflow twice, 3,000 pulses each; print the per-pulse averages.
    let run = |on: bool| {
        let mut e = engine(idle_workflow(60));
        e.set_timing_window(3000);
        e.set_node_timing(on);
        e.advance_to(2999.0 / 60.0);
        e.snapshot().timing.average
    };
    let (off, on) = (run(false), run(true));
    eprintln!("average pulse: node timing off {off:?}, on {on:?}");
    // Generous bound so a busy test machine does not fail it: on adds two
    // Instant::now() per node call (7 nodes here) and one table update.
    assert!(on < off * 2 + std::time::Duration::from_micros(50), "off {off:?}, on {on:?}");
}
