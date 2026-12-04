//! Live tracking threads, fed only from the CC0 samples: the video file
//! stands in for a webcam and the iFacialMocap recording for a phone. No
//! camera is opened and no network port is bound. Skipped when the ONNX
//! Runtime library or a sample is missing.

use std::path::Path;
use std::time::{Duration, Instant};

use connect_motion::HumanoidBone;
use yugodo::tracking::{BodySource, FaceSource, Hub, Listen, Request, slot};

#[test]
fn video_and_recording_reach_the_character_slot() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let samples = root.join("../samples");
    let video = samples.join("bim-pahang/BIM_Pahang.webm");
    let recording = samples.join("generated/synthetic-face-30s.txt");
    let body_root = yugodo::tracking::body_crate_dir();
    if !video.is_file() || !recording.is_file() || connect_body::report::find_ort(None, &body_root).is_none() {
        eprintln!("SKIP: sample or ONNX Runtime library missing");
        return;
    }
    // A character index no other test uses (slots are process-wide).
    let character = 5;
    let mut hub = Hub::new();
    hub.handle(Request::StartBody { character, source: BodySource::VideoFile(video) });
    hub.handle(Request::StartFace { character, source: FaceSource::Recording(recording) });

    let s = slot(character);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let status = hub.status();
        let body = &status.body[&character];
        let face = &status.face[&character];
        assert!(body.error.is_none(), "body: {:?}", body.error);
        assert!(face.error.is_none(), "face: {:?}", face.error);
        if body.frames >= 75 && face.frames >= 150 {
            break;
        }
        // Nobody shows the preview yet: the thread builds none.
        assert!(s.preview().is_none(), "preview built without a request");
        assert!(Instant::now() < deadline, "too slow: body {} frames, face {} frames", body.frames, face.frames);
        std::thread::sleep(Duration::from_millis(50));
    }
    let status = hub.status();
    let body = &status.body[&character];
    let face = &status.face[&character];
    eprintln!("body: {:.1} fps, {:.1} ms, confidence {:.2}", body.fps, body.latency_ms, body.confidence);
    eprintln!("face: {:.1} fps, {:.2} ms", face.fps, face.latency_ms);
    // The video plays in real time (30 fps); the recording at 60 fps.
    assert!(body.fps > 20.0 && body.fps < 40.0, "{}", body.fps);
    assert!(face.fps > 45.0 && face.fps < 75.0, "{}", face.fps);
    assert!(body.confidence > 0.5);
    assert!(body.picture, "a video source has a picture to preview");

    let body_frame = s.body().expect("fresh body data");
    assert!(body_frame.pose.get(HumanoidBone::LeftUpperArm).is_some());
    let face_frame = s.face().expect("fresh face data");
    assert!(face_frame.pose.get(HumanoidBone::Head).is_some());
    assert!(face_frame.expressions.len() >= 50, "ARKit weights: {}", face_frame.expressions.len());

    // The card asks for a preview (as it does every frame while shown): a
    // small picture with the detected pose arrives, at most ~15 per second.
    let first = Instant::now();
    let mut seqs = std::collections::BTreeSet::new();
    while first.elapsed() < Duration::from_secs(1) {
        s.want_preview();
        if let Some(p) = s.preview() {
            seqs.insert(p.seq);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let preview = s.preview().expect("preview after asking");
    assert_eq!(preview.width, yugodo::tracking::PREVIEW_WIDTH);
    assert_eq!(preview.rgba.len(), (preview.width * preview.height * 4) as usize);
    let aspect = preview.width as f32 / preview.height as f32;
    // The sample is square; a webcam would give 16:9 or 4:3.
    assert!((aspect - 1.0).abs() < 0.02, "aspect {aspect}");
    assert!(preview.pose.iter().flatten().count() >= 10, "pose points on the preview");
    eprintln!("previews in 1 s: {}", seqs.len());
    assert!((5..=17).contains(&seqs.len()), "previews per second: {}", seqs.len());

    // Calibration takes the current head as straight ahead.
    hub.handle(Request::CalibrateFace { character });
    std::thread::sleep(Duration::from_millis(100));

    hub.handle(Request::StopBody { character });
    hub.handle(Request::StopFace { character });
    assert!(s.body().is_none() && s.face().is_none());
    assert!(s.preview().is_none(), "preview dropped on stop");
    assert!(hub.status().body.is_empty() && hub.status().face.is_empty());
}

/// VMC and OpenSeeFace face sources end to end: the test sends synthetic
/// packets to 127.0.0.1 from inside this process (ports bound on loopback
/// only, closed when the test ends). The VMC port is shared by the body and
/// face cards.
#[test]
fn vmc_and_openseeface_face_sources_over_loopback() {
    use connect_motion::osc::{OscArg, OscMessage, encode_bundle};
    use connect_motion::{ExpressionKey, VrmExpression};
    use std::net::UdpSocket;

    const VMC_TEST_PORT: u16 = 39561;
    const OSF_TEST_PORT: u16 = 11593;
    let (vmc_character, osf_character) = (6, 7);
    let mut hub = Hub::new();
    hub.handle(Request::StartFace { character: vmc_character, source: FaceSource::Vmc { port: VMC_TEST_PORT, listen: Listen::Loopback } });
    hub.handle(Request::StartBody { character: vmc_character, source: BodySource::Vmc { port: VMC_TEST_PORT, listen: Listen::Loopback } });
    hub.handle(Request::StartFace { character: osf_character, source: FaceSource::OpenSeeFace { port: OSF_TEST_PORT } });
    std::thread::sleep(Duration::from_millis(200));

    let bone = |name: &str| OscMessage {
        address: "/VMC/Ext/Bone/Pos".into(),
        args: [OscArg::String(name.into())]
            .into_iter()
            .chain([0.0, 0.0, 0.0, 0.0, 0.258_819, 0.0, 0.965_926].map(OscArg::Float))
            .collect(),
    };
    let blend = |name: &str, v: f32| OscMessage {
        address: "/VMC/Ext/Blend/Val".into(),
        args: vec![OscArg::String(name.into()), OscArg::Float(v)],
    };
    let vmc_packet = encode_bundle(&[
        bone("Head"),
        bone("LeftUpperArm"),
        blend("Joy", 0.8),
        blend("A", 0.6),
        blend("EyeBlinkLeft", 0.9),
        blend("jawOpen", 0.4),
        blend("NotAShape", 0.2),
        OscMessage { address: "/VMC/Ext/Blend/Apply".into(), args: vec![] },
    ]);
    let mut face = connect_motion::openseeface::Face {
        success: true,
        right_eye_open: 0.0,
        left_eye_open: 1.0,
        euler: [-180.0, 0.0, 90.0],
        quaternion: [0.0, 0.0, 0.0, 1.0],
        ..Default::default()
    };
    face.features[connect_motion::openseeface::FEATURE_MOUTH_OPEN] = 0.2;
    let osf_packet = connect_motion::openseeface::encode_face(&face);

    let sender = UdpSocket::bind("127.0.0.1:0").expect("sender socket");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        sender.send_to(&vmc_packet, ("127.0.0.1", VMC_TEST_PORT)).unwrap();
        sender.send_to(&osf_packet, ("127.0.0.1", OSF_TEST_PORT)).unwrap();
        std::thread::sleep(Duration::from_millis(16));
        let status = hub.status();
        for (name, st) in [("vmc face", &status.face[&vmc_character]), ("vmc body", &status.body[&vmc_character]), ("osf", &status.face[&osf_character])] {
            assert!(st.error.is_none(), "{name}: {:?}", st.error);
        }
        // Wait for the condition, not a count of sends: the diagnostics are
        // refreshed every 0.1 s, so they can lag the frame counters.
        let diagnostics_ready = status.face[&vmc_character]
            .vmc
            .as_ref()
            .is_some_and(|d| d.packets >= 20 && d.blend_names == 5 && d.head_pose && d.packets_per_second > 0.0);
        if status.face[&vmc_character].frames >= 20
            && status.body[&vmc_character].frames >= 20
            && status.face[&osf_character].frames >= 20
            && diagnostics_ready
        {
            break;
        }
        assert!(Instant::now() < deadline, "no data: {status:?}");
    }

    // VMC face: expressions plus head only; the body card got the arm.
    let vmc_face = slot(vmc_character).face().expect("fresh VMC face data");
    assert!(vmc_face.pose.get(HumanoidBone::Head).is_some());
    assert!(vmc_face.pose.get(HumanoidBone::LeftUpperArm).is_none());
    let happy = vmc_face.expressions.get(&ExpressionKey::Vrm(VrmExpression::Happy)).unwrap();
    assert!(happy > 0.5, "{happy}");
    assert!(slot(vmc_character).body().unwrap().pose.get(HumanoidBone::LeftUpperArm).is_some());

    // Diagnostics, as the status API shows them.
    let status = hub.status();
    let d = status.face[&vmc_character].vmc.as_ref().expect("VMC diagnostics");
    assert_eq!(d.listening, format!("127.0.0.1:{VMC_TEST_PORT}"));
    assert!(d.sender.as_deref().is_some_and(|s| s.starts_with("127.0.0.1:")), "{:?}", d.sender);
    assert!(d.packets >= 20 && d.packets_per_second > 0.0, "{} packets, {} /s", d.packets, d.packets_per_second);
    assert!(d.since_last_packet_ms.is_some_and(|ms| ms < 1000));
    assert_eq!(d.blend_names, 5);
    assert!(d.matched.contains(&"EyeBlinkLeft -> eyeBlinkLeft".to_string()), "{:?}", d.matched);
    assert!(d.matched.contains(&"Joy -> happy".to_string()), "{:?}", d.matched);
    assert_eq!(d.unknown, ["NotAShape"]);
    assert!(d.head_pose && !d.eye_pose);
    assert!(d.recent_addresses.iter().any(|a| a == "/VMC/Ext/Blend/Apply"));
    let json = serde_json::to_value(&status).unwrap();
    assert_eq!(json["face"][vmc_character.to_string()]["vmc"]["unknown"][0], "NotAShape");

    // OpenSeeFace: right eye shut, mouth a little open.
    let osf = slot(osf_character).face().expect("fresh OpenSeeFace data");
    assert!(osf.expressions.get(&ExpressionKey::Vrm(VrmExpression::BlinkRight)).unwrap() > 0.8);
    assert!(osf.expressions.get(&ExpressionKey::Vrm(VrmExpression::Aa)).unwrap() > 0.2);

    hub.stop_all();
    // Every socket is closed again: the ports can be bound right away.
    std::thread::sleep(Duration::from_millis(100));
    drop(UdpSocket::bind(("127.0.0.1", VMC_TEST_PORT)).expect("VMC port released"));
    drop(UdpSocket::bind(("127.0.0.1", OSF_TEST_PORT)).expect("OpenSeeFace port released"));
}
